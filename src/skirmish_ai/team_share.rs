//! Team sharing of the skirmish AI.
//!
//! **Phase 260: sharing by need** (profile knob `team_need`, with `team_share` on). Nothing in
//! it is a fixed share, cap, cooldown or minute gate: every amount comes from the armies'
//! economies at this think. Per resource, for this army and each ally ([`Eco`]):
//!
//! - **span**: how long the army's current requests go on — the remaining cost of everything
//!   it is building divided by what it requests per tick, at least the giver's think interval
//!   `h` (upkeep goes on without a build);
//! - **need**: what it lacks to keep paying those requests in full over the span: its
//!   shortfall per tick (request minus what it produces and receives) times the span, minus
//!   what it stores; raised to what is left of its open ask; at most the room in its storage;
//! - **spare**: what it stores beyond that and beyond one interval `h` of its own requests
//!   (so it can pay them until it decides again); 0 while it stalls itself. An army with a
//!   need has no spare, so two allies never trade the same resource back and forth.
//!
//! The team's gifts are `min(Σ need, Σ spare)`; this army gives its part of that in
//! proportion to its spare, split over the needy allies in proportion to their need, as one
//! [`Command::Gift`] per ally per think. A part smaller than one tick of that ally's
//! shortfall is not sent. The hysteresis is the reserve of one interval of own requests and
//! the need's span, both quantities of the game.
//!
//! **Answering an ask.** Beyond spare, an ally's open ask is answered up to equal paid
//! fractions ([`equalize`]): this army accepts a smaller stall so the ally who asked stalls
//! less, at most what is left of the ask, shared with the other allies who could answer.
//!
//! **Asking.** Once a need went unanswered (nothing received) for as long as this army's
//! current builds still take (its span) while some ally has spare, it opens one ask
//! ([`Command::Ask`]) for its need; the ask stays as it is until allies gave the amount (the
//! sim closes it) or this army has spare again (the AI withdraws it). Human allies see it in the share
//! panel; AI allies answer it through the need above.
//!
//! **Feed** (for Phase 250's need model): [`ShareBrain::own_spare`] replaces this army's
//! spare per resource when set; everything else stays as above.
//!
//! **Phase 195** (with `team_need` off, and for `pre260:` contestants): the old rule, kept bit
//! for bit. Profile knobs `team_share` (on / off) and `team_share_pct` (the percentage of gross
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
    /// Phase 260: gifts made and asks opened.
    pub(super) gifts: u32,
    pub(super) asks: u32,
    /// Phase 260 feed: this army's spare `[mass, energy]` (milli) from a caller that knows
    /// its plans (Phase 250's need model); `None` = [`Eco::spare`].
    pub(super) own_spare: Option<[i64; 2]>,
    /// Phase 260: this army's received totals at its last think `[mass, energy]` (milli).
    received_seen: [i64; 2],
    /// Phase 260: tick since which this army has had a need and received nothing
    /// `[mass, energy]`.
    unhelped_since: [Option<u64>; 2],
}

/// Phase 260: one army's economy of one resource as the need model reads it (milli; rates
/// per tick).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Eco {
    pub stock: i64,
    pub cap: i64,
    /// What it produces and receives by shares, minus what it shares out (last tick).
    pub supply: i64,
    /// Full request of every consumer (last tick).
    pub req: i64,
    /// Fraction of the request paid (ppm).
    pub eff: i64,
    /// Remaining cost of everything under construction (builds, factory units, upgrades).
    pub commit: i64,
}

impl Eco {
    /// `[mass, energy]` of `army` now.
    pub fn read(w: &Skirmish, army: ArmyId) -> [Eco; 2] {
        let Some(a) = w.army(army) else { return [Eco::default(); 2] };
        let ts = w.team_shares();
        let mut commit = [0i64; 2];
        for u in w.units().filter(|u| u.army == army && u.alive) {
            if let Some(j) = &u.build {
                let p = &j.project;
                let left = (p.work_total - p.progress.min(p.work_total)).max(0) as i128;
                let wt = p.work_total.max(1) as i128;
                commit[0] += (p.total_mass as i128 * left / wt) as i64;
                commit[1] += (p.total_energy as i128 * left / wt) as i64;
            }
        }
        let one = |r: u8| {
            let (out, inn) = ts.flow_out_in(army, r);
            Eco {
                stock: a.stock_of(r).max(0),
                cap: a.cap_of(r).max(0),
                supply: ts.gross_of(army, r) + inn - out,
                req: if r == 0 { a.req_mass } else { a.req_energy }.max(0),
                eff: if r == 0 { a.eff_mass_ppm } else { a.eff_energy_ppm },
                commit: commit[r as usize],
            }
        };
        [one(0), one(SHARE_ENERGY)]
    }

