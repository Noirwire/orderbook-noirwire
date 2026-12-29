//! Loss bounds of the next layout (`docs/next-layout/08-loss-bounds.md`, sections 3 to
//! 8): each group's cap on what the insurance seat spends, the withdrawal hold and the
//! profit wait, the principal a seat has paid in, the house's offset of a bankrupt
//! position, and liquidation on a settling mark. Every rule is off until the caller
//! passes it, and with every rule off each call here is the call it wraps.

use crate::error::{EngineError, EngineResult};
use crate::journal::Journal;
use crate::liquidation::{
    liquidate_accounts_ruled, liquidate_range_ruled, liquidate_ruled, AccountsOutcome,
    AccountsRequest, LiquidationOutcome, LiquidationRequest, RangeOutcome, RangeRequest, SeatWork,
};
use crate::margin::{counted_equity, withdrawal_equity, MarketRisk, Risk};
use crate::math::{index, BPS_DENOMINATOR};
use crate::overflow::{wide_of, OverflowStore, Wide, ROW_FLAGS, SIDECAR_ROW_LEN};
use crate::risk_page::{has_market, market_bit, RiskRow};
use crate::seats::{
    cover_shortfall, cover_shortfall_range, owned_seat, withdraw_unheld, Asset, Env,
};
use crate::sizing::{group_of, SizingSettings, GROUPS};
use crate::state::{
    LedgerMut, MarketMut, MarketParams, Seat, Trader, INSURANCE_SEAT, MARKET_IDS,
    ORACLE_DISLOCATED, ORACLE_SETTLING,
};

/// What a liquidation may do beyond the current rules. The default is none of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossRules {
    /// The most the insurance seat may pay toward shortfalls in the call: the room of the
    /// market's group (`group_room`). None leaves it uncapped. With a room the insurance
    /// seat pays a cross account's debt only up to the loss of the leg whose takeover left
    /// it flat, and that account's largest loss is taken last (08, 3.1).
    pub insurance_room: Option<u64>,
    /// The house seat, which takes a bankrupt position over at its bankruptcy price before
    /// any liquidator (08, 5).
    pub house: Option<u32>,
    /// A fresh mark whose gap is confirmed and still settling may act (08, 6).
    pub settling: bool,
    /// The paused markets, as a mask of market ids, whose legs may not be taken now. Read
    /// with a room, and by the debt marks, where a paused leg may not act.
    pub paused: u64,
    /// With the profit wait, each group's planned gap and markets: a takeover that leaves
    /// its target a debt marks the markets of its legs (`debt_marks_on`; 08, 4.5). None
    /// marks nothing.
    pub debt_marks: Option<PlannedGaps>,
}

/// Each group's planned gap in basis points (`SizingSettings::gap_bps`) and its perp
/// markets as a mask of market ids, which value a leg whose mark may not act as a
/// withdrawal does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlannedGaps {
    pub gap_bps: [u16; GROUPS],
    pub markets: [u64; GROUPS],
}

impl LossRules {
    /// The room left once the insurance seat has paid `spent` in the call.
    pub(crate) fn spend_room(&mut self, spent: u64) {
        self.insurance_room = self.insurance_room.map(|room| room.saturating_sub(spent));
    }
}

/// What a liquidation under `LossRules` did that its outcome does not say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossTally {
    /// What the insurance seat paid toward shortfalls, which the market's row adds to its
    /// `insurance_spent`.
    pub insurance_spent: u64,
    /// Lots the house took over at a bankruptcy price.
    pub house_lots: u64,
    /// The last price it took them at.
    pub house_price: u64,
    /// The markets a takeover marked, as a mask of market ids, whose rows take
    /// `debt_waits` (08, 4.5).
    pub debt_waits: u64,
    /// The markets a takeover armed, as a mask of market ids, whose rows take `owing`
    /// (08, 4.5).
    pub owing: u64,
}

/// The markets a takeover or a wind-down's settlement marks (08, 4.5), each a mask of
/// market ids: `debt_waits` for a debt only legs whose mark may not act carry, `owing`
/// for a debt left on legs whose mark may still act.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DebtMarks {
    pub debt_waits: u64,
    pub owing: u64,
}

