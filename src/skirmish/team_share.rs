//! Phase 195: team resource sharing — a fixed percentage of an army's gross income per ally.
//!
//! Each army sets, per allied army and per resource, a share in whole percent (0–100; the
//! sum over all allies per resource is at most 100). Every economy tick
//! ([`Skirmish::step_income`]) the shared part of the army's **gross production** of that
//! resource goes to the ally instead of the giver. The rule, exactly:
//!
//! 1. *Gross production* `G` of an army is everything `step_income` credits as production
//!    this tick: unconditional production (generators, hydrocarbons, Resource Allocation
//!    enhancements, mission base managers) plus the efficiency-scaled output of maintained
//!    producers (extractors, fabricators). Reclaim, salvage and resources received from
//!    allies (shares or overflow) are not production, so a chain A → B → C passes on only
//!    B's own production: there is no feedback loop within a tick.
//! 2. *Wanted flow* to ally `r`: `floor(G * pct_r / 100)` milli-units. The rounding
//!    remainder (below one milli-unit per ally) stays with the giver.
//! 3. *Giver cap*: the transfer runs after production and structure upkeep, before the
//!    storage clamp. If upkeep already spent part of this tick's production so that the
//!    giver stores less than the sum of its wanted flows, every flow is scaled by
//!    `stored / sum` (floor) — sharing never puts the giver in debt.
//! 4. *Receiver room*: an ally takes at most `cap - stored` (its storage before any of this
//!    tick's transfers, at least 0). If its incoming flows exceed that room, each giver's
//!    flow is scaled by `room / incoming` (floor); what does not fit **stays with the giver**
//!    (sharing never destroys resources; the giver's own full-storage overflow then follows
//!    the existing Phase 18 overflow rule).
//! 5. Every amount is computed from the same pre-transfer snapshot, then all transfers are
//!    applied at once: the result does not depend on army id order. What a giver loses is
//!    exactly the sum of what its allies gain, to the milli-unit, every tick.
//! 6. A share is cleared (logged with `pct = 0`) as soon as the giver or receiver is
//!    defeated or the two are no longer allies (map scripts can change alliances).
//!
//! `income_mass` / `income_energy` of both sides include the transfer (the economy bar, AI
//! and coach read net income), and the per-army gross production, last tick's flows and the
//! running totals are kept for the HUD, the end-of-match summary and the coach. Only the
//! percentages are part of the state hash, and only when any is set, so games without
//! sharing hash exactly as before.

use super::*;

/// Resource index of [`Command::SetShare`]: mass.
pub const SHARE_MASS: u8 = 0;
/// Resource index of [`Command::SetShare`]: energy.
pub const SHARE_ENERGY: u8 = 1;

/// Why a share setting changed (replay timeline).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareChangeKind {
    /// Set by the giver's `SetShare` command.
    Set,
    /// Cleared because one side was defeated or they stopped being allies.
    Cleared,
}

/// One change of a share setting (the replay timeline shows these).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShareChange {
    pub tick: u64,
    pub from: ArmyId,
    pub to: ArmyId,
    pub resource: u8,
    pub pct: u8,
    pub kind: ShareChangeKind,
}

/// Phase 260: an open request of an army for a resource from its allies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ask {
    /// Tick the ask was opened.
    pub tick: u64,
    /// Amount asked for (milli).
    pub amount: i64,
    /// Received from allies (gifts and shares) since it was opened (milli).
    pub got: i64,
}

impl Ask {
    /// What is still missing (milli).
    pub fn left(&self) -> i64 {
        (self.amount - self.got).max(0)
    }
}

/// Phase 260: why an ask changed (panel history, bench).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskChangeKind {
    /// Opened, or its amount changed, by the asker's `Ask` command.
    Open,
    /// Allies gave at least the amount asked for.
    Answered,
    /// The asker withdrew it (`Ask` with amount 0).
    Withdrawn,
    /// The asker was defeated or has no ally left.
    Cleared,
}

/// Phase 260: one change of an ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskChange {
    pub tick: u64,
    pub army: ArmyId,
    pub resource: u8,
    /// Amount asked for (milli); for `Answered` the amount received.
    pub amount: i64,
    pub kind: AskChangeKind,
}