    /// Shortfall per tick: request minus supply.
    pub fn deficit(&self) -> i64 {
        (self.req - self.supply).max(0)
    }

    /// Ticks the current requests go on (see the module docs), at least `h`.
    pub fn span(&self, h: i64) -> i64 {
        if self.req > 0 { (self.commit / self.req).max(h) } else { h }
    }

    /// What the army lacks to keep its requests paid over [`Self::span`] (at most its room).
    pub fn need(&self, h: i64) -> i64 {
        let lack = self.deficit() as i128 * self.span(h) as i128 - self.stock as i128;
        lack.clamp(0, (self.cap - self.stock).max(0) as i128) as i64
    }

    /// What it can pay per tick over `h`: supply plus its stock spread over `h`.
    fn avail(&self, h: i64) -> i64 {
        self.supply.max(0) + self.stock / h.max(1)
    }

    /// What it stores beyond its own shortfall over the span and one interval `h` of its own
    /// requests; 0 while it stalls.
    pub fn spare(&self, h: i64) -> i64 {
        if self.eff < EFF_FULL {
            return 0;
        }
        let keep = self.deficit() as i128 * self.span(h) as i128 + self.req as i128 * h as i128;
        (self.stock as i128 - keep).max(0) as i64
    }
}

/// Phase 260: this army's gifts of one resource: the team gives `min(Σ need, Σ spare)`, this
/// army its part in proportion to its `spare` against the allies' `others_spare`, split over
/// `needs` `(ally, need, shortfall per tick)` in proportion to need. A part below one tick of
/// that ally's shortfall (or 0) is not sent. Integer, in `needs` order.
pub fn split(spare: i64, others_spare: i64, needs: &[(ArmyId, i64, i64)]) -> Vec<(ArmyId, i64)> {
    let total_need: i64 = needs.iter().map(|n| n.1.max(0)).sum();
    if spare <= 0 || total_need == 0 {
        return Vec::new();
    }
    let total_spare = (spare + others_spare.max(0)) as i128;
    let team_gives = (total_need as i128).min(total_spare);
    let mine = (team_gives * spare as i128 / total_spare).min(spare as i128);
    needs
        .iter()
        .filter(|n| n.1 > 0)
        .map(|&(a, n, deficit)| (a, (mine * n as i128 / total_need as i128) as i64, deficit))
        .filter(|&(_, part, deficit)| part > 0 && part >= deficit)
        .map(|(a, part, _)| (a, part))
        .collect()
}

/// Phase 260: answering an open ask beyond spare: the amount over `h` that gives `giver` and
/// the asking ally `asker` the same paid fraction of their requests,
/// `(A_g·R_a − A_a·R_g) / (R_a + R_g)` per tick with `A` what each can pay per tick
/// ([`Eco::avail`]) and `R` its request; 0 when the asker is not better off for it (it
/// requests nothing, or already gets at least the giver's fraction).
pub fn equalize(giver: &Eco, asker: &Eco, h: i64) -> i64 {
    let (rg, ra) = (giver.req as i128, asker.req as i128);
    if ra <= 0 || rg <= 0 {
        return 0;
    }
    let (ag, aa) = (giver.avail(h) as i128, asker.avail(h) as i128);
    let per_tick = (ag * ra - aa * rg) / (ra + rg);
    (per_tick.max(0) * h.max(1) as i128).min(giver.stock as i128) as i64
}