impl LossTally {
    pub(crate) fn add(&mut self, other: &LossTally) -> EngineResult<()> {
        let overflow = EngineError::MathOverflow;
        self.insurance_spent = self
            .insurance_spent
            .checked_add(other.insurance_spent)
            .ok_or(overflow)?;
        self.house_lots = self
            .house_lots
            .checked_add(other.house_lots)
            .ok_or(overflow)?;
        if other.house_lots > 0 {
            self.house_price = other.house_price;
        }
        self.debt_waits |= other.debt_waits;
        self.owing |= other.owing;
        Ok(())
    }
}

/// What each group's perp markets have had the insurance seat pay since the admin last
/// cleared them: the sum of their rows' `insurance_spent`, by group. `rows` holds each
/// perp market's asset class and spend.
pub fn spent_by_group(rows: impl Iterator<Item = (u8, u64)>) -> EngineResult<[u64; GROUPS]> {
    let mut spent = [0u64; GROUPS];
    for (asset_class, amount) in rows {
        let total = spent
            .get_mut(group_of(asset_class)?)
            .ok_or(EngineError::InvariantBroken)?;
        *total = total.checked_add(amount).ok_or(EngineError::MathOverflow)?;
    }
    Ok(spent)
}

/// What the insurance seat may still pay toward a shortfall of `group` (08, 3.1): the
/// group's share of the fund as it stood before any recorded spend, `insurance` (its
/// collateral, nothing when negative) plus everything spent, less what the group has
/// spent. Zero once the group's spend reaches its share; it never goes below zero.
pub fn group_room(
    settings: &SizingSettings,
    group: usize,
    insurance: i64,
    spent: &[u64; GROUPS],
) -> EngineResult<u64> {
    let overflow = EngineError::MathOverflow;
    let share = settings
        .share_bps
        .get(group)
        .copied()
        .ok_or(EngineError::SizingSettingsInvalid)?;
    let mut base = u128::from(u64::try_from(insurance).unwrap_or(0));
    for amount in spent {
        base = base.checked_add(u128::from(*amount)).ok_or(overflow)?;
    }
    let cap = base
        .checked_mul(u128::from(share))
        .and_then(|scaled| scaled.checked_div(BPS_DENOMINATOR))
        .ok_or(overflow)?;
    let used = u128::from(*spent.get(group).ok_or(EngineError::InvariantBroken)?);
    Ok(u64::try_from(cap.saturating_sub(used)).unwrap_or(u64::MAX))
}

/// The insurance seat with its collateral above `room` set aside, so the call between
/// `hide` and `restore` can pay at most `room` from it; nothing is set aside when `room`
/// is none or the seat holds no more.
fn hide(seats: &mut [Seat], room: Option<u64>) -> EngineResult<i64> {
    let Some(room) = room else {
        return Ok(0);
    };
    let Some(seat) = seats.get_mut(index(INSURANCE_SEAT)?) else {
        return Ok(0);
    };
    let room = i64::try_from(room).unwrap_or(i64::MAX);
    let hidden = seat.collateral.saturating_sub(room).max(0);
    seat.collateral = seat
        .collateral
        .checked_sub(hidden)
        .ok_or(EngineError::MathOverflow)?;
    Ok(hidden)
}

fn restore(seats: &mut [Seat], hidden: i64) -> EngineResult<()> {
    if hidden == 0 {
        return Ok(());
    }
    let seat = seats
        .get_mut(index(INSURANCE_SEAT)?)
        .ok_or(EngineError::InvariantBroken)?;
    seat.collateral = seat
        .collateral
        .checked_add(hidden)
        .ok_or(EngineError::MathOverflow)?;
    Ok(())
}

fn insurance_of(seats: &[Seat]) -> i64 {
    index(INSURANCE_SEAT)
        .ok()
        .and_then(|at| seats.get(at))
        .map_or(0, |seat| seat.collateral)
}

/// `liquidate` under `rules` (`crate::liquidate`): the insurance seat pays the target's
/// shortfall up to the room alone, what is left falling to the fee seat and then to the
/// market's record as always; the house takes first; a settling mark may act.
#[allow(clippy::too_many_arguments)]
pub fn liquidate_with(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &LiquidationRequest,
    rules: &LossRules,
) -> EngineResult<(LiquidationOutcome, LossTally)> {
    liquidate_ruled(
        ledger, market, journal, overflow, env, liquidator, request, rules,
    )
}