/// Phase 260: one gift that moved anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GiftRecord {
    pub tick: u64,
    pub from: ArmyId,
    pub to: ArmyId,
    /// `[mass, energy]` delivered (milli).
    pub amount: [i64; 2],
}

/// Team share settings and their bookkeeping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamShares {
    /// `(giver, receiver)` → `[mass %, energy %]`; only pairs with a non-zero share.
    pub pct: BTreeMap<(ArmyId, ArmyId), [u8; 2]>,
    /// Last tick's delivered flows `(giver, receiver)` → `[mass, energy]` (milli per tick).
    pub flow: BTreeMap<(ArmyId, ArmyId), [i64; 2]>,
    /// Running totals delivered per pair (milli).
    pub pair_total: BTreeMap<(ArmyId, ArmyId), [i64; 2]>,
    /// Per army: last tick's gross production `[mass, energy]` (milli per tick).
    pub gross: Vec<[i64; 2]>,
    /// Per army: running totals given and received `[mass, energy]` (milli).
    pub given: Vec<[i64; 2]>,
    pub received: Vec<[i64; 2]>,
    /// Every setting change, oldest first.
    pub log: Vec<ShareChange>,
    /// Phase 260 telemetry (not hashed): per army, running totals received through the
    /// Phase 18 overflow from allies' full storage `[mass, energy]` (milli).
    pub overflow_in: Vec<[i64; 2]>,
    /// Phase 260: open asks `(army, resource)` (hashed while any is open).
    pub asks: BTreeMap<(ArmyId, u8), Ask>,
    /// Phase 260: every ask change, oldest first.
    pub ask_log: Vec<AskChange>,
    /// Phase 260: every gift that moved anything, oldest first.
    pub gifts: Vec<GiftRecord>,
}

impl TeamShares {
    /// Share of `from` to `to` for `resource` in percent.
    pub fn pct_of(&self, from: ArmyId, to: ArmyId, resource: u8) -> u8 {
        self.pct.get(&(from, to)).map_or(0, |p| p[(resource & 1) as usize])
    }

    /// Sum of `from`'s shares of `resource` over every ally.
    pub fn total_out(&self, from: ArmyId, resource: u8) -> u32 {
        self.pct.iter().filter(|((f, _), _)| *f == from).map(|(_, p)| p[(resource & 1) as usize] as u32).sum()
    }

    /// Last tick's flow `from` → `to` of `resource` (milli per tick).
    pub fn flow_of(&self, from: ArmyId, to: ArmyId, resource: u8) -> i64 {
        self.flow.get(&(from, to)).map_or(0, |f| f[(resource & 1) as usize])
    }

    /// Last tick's total outgoing and incoming flow of `army` for `resource` (milli per tick).
    pub fn flow_out_in(&self, army: ArmyId, resource: u8) -> (i64, i64) {
        let r = (resource & 1) as usize;
        let out = self.flow.iter().filter(|((f, _), _)| *f == army).map(|(_, v)| v[r]).sum();
        let inn = self.flow.iter().filter(|((_, t), _)| *t == army).map(|(_, v)| v[r]).sum();
        (out, inn)
    }

    /// Last tick's gross production of `army` (milli per tick).
    pub fn gross_of(&self, army: ArmyId, resource: u8) -> i64 {
        self.gross.get(army as usize).map_or(0, |g| g[(resource & 1) as usize])
    }

    /// Running totals `(given, received)` of `army` for `resource` (milli).
    pub fn totals(&self, army: ArmyId, resource: u8) -> (i64, i64) {
        let r = (resource & 1) as usize;
        (self.given.get(army as usize).map_or(0, |g| g[r]), self.received.get(army as usize).map_or(0, |g| g[r]))
    }

    /// Phase 260: `army`'s open ask for `resource`.
    pub fn ask_of(&self, army: ArmyId, resource: u8) -> Option<&Ask> {
        self.asks.get(&(army, resource & 1))
    }