/// Phase 260: one army's need of `resource` including what is left of its open ask.
pub fn need_with_ask(w: &Skirmish, army: ArmyId, e: &Eco, resource: u8, h: i64) -> i64 {
    let ask = w.team_shares().ask_of(army, resource).map_or(0, |a| a.left());
    e.need(h).max(ask.min((e.cap - e.stock).max(0)))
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
        if p.team_need {
            self.plan_need(w, me, p, out);
        } else {
            self.plan_phase195(w, me, p, out);
        }
    }

    /// Phase 260: gifts by need and asks (module docs).
    fn plan_need(&mut self, w: &Skirmish, me: ArmyId, p: &Profile, out: &mut Out) {
        let allies: Vec<ArmyId> = w.armies().iter().filter(|a| w.may_share_with(me, a.id)).map(|a| a.id).collect();
        if allies.is_empty() {
            return;
        }
        let ts = w.team_shares();
        // Phase 195 shares this army set (an older game resumed, or the knob switched): off.
        for &a in &allies {
            for r in 0..=SHARE_ENERGY {
                if ts.pct_of(me, a, r) > 0 {
                    out.push(Command::SetShare { to: a, resource: r, pct: 0 });
                }
            }
        }
        if !p.team_share {
            return;
        }
        let h = p.think.max(1) as i64;
        let mine = Eco::read(w, me);
        let theirs: Vec<(ArmyId, [Eco; 2])> = allies.iter().map(|&a| (a, Eco::read(w, a))).collect();
        let mut gifts: BTreeMap<ArmyId, [i64; 2]> = BTreeMap::new();
        for r in 0..=SHARE_ENERGY {
            let ri = r as usize;
            let my_need = mine[ri].need(h);
            let others_spare: i64 = theirs.iter().map(|(_, e)| e[ri].spare(h)).sum();
            let received = ts.totals(me, r).1;
            let helped = received > self.received_seen[ri];
            self.received_seen[ri] = received;
            let tick = w.tick();
            let since = &mut self.unhelped_since[ri];
            *since = if my_need > 0 && !helped { Some(since.unwrap_or(tick)) } else { None };
            let outlasted = since.is_some_and(|t| tick - t >= mine[ri].span(h) as u64);
            // Asks: one open ask once a need went unanswered for as long as this army's current
            // builds still take (its span) while an ally has spare — what allies cover in that
            // time needs no ask; withdrawn once this army has spare again (between need and
            // spare the ask stays as it is).
            match ts.ask_of(me, r) {
                None if outlasted && others_spare > 0 => {
                    if out.push(Command::Ask { resource: r, amount: my_need }) {
                        self.asks += 1;
                    }
                }
                Some(_) if mine[ri].spare(h) > 0 => {
                    out.push(Command::Ask { resource: r, amount: 0 });
                }
                _ => {}
            }
            let spare = self.own_spare.map_or_else(|| mine[ri].spare(h), |s| s[ri].max(0));
            if spare == 0 {
                continue;
            }
            let needs: Vec<(ArmyId, i64, i64)> =
                theirs.iter().map(|(a, e)| (*a, need_with_ask(w, *a, &e[ri], r, h), e[ri].deficit())).collect();
            for (a, part) in split(spare, others_spare, &needs) {
                gifts.entry(a).or_default()[ri] += part;
            }
        }
        // An open ask is answered beyond spare: up to equal paid fractions (see `equalize`),
        // at most what is left of the ask after the gifts above, split by the number of allies
        // who could answer it.
        for (a, e) in &theirs {
            for r in 0..=SHARE_ENERGY {
                let ri = r as usize;
                let Some(ask) = ts.ask_of(*a, r) else { continue };
                let given = gifts.get(a).map_or(0, |g| g[ri]);
                let left = (ask.left() - given).max(0);
                let helpers = 1 + theirs.iter().filter(|(b, x)| b != a && equalize(&x[ri], &e[ri], h) > 0).count();
                let have = mine[ri].stock - gifts.values().map(|g| g[ri]).sum::<i64>();
                let extra = (equalize(&mine[ri], &e[ri], h) / helpers as i64).min(left).min(have.max(0));
                if extra > 0 {
                    gifts.entry(*a).or_default()[ri] += extra;
                }
            }
        }
        for (a, g) in gifts {
            if out.push(Command::Gift { to: a, mass: g[0], energy: g[1] }) {
                self.gifts += 1;
            }
        }
    }

    /// Phase 195's percentage rule (module docs).
    fn plan_phase195(&mut self, w: &Skirmish, me: ArmyId, p: &Profile, out: &mut Out) {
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

    /// Phase 195's rule (the `pre260:` AI).
    fn pre260() -> ScriptedAi {
        ScriptedAi::with_profile(0, Profile::of(Difficulty::Normal).before_phase260())
    }

    #[test]
    fn ai_shares_a_surplus_with_a_stalling_teammate_and_stops_with_hysteresis() {
        let mut w = team_world();
        let mut ai = pre260();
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
        let mut ai = pre260();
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
        let p = Profile { team_share: false, ..Profile::of(Difficulty::Normal).before_phase260() };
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

    /// Phase 260: the split is proportional and integer; parts below a tick of shortfall stay.
    #[test]
    fn split_follows_spare_and_need_without_fixed_shares() {
        use super::split;
        // Alone with spare 1 000 and needs 300 / 100: both in full.
        assert_eq!(split(1_000, 0, &[(1, 300, 0), (2, 100, 0)]), vec![(1, 300), (2, 100)]);
        // Two givers with equal spare: each gives half of what the team gives.
        assert_eq!(split(500, 500, &[(1, 300, 0), (2, 100, 0)]), vec![(1, 150), (2, 50)]);
        // Not enough spare: the team's 400 split 3 : 1 by need.
        assert_eq!(split(400, 0, &[(1, 900, 0), (2, 300, 0)]), vec![(1, 300), (2, 100)]);
        // A part smaller than one tick of that ally's shortfall is not sent; no need, no gift.
        assert_eq!(split(400, 0, &[(1, 900, 0), (2, 300, 200)]), vec![(1, 300)]);
        assert!(split(1_000, 0, &[(1, 0, 0)]).is_empty());
        assert!(split(0, 1_000, &[(1, 500, 0)]).is_empty());
    }

    /// Army 0 stores plenty and asks little; army 1 stalls on both resources.
    fn force(w: &mut Skirmish, giver_mass_ok: bool) {
        let a = &mut w.armies_mut()[0];
        (a.mass, a.req_mass, a.eff_mass_ppm) = (a.mass_cap, 100, if giver_mass_ok { EFF_FULL } else { 500_000 });
        (a.energy, a.req_energy, a.eff_energy_ppm) = (a.energy_cap, 100, EFF_FULL);
        let b = &mut w.armies_mut()[1];
        (b.mass, b.req_mass, b.eff_mass_ppm) = (0, 3_000, 200_000);
        (b.energy, b.req_energy, b.eff_energy_ppm) = (0, 40_000, 100_000);
    }

    /// Phase 260: the gift is the ally's shortfall over the span (no percentage, no streak, no
    /// cooldown), mass as well as energy, and nothing of a resource the giver stalls on itself.
    #[test]
    fn need_ai_gives_the_allys_shortfall_from_its_spare() {
        use super::Eco;
        let p = Profile::of(Difficulty::Normal);
        assert!(p.team_share && p.team_need);
        let h = p.think as i64;
        for giver_mass_ok in [true, false] {
            let mut w = team_world();
            let mut ai = ScriptedAi::with_profile(0, p);
            let mut first = None;
            for _ in 0..3 * p.think {
                force(&mut w, giver_mass_ok);
                let e = Eco::read(&w, 1);
                let need = [e[0].need(h), e[1].need(h)];
                for c in ai.decide(&w) {
                    if let Command::Gift { to, mass, energy } = c {
                        first.get_or_insert((w.tick(), to, [mass, energy], need));
                    }
                    w.issue(0, c);
                }
                w.step();
            }
            let (tick, to, gift, need) = first.expect("a gift");
            assert_eq!(to, 1);
            assert!(tick <= 2 * p.think, "at the first decision with a need, no streak ({tick})");
            assert!(need[0] > 0 && need[1] > 0, "{need:?}");
            let want_mass = if giver_mass_ok { need[0] } else { 0 };
            assert_eq!(gift, [want_mass, need[1]], "the whole shortfall over the span");
        }
    }

    /// Phase 260: an AI with a need nobody answers asks once (after its span), keeps that one
    /// ask while short, and withdraws it once it has spare.
    #[test]
    fn need_ai_asks_once_and_withdraws_when_it_has_spare() {
        let p = Profile::of(Difficulty::Normal);
        let mut w = team_world();
        let mut ai = ScriptedAi::with_profile(1, p);
        let mut asks = Vec::new();
        for _ in 0..10 * p.think {
            force(&mut w, true);
            for c in ai.decide(&w) {
                if let Command::Ask { resource, amount } = c {
                    asks.push((w.tick(), resource, amount));
                }
                w.issue(1, c);
            }
            w.step();
        }
        assert_eq!(asks.iter().filter(|a| a.1 == SHARE_MASS && a.2 > 0).count(), 1, "{asks:?}");
        assert!(asks[0].0 >= p.think, "not at the first sight of a need ({asks:?})");
        assert!(w.team_shares().ask_of(1, SHARE_MASS).is_some());
        // It now stores plenty: the ask is withdrawn.
        for _ in 0..2 * p.think {
            let b = &mut w.armies_mut()[1];
            (b.mass, b.req_mass, b.eff_mass_ppm) = (b.mass_cap, 10, EFF_FULL);
            (b.energy, b.req_energy, b.eff_energy_ppm) = (b.energy_cap, 10, EFF_FULL);
            for c in ai.decide(&w) {
                w.issue(1, c);
            }
            w.step();
        }
        assert!(w.team_shares().asks.is_empty(), "{:?}", w.team_shares().asks);
    }
}