/// `liquidate_range` under `rules`, the room shared by every takeover of the sweep: each
/// pays from what the ones before it left, so the penalty share a takeover credits the
/// insurance seat never widens it.
#[allow(clippy::too_many_arguments)]
pub fn liquidate_range_with(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &RangeRequest,
    rules: &LossRules,
) -> EngineResult<(RangeOutcome, LossTally)> {
    liquidate_range_metered(
        ledger,
        market,
        journal,
        overflow,
        env,
        liquidator,
        request,
        rules,
        &mut |_| true,
    )
}

/// `liquidate_range_with` that ends at the first seat `afford` refuses, asked with the
/// markets a valuation of the seat reads or zero for a seat passed over, so a caller
/// bounds a sweep by what its seats cost and not by how many there are: a sweep over seats
/// holding nothing on the market runs far, one over seats holding many positions stops
/// early, and neither fails for want of compute.
#[allow(clippy::too_many_arguments)]
pub fn liquidate_range_metered(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &RangeRequest,
    rules: &LossRules,
    afford: &mut dyn FnMut(usize) -> bool,
) -> EngineResult<(RangeOutcome, LossTally)> {
    liquidate_range_ruled(
        ledger, market, journal, overflow, env, liquidator, request, rules, afford,
    )
}

/// The account-wide sweep under `rules` and `afford`, as `liquidate_range_metered` is the
/// range: the room is the acting market's group's, shared by every takeover of the call.
#[allow(clippy::too_many_arguments)]
pub fn liquidate_accounts_metered(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &AccountsRequest,
    rules: &LossRules,
    afford: &mut dyn FnMut(SeatWork) -> bool,
) -> EngineResult<(AccountsOutcome, LossTally)> {
    liquidate_accounts_ruled(
        ledger, market, journal, overflow, env, liquidator, request, rules, afford,
    )
}

/// What a cover paid and what of it came from the insurance seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoverTally {
    pub paid: u64,
    pub insurance_spent: u64,
}

/// `cover_shortfall` with the insurance seat paying at most `room`, the fee seat then
/// paying as always.
pub fn cover_shortfall_with(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    overflow: Option<&mut OverflowStore<'_>>,
    seat: u32,
    room: Option<u64>,
) -> EngineResult<CoverTally> {
    covered(ledger, room, |ledger| {
        cover_shortfall(ledger, params, overflow, seat)
    })
}

/// `cover_shortfall_range` with the insurance seat paying at most `room` over the range.
pub fn cover_shortfall_range_with(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    overflow: Option<&mut OverflowStore<'_>>,
    start: u32,
    count: u16,
    room: Option<u64>,
) -> EngineResult<CoverTally> {
    covered(ledger, room, |ledger| {
        cover_shortfall_range(ledger, params, overflow, start, count)
    })
}

fn covered(
    ledger: &mut LedgerMut<'_>,
    room: Option<u64>,
    cover: impl FnOnce(&mut LedgerMut<'_>) -> EngineResult<u64>,
) -> EngineResult<CoverTally> {
    let hidden = hide(ledger.seats, room)?;
    let before = insurance_of(ledger.seats);
    let paid = cover(ledger);
    let after = insurance_of(ledger.seats);
    restore(ledger.seats, hidden)?;
    let spent = before
        .checked_sub(after)
        .and_then(|spent| u64::try_from(spent).ok())
        .ok_or(EngineError::InvariantBroken)?;
    Ok(CoverTally {
        paid: paid?,
        insurance_spent: spent,
    })
}

/// The group of a market of no group, such as a spot market.
pub const NO_GROUP: u8 = u8::MAX;

/// The profit wait (08, 4): the seat's principal, the wait and the last moment any perp
/// market was seen unsettled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfitWait {
    pub principal: u64,
    /// Seconds profit waits after the last market settles.
    pub wait: u32,
    /// The latest `settled_at` of every perp market's row.
    pub last_unsettled: i64,
    /// With the group wait, what holds this seat's profit (`WaitScope`), read in place of
    /// `last_unsettled`; none for the exchange-wide wait.
    pub scope: Option<WaitScope>,
}