    /// Phase 260: books `amount` (milli) of `resource` delivered from `from` to `to` (shares
    /// and gifts): totals, and the receiver's open ask, which is answered once it got its
    /// amount.
    fn credit(&mut self, tick: u64, from: ArmyId, to: ArmyId, r: usize, amount: i64) {
        let n = (from.max(to) as usize) + 1;
        if self.given.len() < n {
            self.given.resize(n, [0, 0]);
            self.received.resize(n, [0, 0]);
        }
        self.pair_total.entry((from, to)).or_insert([0, 0])[r] += amount;
        self.given[from as usize][r] += amount;
        self.received[to as usize][r] += amount;
        let key = (to, r as u8);
        if let Some(a) = self.asks.get_mut(&key) {
            a.got += amount;
            if a.got >= a.amount {
                let got = a.got;
                self.asks.remove(&key);
                self.ask_log.push(AskChange {
                    tick,
                    army: to,
                    resource: r as u8,
                    amount: got,
                    kind: AskChangeKind::Answered,
                });
            }
        }
    }

    fn set(&mut self, from: ArmyId, to: ArmyId, resource: u8, pct: u8) {
        let e = self.pct.entry((from, to)).or_insert([0, 0]);
        e[(resource & 1) as usize] = pct;
        if *e == [0, 0] {
            self.pct.remove(&(from, to));
        }
    }
}

impl Skirmish {
    /// Phase 195: team share settings, flows and totals.
    pub fn team_shares(&self) -> &TeamShares {
        &self.team_shares
    }

    /// Phase 195: the most `army` may still share of `resource` with `to` (100 minus its
    /// shares of that resource to every other ally).
    pub fn share_headroom(&self, army: ArmyId, to: ArmyId, resource: u8) -> u8 {
        let others = self.team_shares.total_out(army, resource) - self.team_shares.pct_of(army, to, resource) as u32;
        100u32.saturating_sub(others) as u8
    }

    /// Whether `army` may share with `to` at all (another live army allied to it, neither a
    /// mode / map-script army).
    pub fn may_share_with(&self, army: ArmyId, to: ArmyId) -> bool {
        to != army
            && self.army(army).is_some_and(|a| !a.defeated)
            && self.army(to).is_some_and(|a| !a.defeated)
            && self.are_allies(army, to)
            && !self.is_scripted_army(army)
            && !self.is_scripted_army(to)
    }

    /// `Command::SetShare`: invalid targets, resources above 1 and percentages above 100 are
    /// rejected; a valid percentage is clamped to [`Self::share_headroom`] so the sum over
    /// all allies stays at most 100.
    pub(super) fn apply_set_share(&mut self, army: ArmyId, to: ArmyId, resource: u8, pct: u8) -> bool {
        if resource > SHARE_ENERGY || pct > 100 || !self.may_share_with(army, to) {
            return false;
        }
        let pct = pct.min(self.share_headroom(army, to, resource));
        if self.team_shares.pct_of(army, to, resource) == pct {
            return true;
        }
        self.team_shares.set(army, to, resource, pct);
        self.team_shares.log.push(ShareChange {
            tick: self.tick,
            from: army,
            to,
            resource,
            pct,
            kind: ShareChangeKind::Set,
        });
        true
    }

    /// Phase 260: whether `army` has any ally it may share with.
    pub fn has_share_ally(&self, army: ArmyId) -> bool {
        self.armies.iter().any(|a| self.may_share_with(army, a.id))
    }

    /// Phase 260 `Command::Gift`: moves up to `amount` (milli, `[mass, energy]`) from
    /// `army`'s storage to ally `to` now. Each resource is clamped to what the giver stores
    /// and to the room left in the receiver's storage; what does not fit stays with the
    /// giver (as with shares, a gift never destroys resources). Rejected (false) for an
    /// invalid receiver, a negative amount, or when nothing would move.
    pub(super) fn apply_gift(&mut self, army: ArmyId, to: ArmyId, amount: [i64; 2]) -> bool {
        if amount.iter().any(|&v| v < 0) || !self.may_share_with(army, to) {
            return false;
        }
        let (fi, ti) = (army as usize, to as usize);
        let mut moved = [0i64; 2];
        for (r, &want) in amount.iter().enumerate() {
            let (have, room) = {
                let (g, t) = (&self.armies[fi], &self.armies[ti]);
                if r == 0 { (g.mass, t.mass_cap - t.mass) } else { (g.energy, t.energy_cap - t.energy) }
            };
            moved[r] = want.min(have.max(0)).min(room.max(0));
        }
        if moved == [0, 0] {
            return false;
        }
        self.armies[fi].mass -= moved[0];
        self.armies[ti].mass += moved[0];
        self.armies[fi].energy -= moved[1];
        self.armies[ti].energy += moved[1];
        let tick = self.tick;
        let ts = &mut self.team_shares;
        for (r, &m) in moved.iter().enumerate() {
            if m > 0 {
                ts.credit(tick, army, to, r, m);
            }
        }
        ts.gifts.push(GiftRecord { tick, from: army, to, amount: moved });
        true
    }

