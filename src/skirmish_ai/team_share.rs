//! Phase 195: the skirmish AI shares a sustained surplus with a stalling teammate.
//!
//! Profile knobs: `team_share` (on / off) and `team_share_pct` (the percentage of gross
//! income given while helping). Per resource, at every think:
//!
//! - **surplus**: storage at least 90 % full, positive net income and no own stall
//!   (efficiency 100 %), for 3 thinks in a row;
//! - **stalling teammate**: an allied army that got less than 90 % of what it asked for
//!   (efficiency below 90 %) for 3 thinks in a row;
//! - **start**: with a surplus and no share of that resource yet, share `team_share_pct` %
//!   with the stalling teammate that has stalled longest (then lowest efficiency, then lowest
//!   army id), unless that teammate is on cooldown;
//! - **stop at once** when the AI itself would starve: storage below 50 % or its own
//!   efficiency below 100 % (the gap between 90 % and 50 % is the hysteresis);
//! - **stop when the teammate recovered**: efficiency 100 % and storage at least 30 % full for
//!   3 thinks, once the share has run at least 30 s;
//! - after a stop the same teammate and resource wait 60 s before a new share.
//!
//! The settings are read back from the sim every think (so a dropped command is retried),
//! the AI touches only shares it may set (its own), and without allies nothing runs — 1v1
//! games are bit-identical with the knob on or off.

use std::collections::BTreeMap;

use super::{Out, Profile};
use crate::skirmish::team_share::SHARE_ENERGY;
use crate::skirmish::{ArmyId, Command, EFF_FULL, Skirmish};

/// Consecutive thinks a condition must hold.
const STREAK: u32 = 3;
/// A share runs at least this long before a recovered teammate ends it (30 s).
const MIN_HOLD: u64 = 300;
/// After a stop, the same teammate and resource wait this long (60 s).
const COOLDOWN: u64 = 600;

/// Share decisions of one AI army.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ShareBrain {
    surplus: [u32; 2],
    stall: BTreeMap<ArmyId, [u32; 2]>,
    recovered: BTreeMap<ArmyId, [u32; 2]>,
    since: BTreeMap<(ArmyId, u8), u64>,
    cooldown: BTreeMap<(ArmyId, u8), u64>,
    /// Shares started / stopped (for `ai-report` style counters and tests).
    pub(super) started: u32,
    pub(super) stopped: u32,
}

fn res(a: &crate::skirmish::Army, r: u8) -> (i64, i64, i64, i64) {
    if r == 0 {
        (a.mass, a.mass_cap, a.income_mass, a.eff_mass_ppm)
    } else {
        (a.energy, a.energy_cap, a.income_energy, a.eff_energy_ppm)
    }
}

/// `stock >= pct % of cap` (false without storage).
fn at_least(stock: i64, cap: i64, pct: i64) -> bool {
    cap > 0 && stock as i128 * 100 >= cap as i128 * pct as i128
}