/// The group wait as one seat's withdrawal reads it (08, 4.2): profit waits while `wide`
/// holds, or while a group the seat is bound to (`bits`) is among those that wait
/// (`waiting`), as `wait_scope` and `wait_bits_of` give them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaitScope {
    pub wide: bool,
    pub waiting: u8,
    pub bits: u8,
}

/// A market's risk row with its page's `wide_at` (`RiskPageHeader`), as the group wait
/// reads them (`each_row_wait`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowWait {
    pub row: RiskRow,
    pub wide_at: u32,
}

/// The group wait at `now` over the rows of every perp market (08, 4.2), each read at that
/// moment, rows of other markets passed over: whether profit waits for every seat, and the
/// groups that wait, bit `g` for group `g`.
///
/// - Every seat waits while a row is unsettled at `now`, an open incident or a record
///   (`RiskRow::is_unsettled_at`), and for `wait` after its page's `wide_at`.
/// - A group waits while one of its rows is unsettled at `now`, and for `wait` after its
///   `settled_at`. The bits a call writes into a seat take every group that waits, so a
///   seat that trades during an incident stays bound for the wait after it closes.
///
/// `SizingSettingsInvalid` for a perp row of no known group.
pub fn wait_scope(
    rows: impl IntoIterator<Item = RowWait>,
    now: i64,
    wait: u32,
) -> EngineResult<(bool, u8)> {
    let within = |since: i64| now < since.saturating_add(i64::from(wait));
    let (mut wide, mut waiting) = (false, 0u8);
    for RowWait { row, wide_at } in rows {
        if !row.is_perp() {
            continue;
        }
        let unsettled = row.is_unsettled_at(now);
        wide |= unsettled || within(i64::from(wide_at));
        if unsettled || within(row.settled_at) {
            waiting |= group_wait_bit(group_of(row.asset_class)?)?;
        }
    }
    Ok((wide, waiting))
}

fn group_wait_bit(group: usize) -> EngineResult<u8> {
    u32::try_from(group)
        .ok()
        .and_then(|group| 1u8.checked_shl(group))
        .filter(|bit| *bit & !ALL_GROUPS == 0)
        .ok_or(EngineError::InvariantBroken)
}

/// Every group's bit.
const ALL_GROUPS: u8 = 0b111;
const _: () = assert!(GROUPS == 3);

/// The wait bits a call writes into each seat it touches (08, 4.2): a seat keeps the bits
/// in `keep` and, when its position changed in the call, gains `bind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupWaits {
    pub bind: u8,
    pub keep: u8,
}

impl GroupWaits {
    /// For a call that cannot read every perp row: a trade binds every group, and no bit
    /// is cleared.
    pub const UNKNOWN: GroupWaits = GroupWaits {
        bind: ALL_GROUPS,
        keep: ALL_GROUPS,
    };

    /// For a call that read every perp row and found the groups `waiting` (`wait_scope`):
    /// a trade binds the seat to each of them, and the bits of the others are cleared.
    pub const fn known(waiting: u8) -> GroupWaits {
        GroupWaits {
            bind: waiting,
            keep: waiting,
        }
    }

    /// The bits written into a seat that held `bits`, whose position changed in the call
    /// when `traded`.
    pub(crate) const fn written(&self, bits: u8, traded: bool) -> u8 {
        (bits & self.keep) | if traded { self.bind } else { 0 }
    }
}

/// Which withdrawal hold applies (08, 3.2 and 4), and how a withdrawal values a position
/// whose mark is not fresh (05, 7.5). The default is the current rule for both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hold<'a> {
    /// The group of each market of `env.markets`, by market id, `NO_GROUP` for one with
    /// none. Read while `scoped`, and with `valuation_marks` for a frozen leg's gap.
    pub groups: &'a [u8],
    /// Each group's planned gap in basis points, as the sizing settings hold it
    /// (`SizingSettings::gap_bps`), 0 for a group whose gap was never set. Read only while
    /// `valuation_marks`.
    pub gap_bps: [u16; GROUPS],
    /// A dislocated market holds only the seats with a position or an order in its group.
    pub scoped: bool,
    /// The profit wait replaces every hold.
    pub profit_wait: Option<ProfitWait>,
    /// A cross position whose mark is not fresh is valued at a frozen mark or a
    /// settlement price, its profit counted as zero, instead of refusing the withdrawal.
    pub valuation_marks: bool,
}