    /// Phase 260 `Command::Ask`: opens (or changes the amount of) `army`'s ask for
    /// `resource`; `amount` 0 withdraws it. The amount is clamped to the army's storage
    /// capacity (more could never arrive). Rejected for a resource above 1, a negative
    /// amount, or an army without an ally to ask.
    pub(super) fn apply_ask(&mut self, army: ArmyId, resource: u8, amount: i64) -> bool {
        if resource > SHARE_ENERGY || amount < 0 || !self.has_share_ally(army) {
            return false;
        }
        let key = (army, resource);
        let tick = self.tick;
        if amount == 0 {
            let Some(a) = self.team_shares.asks.remove(&key) else { return true };
            self.team_shares.ask_log.push(AskChange {
                tick,
                army,
                resource,
                amount: a.amount,
                kind: AskChangeKind::Withdrawn,
            });
            return true;
        }
        let cap = self.armies[army as usize].cap_of(resource);
        let amount = amount.min(cap.max(0));
        if amount == 0 {
            return false;
        }
        let ts = &mut self.team_shares;
        let e = ts.asks.entry(key).or_insert(Ask { tick, amount, got: 0 });
        if e.amount != amount || e.tick == tick {
            e.amount = amount;
            ts.ask_log.push(AskChange { tick, army, resource, amount, kind: AskChangeKind::Open });
        }
        true
    }

    /// Clears shares whose giver or receiver is defeated or no longer allied.
    fn prune_team_shares(&mut self) {
        let stale: Vec<((ArmyId, ArmyId), [u8; 2])> = self
            .team_shares
            .pct
            .iter()
            .filter(|&(&(f, t), _)| !self.may_share_with(f, t))
            .map(|(&k, &v)| (k, v))
            .collect();
        for ((f, t), v) in stale {
            self.team_shares.pct.remove(&(f, t));
            for (r, &p) in v.iter().enumerate() {
                if p > 0 {
                    self.team_shares.log.push(ShareChange {
                        tick: self.tick,
                        from: f,
                        to: t,
                        resource: r as u8,
                        pct: 0,
                        kind: ShareChangeKind::Cleared,
                    });
                }
            }
        }
    }