impl ShareBrain {
    pub(super) fn plan(&mut self, w: &Skirmish, me: ArmyId, p: &Profile, out: &mut Out) {
        let allies: Vec<ArmyId> = w.armies().iter().filter(|a| w.may_share_with(me, a.id)).map(|a| a.id).collect();
        if allies.is_empty() {
            return;
        }
        let Some(mine) = w.army(me) else { return };
        let tick = w.tick();
        let ts = w.team_shares();
        for r in 0..=SHARE_ENERGY {
            let ri = r as usize;
            let (stock, cap, net, eff) = res(mine, r);
            let surplus = at_least(stock, cap, 90) && net > 0 && eff >= EFF_FULL;
            self.surplus[ri] = if surplus { self.surplus[ri] + 1 } else { 0 };
            let starving = !at_least(stock, cap, 50) || eff < EFF_FULL;
            for &a in &allies {
                let (s, c, _, e) = res(w.army(a).expect("ally"), r);
                let st = &mut self.stall.entry(a).or_default()[ri];
                *st = if e < EFF_FULL * 9 / 10 { *st + 1 } else { 0 };
                let rc = &mut self.recovered.entry(a).or_default()[ri];
                *rc = if e >= EFF_FULL && at_least(s, c, 30) { *rc + 1 } else { 0 };
            }
            // Stop.
            for &a in &allies {
                if ts.pct_of(me, a, r) == 0 {
                    continue;
                }
                let held = tick.saturating_sub(self.since.get(&(a, r)).copied().unwrap_or(0));
                let recovered = self.recovered[&a][ri] >= STREAK && held >= MIN_HOLD;
                if (!p.team_share || starving || recovered)
                    && out.push(Command::SetShare { to: a, resource: r, pct: 0 })
                {
                    self.since.remove(&(a, r));
                    self.cooldown.insert((a, r), tick + COOLDOWN);
                    self.stopped += 1;
                }
            }
            // Start.
            if !p.team_share || ts.total_out(me, r) > 0 || self.surplus[ri] < STREAK || starving {
                continue;
            }
            let pick = allies
                .iter()
                .copied()
                .filter(|a| self.stall[a][ri] >= STREAK && self.cooldown.get(&(*a, r)).is_none_or(|&t| tick >= t))
                .min_by_key(|a| (std::cmp::Reverse(self.stall[a][ri]), res(w.army(*a).expect("ally"), r).3, *a));
            if let Some(a) = pick {
                let pct = p.team_share_pct.clamp(1, 100) as u8;
                if out.push(Command::SetShare { to: a, resource: r, pct }) {
                    self.since.insert((a, r), tick);
                    self.started += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::sim::SCALE;
    use crate::skirmish::team_share::SHARE_MASS;
    use crate::skirmish::tests::{test_catalog, test_world};
    use crate::skirmish::{ArmySetup, Command, EFF_FULL, Skirmish};
    use crate::skirmish_ai::{Difficulty, Profile, ScriptedAi};

    /// 2v2 on the synthetic catalog: armies 0 + 1 against 2 + 3.
    fn team_world() -> Skirmish {
        let s = |n: &str, f, x, y, team| ArmySetup { name: n.into(), faction: f, start: (x * SCALE, y * SCALE), team };
        let setups = [s("A", 0, 40, 40, 0), s("B", 0, 80, 40, 0), s("C", 1, 200, 200, 1), s("D", 1, 200, 160, 1)];
        let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 5).unwrap();
        w.set_mission_eco(vec![[0, 0, 4_000_000, 40_000_000, 100]; 4]);
        w.step();
        w
    }

    /// Runs `ticks` decisions of army 0's AI with the economies forced by `eco(tick, world)`;
    /// returns the `SetShare` commands issued, with their tick.
    fn drive(
        w: &mut Skirmish,
        ai: &mut ScriptedAi,
        ticks: u64,
        eco: impl Fn(u64, &mut Skirmish),
    ) -> Vec<(u64, Command)> {
        let mut seen = Vec::new();
        for _ in 0..ticks {
            eco(w.tick(), w);
            for c in ai.decide(w) {
                if matches!(c, Command::SetShare { .. }) {
                    seen.push((w.tick(), c.clone()));
                }
                w.issue(0, c);
            }
            w.step();
        }
        seen
    }

    fn surplus(w: &mut Skirmish) {
        let a = &mut w.armies_mut()[0];
        (a.mass, a.income_mass, a.eff_mass_ppm) = (a.mass_cap, 2_000, EFF_FULL);
    }

    fn stalling(w: &mut Skirmish, stalled: bool) {
        let b = &mut w.armies_mut()[1];
        if stalled {
            (b.mass, b.eff_mass_ppm) = (0, 300_000);
        } else {
            (b.mass, b.eff_mass_ppm) = (b.mass_cap, EFF_FULL);
        }
    }

    #[test]
    fn ai_shares_a_surplus_with_a_stalling_teammate_and_stops_with_hysteresis() {
        let mut w = team_world();
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Normal);
        // Surplus + stalling teammate: one share of 25 % mass to army 1, after the streak.
        let got = drive(&mut w, &mut ai, 200, |_, w| {
            surplus(w);
            stalling(w, true);
        });
        let starts: Vec<_> = got.iter().filter(|(_, c)| matches!(c, Command::SetShare { pct: 25, .. })).collect();
        assert_eq!(starts.len(), 1, "{got:?}");
        assert_eq!(starts[0].1, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 25 });
        assert!(starts[0].0 >= 40, "needs three thinks of surplus and stall ({})", starts[0].0);
        assert_eq!(w.team_shares().pct_of(0, 1, 0), 25);
        // The teammate recovers: the share ends only after the minimum hold and the streak.
        let started = starts[0].0;
        let got = drive(&mut w, &mut ai, 400, |_, w| {
            surplus(w);
            stalling(w, false);
        });
        let stop = got.iter().find(|(_, c)| matches!(c, Command::SetShare { pct: 0, .. })).expect("stopped");
        assert!(stop.0 >= started + super::MIN_HOLD, "held at least 30 s ({} vs {started})", stop.0);
        assert_eq!(w.team_shares().pct_of(0, 1, 0), 0);
        // It stalls again at once: the cooldown keeps the AI from flapping.
        let again = stop.0;
        let got = drive(&mut w, &mut ai, 300, |_, w| {
            surplus(w);
            stalling(w, true);
        });
        assert!(got.iter().all(|(t, _)| *t >= again + super::COOLDOWN), "{got:?}");
    }

    #[test]
    fn ai_never_starves_itself_and_the_knob_turns_it_off() {
        let mut w = team_world();
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Normal);
        drive(&mut w, &mut ai, 200, |_, w| {
            surplus(w);
            stalling(w, true);
        });
        assert_eq!(w.team_shares().pct_of(0, 1, 0), 25);
        // Its own storage drops below half: the share ends on the next think.
        let got = drive(&mut w, &mut ai, 40, |_, w| {
            stalling(w, true);
            let a = &mut w.armies_mut()[0];
            a.mass = a.mass_cap / 3;
        });
        assert!(got.iter().any(|(_, c)| matches!(c, Command::SetShare { pct: 0, .. })));
        assert_eq!(w.team_shares().pct_of(0, 1, 0), 0);
        // With `team_share = false` nothing is shared.
        let mut w = team_world();
        let p = Profile { team_share: false, ..Profile::of(Difficulty::Normal) };
        let mut ai = ScriptedAi::with_profile(0, p);
        let got = drive(&mut w, &mut ai, 300, |_, w| {
            surplus(w);
            stalling(w, true);
        });
        assert!(got.is_empty(), "{got:?}");
    }

    /// 1v1 (no teammates): the knob changes nothing, bit for bit.
    #[test]
    fn one_v_one_is_bit_identical_with_sharing_on_and_off() {
        for d in [Difficulty::Normal, Difficulty::Hard] {
            let on = Profile::of(d);
            assert!(on.team_share);
            let off = Profile { team_share: false, ..on };
            let mut w1 = test_world(31);
            let mut w2 = w1.clone();
            let mut a = [ScriptedAi::with_profile(0, on), ScriptedAi::with_profile(1, on)];
            let mut b = [ScriptedAi::with_profile(0, off), ScriptedAi::with_profile(1, off)];
            for _ in 0..1500 {
                for ai in &mut a {
                    ai.think(&mut w1);
                }
                for ai in &mut b {
                    ai.think(&mut w2);
                }
                w1.step();
                w2.step();
                assert_eq!(w1.state_hash(), w2.state_hash(), "{d} at tick {}", w1.tick());
            }
            assert!(w1.team_shares().log.is_empty());
        }
    }
}