/// `withdraw` under `hold`. A spot withdrawal is never held. A collateral withdrawal:
///
/// - with the profit wait, is refused with `ProfitWaiting` when it is above the seat's
///   principal, or its collateral when that is less, while any perp market is unsettled
///   or until the wait has passed since the last one settled, or with the group wait
///   (`ProfitWait::scope`) while every seat waits or a group the seat is bound to waits
///   (`wait_scope`); nothing else holds it, and a seat with a position on a dislocated
///   market is still refused by the freshness check every withdrawal makes;
/// - else, while any market records a shortfall, `ShortfallOutstanding`, and while any
///   perp market is settling, `OracleIncident`, for every seat, as now;
/// - else, while a perp market is dislocated, `OracleIncident` for every seat, or when
///   `scoped` only for a seat with a position or an order on a market of its group.
///
/// Then, with `valuation_marks`, the seat's own checks value each cross position as 05,
/// 7.5 says (`MarketRisk::withdrawal_price`), a frozen leg at the edge of its group's
/// planned gap; without it every position needs a fresh mark, as now.
#[allow(clippy::too_many_arguments)]
pub fn withdraw_held(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    asset: Asset,
    amount: u64,
    hold: &Hold<'_>,
) -> EngineResult<()> {
    if asset == Asset::Collateral && amount > 0 {
        check_hold(ledger, overflow.as_deref(), env, trader, amount, hold)?;
    }
    let valuation = hold.valuation_marks.then_some(hold);
    withdraw_unheld(ledger, overflow, env, trader, asset, amount, valuation)
}

impl Hold<'_> {
    /// The planned gap of `market`'s group, 0 for a market of no group.
    pub(crate) fn planned_gap(&self, market: usize) -> u16 {
        self.groups
            .get(market)
            .and_then(|group| self.gap_bps.get(usize::from(*group)))
            .copied()
            .unwrap_or(0)
    }
}

fn check_hold(
    ledger: &LedgerMut<'_>,
    overflow: Option<&OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    amount: u64,
    hold: &Hold<'_>,
) -> EngineResult<()> {
    let shortfall = env.markets.iter().any(|m| m.uncovered_shortfall > 0);
    if let Some(wait) = hold.profit_wait {
        let waits = match wait.scope {
            Some(scope) => scope.wide || scope.bits & scope.waiting != 0,
            None => {
                let unsettled = shortfall || env.markets.iter().any(MarketRisk::has_incident);
                let ends = wait.last_unsettled.saturating_add(i64::from(wait.wait));
                unsettled || env.now < ends
            }
        };
        if waits {
            let seat = owned_seat(ledger.seats, trader)?;
            let held = u64::try_from(seat.collateral).unwrap_or(0);
            if amount > wait.principal.min(held) {
                return Err(EngineError::ProfitWaiting);
            }
        }
        return Ok(());
    }
    if shortfall {
        return Err(EngineError::ShortfallOutstanding);
    }
    let in_state = |health: u8| {
        env.markets
            .iter()
            .any(|m| m.is_perp && m.oracle_health == health)
    };
    if in_state(ORACLE_SETTLING) {
        return Err(EngineError::OracleIncident);
    }
    let mut dislocated = 0u32;
    for (id, market) in env.markets.iter().enumerate() {
        if market.is_perp && market.oracle_health == ORACLE_DISLOCATED {
            dislocated |= group_bit(hold, id);
        }
    }
    if dislocated == 0 {
        return Ok(());
    }
    if !hold.scoped {
        return Err(EngineError::OracleIncident);
    }
    let seat = owned_seat(ledger.seats, trader)?;
    let wide = wide_of(trader.seat, seat, overflow)?;
    for (market, slot) in wide.positions() {
        let holds = slot.base != 0 || slot.open_bid_lots != 0 || slot.open_ask_lots != 0;
        if holds && group_bit(hold, market) & dislocated != 0 {
            return Err(EngineError::OracleIncident);
        }
    }
    Ok(())
}