    /// Moves this tick's shared production (see the module docs for the exact rule).
    /// `gross` is each army's gross production; `income` (net income this tick) is
    /// adjusted by what each army sent and received.
    pub(super) fn transfer_team_shares(&mut self, gross: &[(i64, i64)], income: &mut [(i64, i64)]) {
        let n = self.armies.len();
        let ts = &mut self.team_shares;
        ts.gross.resize(n, [0, 0]);
        for (g, &(m, e)) in ts.gross.iter_mut().zip(gross) {
            *g = [m.max(0), e.max(0)];
        }
        ts.flow.clear();
        if !ts.asks.is_empty() {
            self.prune_asks();
        }
        if self.team_shares.pct.is_empty() {
            return;
        }
        self.prune_team_shares();
        if self.team_shares.pct.is_empty() {
            return;
        }
        let ts = &mut self.team_shares;
        ts.given.resize(n, [0, 0]);
        ts.received.resize(n, [0, 0]);
        let pairs: Vec<((ArmyId, ArmyId), [u8; 2])> = ts.pct.iter().map(|(&k, &v)| (k, v)).collect();
        for r in 0..2usize {
            let stock: Vec<i64> = self.armies.iter().map(|a| if r == 0 { a.mass } else { a.energy }.max(0)).collect();
            let room: Vec<i64> = self
                .armies
                .iter()
                .map(|a| if r == 0 { a.mass_cap - a.mass } else { a.energy_cap - a.energy }.max(0))
                .collect();
            // 2. wanted flows.
            let mut want: Vec<i64> = pairs
                .iter()
                .map(|&((f, _), p)| {
                    let g = self.team_shares.gross[f as usize][r];
                    ((g as i128 * p[r] as i128) / 100) as i64
                })
                .collect();
            // 3. giver cap.
            let mut out_sum = vec![0i64; n];
            for (&((f, _), _), &w) in pairs.iter().zip(&want) {
                out_sum[f as usize] += w;
            }
            for (&((f, _), _), w) in pairs.iter().zip(want.iter_mut()) {
                let (have, sum) = (stock[f as usize], out_sum[f as usize]);
                if sum > have {
                    *w = ((*w as i128 * have as i128) / sum as i128) as i64;
                }
            }
            // 4. receiver room.
            let mut in_sum = vec![0i64; n];
            for (&((_, t), _), &w) in pairs.iter().zip(&want) {
                in_sum[t as usize] += w;
            }
            for (&((_, t), _), w) in pairs.iter().zip(want.iter_mut()) {
                let (fit, sum) = (room[t as usize], in_sum[t as usize]);
                if sum > fit {
                    *w = ((*w as i128 * fit as i128) / sum as i128) as i64;
                }
            }
            // 5. apply all at once.
            for (&((f, t), _), &w) in pairs.iter().zip(&want) {
                if w <= 0 {
                    continue;
                }
                let (fi, ti) = (f as usize, t as usize);
                if r == 0 {
                    self.armies[fi].mass -= w;
                    self.armies[ti].mass += w;
                    income[fi].0 -= w;
                    income[ti].0 += w;
                } else {
                    self.armies[fi].energy -= w;
                    self.armies[ti].energy += w;
                    income[fi].1 -= w;
                    income[ti].1 += w;
                }
                let tick = self.tick;
                let ts = &mut self.team_shares;
                ts.flow.entry((f, t)).or_insert([0, 0])[r] += w;
                ts.credit(tick, f, t, r, w);
            }
        }
    }

    /// Phase 260: closes the asks of armies that were defeated or have no ally left.
    fn prune_asks(&mut self) {
        let stale: Vec<(ArmyId, u8)> =
            self.team_shares.asks.keys().copied().filter(|&(a, _)| !self.has_share_ally(a)).collect();
        for (army, resource) in stale {
            if let Some(a) = self.team_shares.asks.remove(&(army, resource)) {
                self.team_shares.ask_log.push(AskChange {
                    tick: self.tick,
                    army,
                    resource,
                    amount: a.amount,
                    kind: AskChangeKind::Cleared,
                });
            }
        }
    }

    /// Mixes the share settings into the state hash (only when any is set), and Phase 260's
    /// open asks (only while any is open).
    pub(super) fn mix_team_shares(&self, h: &mut u64) {
        if !self.team_shares.pct.is_empty() {
            Self::mix(h, b"P195S");
            for (&(f, t), p) in &self.team_shares.pct {
                Self::mix(h, &[f, t, p[0], p[1]]);
            }
        }
        if !self.team_shares.asks.is_empty() {
            Self::mix(h, b"P260A");
            for (&(a, r), k) in &self.team_shares.asks {
                Self::mix(h, &[a, r]);
                Self::mix(h, &k.tick.to_le_bytes());
                Self::mix(h, &k.amount.to_le_bytes());
                Self::mix(h, &k.got.to_le_bytes());
            }
        }
    }
}

impl Army {
    /// Phase 260: storage capacity of `resource` (milli).
    pub fn cap_of(&self, resource: u8) -> i64 {
        if resource == SHARE_MASS { self.mass_cap } else { self.energy_cap }
    }

    /// Phase 260: stored `resource` (milli).
    pub fn stock_of(&self, resource: u8) -> i64 {
        if resource == SHARE_MASS { self.mass } else { self.energy }
    }
}