/// The bit of market `id`'s group; every bit for a market whose group is not known, so
/// an unknown market holds every seat that is in any group.
fn group_bit(hold: &Hold<'_>, id: usize) -> u32 {
    match hold.groups.get(id) {
        Some(group) if usize::from(*group) < GROUPS => {
            1u32.checked_shl(u32::from(*group)).unwrap_or(u32::MAX)
        }
        _ => u32::MAX,
    }
}

impl PlannedGaps {
    /// The group of each market id, `NO_GROUP` for one in no group's mask.
    fn groups(&self) -> [u8; MARKET_IDS] {
        let mut groups = [NO_GROUP; MARKET_IDS];
        for (id, group) in (0u8..).zip(groups.iter_mut()) {
            let found = self.markets.iter().position(|mask| has_market(*mask, id));
            if let Some(found) = found.and_then(|found| u8::try_from(found).ok()) {
                *group = found;
            }
        }
        groups
    }
}

/// The markets a takeover of `market` marks (08, 4.5), with `rules.debt_marks`, read from
/// the account that carries `market` in `seat` once the takeover is done, its bucket or
/// its cross account, wound-down legs aside; none without them or without a leg:
///
/// - while a leg may act (a mark that may act, on a market not in `rules.paused`), the
///   market of each such leg takes `owing` when the account is below zero as the
///   liquidation counts it (`counted_equity`, every leg read whatever its price), the
///   valuation the next takeover of that leg uses, so a solvent account arms nothing;
/// - else the market of each leg takes `debt_waits` when the account's equity as a
///   withdrawal values it is below zero or cannot be computed. A leg no price values, such
///   as one on a dislocated or stale feed, is never an error: it is equity that cannot be
///   computed.
pub(crate) fn debt_marks_on(
    seat: &Wide,
    risk: &Risk<'_>,
    market: usize,
    now: i64,
    rules: &LossRules,
) -> EngineResult<DebtMarks> {
    let none = DebtMarks::default();
    let Some(gaps) = rules.debt_marks else {
        return Ok(none);
    };
    let mut account = *seat;
    account.focus(market)?;
    let (mut acting, mut idle) = (0u64, 0u64);
    for (id, slot) in account.in_focus() {
        if slot.base == 0 {
            continue;
        }
        let leg = risk.leg(id)?;
        if leg.wound_down {
            continue;
        }
        let bit = u8::try_from(id).ok().and_then(market_bit).unwrap_or(0);
        let paused = rules.paused & bit != 0;
        if leg.liquidation_mark(now, rules.settling).is_some() && !paused {
            acting |= bit;
        } else {
            idle |= bit;
        }
    }
    if acting != 0 {
        let below = counted_equity(&account, risk, now, rules.settling)? < 0;
        return Ok(DebtMarks {
            owing: if below { acting } else { 0 },
            ..none
        });
    }
    if idle == 0 {
        return Ok(none);
    }
    let groups = gaps.groups();
    let hold = Hold {
        groups: &groups,
        gap_bps: gaps.gap_bps,
        valuation_marks: true,
        ..Hold::default()
    };
    let below = withdrawal_equity(&account, risk, now, &hold).map_or(true, |equity| equity < 0);
    Ok(DebtMarks {
        debt_waits: if below { idle } else { 0 },
        ..none
    })
}

/// The markets a wind-down's settlement of `seat` on `market` marks (08, 4.5): the
/// takeover's rule (`debt_marks_on`), read from the seat as the settlement left it in
/// `seats` and `overflow`, with every market as `markets` holds it, wound-down legs aside.
/// The seat's own state never fails it.
pub fn settlement_debt_marks(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    markets: &[MarketRisk],
    market: usize,
    seat: u32,
    now: i64,
    rules: &LossRules,
) -> EngineResult<DebtMarks> {
    let stored = seats.get(index(seat)?).ok_or(EngineError::SeatOutOfRange)?;
    let wide = wide_of(seat, stored, overflow)?;
    debt_marks_on(&wide, &Risk::new(markets), market, now, rules)
}

/// Where a seat's principal lives in its sidecar row (08, 4.1): the low four bytes at
/// row offset 116 and the high four at 124, both reserved in the row's layout.
pub const PRINCIPAL_LOW_AT: usize = 116;
pub const PRINCIPAL_HIGH_AT: usize = 124;

fn principal_window(seat: u32, at: usize) -> EngineResult<core::ops::Range<usize>> {
    let start = usize::try_from(seat)
        .ok()
        .and_then(|seat| seat.checked_mul(SIDECAR_ROW_LEN))
        .and_then(|row| row.checked_add(at))
        .ok_or(EngineError::MathOverflow)?;
    let end = start.checked_add(4).ok_or(EngineError::MathOverflow)?;
    Ok(start..end)
}

/// Seat `seat`'s principal, from the sidecar's rows (the bytes after its prefix).
pub fn principal_of(rows: &[u8], seat: u32) -> EngineResult<u64> {
    let half = |at: usize| -> EngineResult<u64> {
        let bytes = rows
            .get(principal_window(seat, at)?)
            .ok_or(EngineError::ChainIncomplete)?;
        let mut word = [0u8; 4];
        word.copy_from_slice(bytes);
        Ok(u64::from(u32::from_le_bytes(word)))
    };
    Ok(half(PRINCIPAL_LOW_AT)? | (half(PRINCIPAL_HIGH_AT)? << 32))
}

/// Writes seat `seat`'s principal into the sidecar's rows.
pub fn set_principal(rows: &mut [u8], seat: u32, principal: u64) -> EngineResult<()> {
    let low = u32::try_from(principal & u64::from(u32::MAX)).unwrap_or(u32::MAX);
    let high = u32::try_from(principal >> 32).unwrap_or(u32::MAX);
    for (at, word) in [(PRINCIPAL_LOW_AT, low), (PRINCIPAL_HIGH_AT, high)] {
        rows.get_mut(principal_window(seat, at)?)
            .ok_or(EngineError::ChainIncomplete)?
            .copy_from_slice(&word.to_le_bytes());
    }
    Ok(())
}

/// Where a seat's wait bits live in its sidecar row's flags byte (`ROW_FLAGS`): bit
/// `WAIT_BITS_SHIFT + g` for group `g`, flag bits 5 to 7, which no other flag takes.
const WAIT_BITS_SHIFT: u32 = 5;

fn flags_at(seat: u32) -> EngineResult<usize> {
    usize::try_from(seat)
        .ok()
        .and_then(|seat| seat.checked_mul(SIDECAR_ROW_LEN))
        .and_then(|row| row.checked_add(ROW_FLAGS))
        .ok_or(EngineError::MathOverflow)
}

/// Seat `seat`'s wait bits (08, 4.2), bit `g` for group `g`, from the sidecar's rows.
pub fn wait_bits_of(rows: &[u8], seat: u32) -> EngineResult<u8> {
    let flags = rows
        .get(flags_at(seat)?)
        .ok_or(EngineError::ChainIncomplete)?;
    Ok(flags >> WAIT_BITS_SHIFT)
}

/// Writes seat `seat`'s wait bits into the sidecar's rows, every other flag of the byte
/// kept. Bits past the last group are `InvariantBroken`.
pub fn set_wait_bits(rows: &mut [u8], seat: u32, bits: u8) -> EngineResult<()> {
    if bits & !ALL_GROUPS != 0 {
        return Err(EngineError::InvariantBroken);
    }
    let flags = rows
        .get_mut(flags_at(seat)?)
        .ok_or(EngineError::ChainIncomplete)?;
    *flags = (*flags & !(ALL_GROUPS << WAIT_BITS_SHIFT)) | (bits << WAIT_BITS_SHIFT);
    Ok(())
}

/// The principal after `amount` is paid into collateral that held `before`: what was
/// paid in, net of what was paid out, never more than the collateral held before the
/// payment, so a loss lowers it and a seat given to a new owner starts from nothing.
pub fn principal_after_deposit(principal: u64, before: i64, amount: u64) -> u64 {
    principal
        .min(u64::try_from(before).unwrap_or(0))
        .saturating_add(amount)
}

/// The principal after `amount` is paid out of collateral that held `before`; never
/// below zero.
pub fn principal_after_withdrawal(principal: u64, before: i64, amount: u64) -> u64 {
    principal
        .min(u64::try_from(before).unwrap_or(0))
        .saturating_sub(amount)
}
