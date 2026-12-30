use crate::error::{EngineError, EngineResult};
use crate::loss::Hold;
use crate::math::{
    add, bps_ceil, credit_signed, i64_from, mul, signed, sub, u64_from, BPS_DENOMINATOR_SIGNED,
};
use crate::overflow::{Wide, MAX_POSITIONS};
use crate::session::{PriceFields, SessionFields, SESSION_CLOSED, SESSION_OPEN};
use crate::sizing::MIN_GAP_BPS;
use crate::state::{
    BookHeader, MarketKind, MarketParams, PerpSlot, Price, Side, EMPTY_SLOT, ORACLE_DISLOCATED,
    ORACLE_HEALTHY, ORACLE_SETTLING,
};

/// What a margin calculation needs to know about one market. The caller builds one per
/// market, indexed by market id, so a cross-margin account can be valued in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketRisk {
    pub is_perp: bool,
    pub mark: u64,
    pub publish_time: i64,
    pub max_price_age: i64,
    pub funding_index: i64,
    /// RULES 6: a recorded shortfall on any market stops collateral withdrawals.
    pub uncovered_shortfall: u64,
    pub im_bps: u16,
    pub mm_bps: u16,
    /// RULES 9: a dislocated market cannot value a position; any perp that is not
    /// healthy stops collateral withdrawals.
    pub oracle_health: u8,
    /// The stored session of the market's risk row and when it last changed; a market's
    /// own accounts hold neither, so `new` reads the market open.
    pub session: u8,
    pub session_changed_at: i64,
    /// The planned gap of the market's group in basis points, as the root's sizing
    /// settings hold it, 0 for a market of no group or a table built without them.
    pub gap_bps: u16,
    /// The row's wound-down flag: the market is wound down and `mark` is the price it
    /// settles at (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.9).
    pub wound_down: bool,
}

impl MarketRisk {
    pub const NONE: MarketRisk = MarketRisk {
        is_perp: false,
        mark: 0,
        publish_time: 0,
        max_price_age: 0,
        funding_index: 0,
        uncovered_shortfall: 0,
        im_bps: 0,
        mm_bps: 0,
        oracle_health: ORACLE_HEALTHY,
        session: SESSION_OPEN,
        session_changed_at: 0,
        gap_bps: 0,
        wound_down: false,
    };

    pub fn new(params: &MarketParams, price: &Price, book: &BookHeader) -> MarketRisk {
        MarketRisk {
            is_perp: matches!(params.kind(), Ok(MarketKind::Perp)),
            mark: price.price,
            publish_time: price.publish_time,
            max_price_age: params.max_price_age,
            funding_index: book.funding_index,
            uncovered_shortfall: params.uncovered_shortfall,
            im_bps: params.im_bps,
            mm_bps: params.mm_bps,
            oracle_health: params.oracle_health,
            session: SESSION_OPEN,
            session_changed_at: 0,
            gap_bps: 0,
            wound_down: false,
        }
    }

    /// RULES 9: a feed older than `max_age` is stale. A missing price, one stamped
    /// later than `now`, or a dislocated one, is treated as stale too. A wound-down
    /// market's mark is its settlement price, never a live mark, so it is never fresh
    /// (05 7.9).
    pub fn is_fresh(&self, now: i64) -> bool {
        !self.wound_down && self.has_mark() && is_fresh(self.publish_time, self.max_price_age, now)
    }

    /// RULES 8 and 9: the one test of a mark that may act. A mark may settle a
    /// liquidation, set a trigger, report a trigger's status or fire one only while the
    /// market is healthy, not dislocated or settling, and the mark is no older than
    /// `max_price_age`. Returns the mark when it passes.
    pub fn usable_mark(&self, now: i64) -> Option<u64> {
        (self.oracle_health == ORACLE_HEALTHY && self.is_fresh(now)).then_some(self.mark)
    }

    /// The mark a liquidation may act on: `usable_mark`, and with `settling` also a
    /// fresh mark whose gap is confirmed and still settling
    /// (`docs/next-layout/08-loss-bounds.md`, 6). A dislocated mark never acts.
    pub(crate) fn liquidation_mark(&self, now: i64, settling: bool) -> Option<u64> {
        let confirmed = settling && self.oracle_health == ORACLE_SETTLING;
        let usable = self.usable_mark(now);
        usable.or_else(|| (confirmed && self.is_fresh(now)).then_some(self.mark))
    }

    /// The price a liquidation counts a target's leg on this market at
    /// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5, "Liquidations, as
    /// built"): on a wound-down market the mark, its settlement price, with the profit
    /// counted as zero; a mark that may act (`liquidation_mark`), in full; anything else,
    /// closed, silent, dislocated or not healthy, the stored mark moved against the leg
    /// across its group's planned gap, never less than `MIN_GAP_BPS`, with the profit
    /// counted as zero. A valuation only: never a price a fill or a takeover acts at.
    fn counted_price(&self, now: i64, settling: bool) -> WithdrawalPrice {
        if self.wound_down {
            return WithdrawalPrice::unconfirmed(self.mark, 0);
        }
        match self.liquidation_mark(now, settling) {
            Some(mark) => WithdrawalPrice::live(mark),
            None => WithdrawalPrice::unconfirmed(self.mark, self.gap_bps.max(MIN_GAP_BPS)),
        }
    }

    /// A closed market's frozen mark: healthy, not zero, stamped no later than `now`, no
    /// older than `max_price_age` when the market closed (or published since), and read
    /// at most `CLOSED_VALUATION_MAX` after the close (`SessionFields::valuation_mark`).
    fn frozen_mark(&self, now: i64) -> Option<u64> {
        if !self.is_perp || self.session != SESSION_CLOSED || self.publish_time > now {
            return None;
        }
        let fresh_at_close = self
            .session_changed_at
            .checked_sub(self.publish_time)
            .is_some_and(|age| age <= self.max_price_age);
        let fields = SessionFields {
            session: self.session,
            session_changed_at: self.session_changed_at,
            ..SessionFields::default()
        };
        let price = PriceFields {
            mark: self.mark,
            publish_time: self.publish_time,
            max_price_age: u32::try_from(self.max_price_age).unwrap_or(u32::MAX),
            oracle_health: self.oracle_health,
            incident_open: u8::from(self.oracle_health != ORACLE_HEALTHY),
        };
        fields
            .valuation_mark(&price, now)
            .filter(|_| fresh_at_close)
    }

    /// The price a withdrawal values a position on this market at
    /// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5): on a wound-down
    /// market the mark, which is then its settlement price; else a fresh mark; else the
    /// frozen mark of a closed market, across `gap_bps`, its group's planned gap, when that
    /// is not zero. None when there is none of them.
    fn withdrawal_price(&self, now: i64, gap_bps: u16) -> Option<WithdrawalPrice> {
        if self.wound_down {
            return Some(WithdrawalPrice::unconfirmed(self.mark, 0));
        }
        if self.is_fresh(now) {
            return Some(WithdrawalPrice::live(self.mark));
        }
        if gap_bps == 0 {
            return None;
        }
        self.frozen_mark(now)
            .map(|mark| WithdrawalPrice::unconfirmed(mark, gap_bps))
    }

    fn has_mark(&self) -> bool {
        self.mark > 0 && self.oracle_health != ORACLE_DISLOCATED
    }

    /// RULES 9: a perp whose source is dislocated or whose gap is still settling.
    pub(crate) fn has_incident(&self) -> bool {
        self.is_perp && self.oracle_health != ORACLE_HEALTHY
    }
}

pub(crate) fn is_fresh(publish_time: i64, max_age: i64, now: i64) -> bool {
    now.checked_sub(publish_time)
        .is_some_and(|age| age >= 0 && age <= max_age)
}

/// What a withdrawal values one position at (`MarketRisk::withdrawal_price`), and a
/// liquidation counts one at (`MarketRisk::counted_price`).
#[derive(Clone, Copy)]
struct WithdrawalPrice {
    /// The price the position's margin is taken at.
    price: u64,
    /// The planned gap the position is valued across, 0 at a fresh mark or a settlement
    /// price.
    gap_bps: u16,
    /// True at a fresh mark. At any other price the position's loss counts in full and its
    /// profit as zero.
    profit_counts: bool,
}

impl WithdrawalPrice {
    fn live(price: u64) -> Self {
        WithdrawalPrice {
            price,
            gap_bps: 0,
            profit_counts: true,
        }
    }

    /// A price no live mark has confirmed: a settlement price, or a frozen or stored mark
    /// valued across `gap_bps`.
    fn unconfirmed(price: u64, gap_bps: u16) -> Self {
        WithdrawalPrice {
            price,
            gap_bps,
            profit_counts: false,
        }
    }

    /// The price a position of `base` lots is valued at: this price moved its gap against
    /// the position, down and rounded down for a long, up and rounded up for a short.
    fn valued_at(self, base: i64) -> EngineResult<u64> {
        let price = u128::from(self.price);
        let gap = bps_ceil(price, self.gap_bps)?;
        let moved = if base > 0 {
            price.saturating_sub(gap)
        } else {
            price.checked_add(gap).ok_or(EngineError::MathOverflow)?
        };
        u64_from(moved)
    }

    /// What a position worth `value` at this price adds to equity.
    fn counted(self, value: i128) -> i128 {
        if self.profit_counts {
            value
        } else {
            value.min(0)
        }
    }
}

/// The caller's per-market data, with the market being traded replaced by the values
/// the engine reads itself from that market's own accounts.
pub(crate) struct Risk<'a> {
    markets: &'a [MarketRisk],
    active: Option<(usize, MarketRisk)>,
}

impl<'a> Risk<'a> {
    pub(crate) fn new(markets: &'a [MarketRisk]) -> Self {
        Risk {
            markets,
            active: None,
        }
    }

    pub(crate) fn with_active(markets: &'a [MarketRisk], market: usize, risk: MarketRisk) -> Self {
        Risk {
            markets,
            active: Some((market, risk)),
        }
    }

    pub(crate) fn priced(&self, market: usize) -> EngineResult<MarketRisk> {
        let risk = self.leg(market)?;
        if risk.oracle_health == ORACLE_DISLOCATED {
            Err(EngineError::OracleDislocated)
        } else if risk.mark > 0 {
            Ok(risk)
        } else {
            Err(EngineError::PriceUnavailable)
        }
    }

    /// The perp market `market` whatever its price: a dislocated feed or a zero mark is
    /// read too, for a caller that values such a leg without acting on it.
    /// `MarketDataMissing` for a market that is not a perp or not in the table.
    pub(crate) fn leg(&self, market: usize) -> EngineResult<MarketRisk> {
        let found = match self.active {
            Some((active, risk)) if active == market => Some(risk),
            _ => self.markets.get(market).copied(),
        };
        found
            .filter(|risk| risk.is_perp)
            .ok_or(EngineError::MarketDataMissing)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarginKind {
    Initial,
    Maintenance,
}

/// What an order could do to one market's worst-case size, judged before it touches
/// the book so the verdict cannot depend on what the book holds (RULES 3).
#[derive(Clone, Copy)]
pub(crate) struct PendingOrder {
    pub(crate) market: usize,
    /// RULES 6: an order that may rest is counted as resting in full.
    pub(crate) resting: Option<(Side, u64)>,
    /// A reduce-only order is counted as filled in full: the signed change of `base`.
    pub(crate) base_change: i128,
    pub(crate) fee: u128,
}

/// A fill as a signed change of `base`: positive for the buyer.
pub(crate) fn signed_lots(side: Side, size: u64) -> EngineResult<i128> {
    match side {
        Side::Bid => Ok(i128::from(size)),
        Side::Ask => sub(0, i128::from(size)),
    }
}

fn pending_funding(slot: &PerpSlot, funding_index: i64) -> EngineResult<i128> {
    let moved = sub(
        i128::from(funding_index),
        i128::from(slot.funding_checkpoint),
    )?;
    mul(i128::from(slot.base), moved)
}

/// RULES 7: a touched position first pays `base * (F - checkpoint)` out of `quote`.
/// Longs pay when `F` rose.
pub(crate) fn settle_slot(slot: &mut PerpSlot, funding_index: i64) -> EngineResult<()> {
    let payment = pending_funding(slot, funding_index)?;
    slot.quote = i64_from(sub(i128::from(slot.quote), payment)?)?;
    slot.funding_checkpoint = funding_index;
    Ok(())
}

pub(crate) fn settle_positions(seat: &mut Wide, risk: &Risk<'_>) -> EngineResult<()> {
    for (market, slot) in seat.positions_mut() {
        if slot.base != 0 {
            settle_slot(slot, risk.priced(market)?.funding_index)?;
        }
    }
    Ok(())
}

/// `settle_positions` over the account the seat is focused on alone (`Wide::focus`): one
/// bucket's slot, or every slot in cross margin. A market outside it is never read, and a
/// market in it is read for its funding index alone (`Risk::leg`), so a leg that cannot be
/// priced never stops a call.
pub(crate) fn settle_in_focus(seat: &mut Wide, risk: &Risk<'_>) -> EngineResult<()> {
    let mut held = [None; MAX_POSITIONS];
    let live = seat.in_focus().filter(|(_, slot)| slot.base != 0);
    for (at, (market, _)) in held.iter_mut().zip(live) {
        *at = Some(market);
    }
    for market in held.into_iter().flatten() {
        let funding_index = risk.leg(market)?.funding_index;
        settle_slot(seat.slot_mut(market)?, funding_index)?;
    }
    Ok(())
}

/// RULES 6: buyer `base += s`, `quote -= p*s`; seller the reverse. When `base` returns
/// to zero, `quote` is added to collateral and reset, within the collateral cap of RULES
/// 12 (`BalanceCapExceeded` past it). No division.
pub(crate) fn apply_trade(
    seat: &mut Wide,
    market: usize,
    signed_lots: i128,
    price: u64,
) -> EngineResult<()> {
    let slot = seat.slot_mut(market)?;
    let before = slot.base;
    let base = i64_from(add(i128::from(slot.base), signed_lots)?)?;
    let quote = sub(i128::from(slot.quote), mul(i128::from(price), signed_lots)?)?;
    slot.base = base;
    if base == 0 {
        slot.quote = 0;
        credit_signed(seat.cash_mut(market)?, quote)?;
    } else {
        slot.quote = i64_from(quote)?;
    }
    let position_ended = before != 0 && (base == 0 || (before > 0) != (base > 0));
    if position_ended {
        seat.position_ended(market)?;
    }
    seat.traded = true;
    Ok(())
}

/// RULES 6: worst-case size = max(max(0, base + open bids), max(0, -base + open asks)).
pub(crate) fn worst_case_lots(
    slot: &PerpSlot,
    pending: Option<&PendingOrder>,
) -> EngineResult<i128> {
    let (extra_bids, extra_asks) = match pending.and_then(|order| order.resting) {
        Some((Side::Bid, size)) => (size, 0),
        Some((Side::Ask, size)) => (0, size),
        None => (0, 0),
    };
    let base_change = pending.map_or(0, |order| order.base_change);
    let base = add(i128::from(slot.base), base_change)?;
    let bids = add(i128::from(slot.open_bid_lots), i128::from(extra_bids))?;
    let asks = add(i128::from(slot.open_ask_lots), i128::from(extra_asks))?;
    let long = add(base, bids)?.max(0);
    let short = sub(asks, base)?.max(0);
    Ok(long.max(short))
}

/// RULES 6: equity = collateral + sum of (`base * mark + quote`), funding settled. Of
/// the account the seat is focused on (`Wide::focus`): collateral and the slots in cross
/// margin, or one isolated slot and its bucket's cash.
pub(crate) fn equity_of(seat: &Wide, risk: &Risk<'_>) -> EngineResult<i128> {
    equity_by(seat, |market, slot| {
        let priced = risk.priced(market)?;
        slot_value(slot, priced.mark, priced.funding_index)
    })
}

/// RULES 8: equity as a liquidation counts it, of the account the seat is focused on: each
/// leg read whatever its price (`Risk::leg`) and valued at its `MarketRisk::counted_price`,
/// so a leg whose mark may not act adds its loss there and never its profit. A slot with
/// no position counts in full, as `equity_of` counts it.
pub(crate) fn counted_equity(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    settling: bool,
) -> EngineResult<i128> {
    equity_by(seat, |market, slot| {
        let leg = risk.leg(market)?;
        let at = match slot.base {
            0 => WithdrawalPrice::live(leg.mark),
            _ => leg.counted_price(now, settling),
        };
        withdrawal_value(slot, &leg, at)
    })
}

/// Collateral, or the bucket's cash, plus `value` of each slot of the account in focus that
/// holds a position or a quote.
fn equity_by(
    seat: &Wide,
    mut value: impl FnMut(usize, &PerpSlot) -> EngineResult<i128>,
) -> EngineResult<i128> {
    let mut total = i128::from(seat.money()?);
    for (market, slot) in seat.in_focus() {
        if slot.base == 0 && slot.quote == 0 {
            continue;
        }
        total = add(total, value(market, slot)?)?;
    }
    Ok(total)
}

/// RULES 6: one position's value at `mark`, `base * mark + quote`, its unpaid funding
/// paid.
fn slot_value(slot: &PerpSlot, mark: u64, funding_index: i64) -> EngineResult<i128> {
    let value = mul(i128::from(slot.base), i128::from(mark))?;
    let unpaid = pending_funding(slot, funding_index)?;
    sub(add(value, i128::from(slot.quote))?, unpaid)
}

/// RULES 6: the margin requirement multiplied by 10,000, so no division is needed.
/// Initial uses worst-case size, maintenance uses `|base|`.
pub(crate) fn margin_times_bps(
    seat: &Wide,
    risk: &Risk<'_>,
    kind: MarginKind,
    pending: Option<&PendingOrder>,
) -> EngineResult<i128> {
    margin_times_bps_by(seat, |market| risk.priced(market), kind, pending)
}

/// RULES 8: maintenance margin as a liquidation counts it, multiplied by 10,000: each leg
/// read whatever its price (`Risk::leg`) and taken at its stored mark, so no leg ever
/// lowers the requirement.
pub(crate) fn counted_maintenance(seat: &Wide, risk: &Risk<'_>) -> EngineResult<i128> {
    margin_times_bps_by(
        seat,
        |market| risk.leg(market),
        MarginKind::Maintenance,
        None,
    )
}

/// `margin_times_bps` with each market read by `read`.
fn margin_times_bps_by(
    seat: &Wide,
    read: impl Fn(usize) -> EngineResult<MarketRisk>,
    kind: MarginKind,
    pending: Option<&PendingOrder>,
) -> EngineResult<i128> {
    let mut total: i128 = 0;
    for (market, slot) in seat.in_focus() {
        let on_this_market = pending.filter(|order| order.market == market);
        total = add(
            total,
            slot_requirement(slot, market, &read, kind, on_this_market)?,
        )?;
    }
    let unheld = match pending {
        Some(order) if !seat.holds_slot(order.market)? => Some(order),
        _ => None,
    };
    if let Some(order) = unheld {
        total = add(
            total,
            slot_requirement(&EMPTY_SLOT, order.market, &read, kind, Some(order))?,
        )?;
    }
    Ok(total)
}

/// RULES 6: one slot's share of the margin requirement, multiplied by 10,000.
fn slot_requirement(
    slot: &PerpSlot,
    market: usize,
    read: &impl Fn(usize) -> EngineResult<MarketRisk>,
    kind: MarginKind,
    pending: Option<&PendingOrder>,
) -> EngineResult<i128> {
    let size = match kind {
        MarginKind::Initial => worst_case_lots(slot, pending)?,
        MarginKind::Maintenance => signed(u128::from(slot.base.unsigned_abs()))?,
    };
    if size == 0 {
        return Ok(0);
    }
    let priced = read(market)?;
    let bps = match kind {
        MarginKind::Initial => priced.im_bps,
        MarginKind::Maintenance => priced.mm_bps,
    };
    requirement_at(size, priced.mark, bps)
}

/// RULES 6: the requirement of `size` lots at `mark` and `bps`, multiplied by 10,000.
fn requirement_at(size: i128, mark: u64, bps: u16) -> EngineResult<i128> {
    mul(mul(size, i128::from(mark))?, i128::from(bps))
}

/// RULES 6: accepted only if equity, less the reserved fee, is at least initial margin.
pub(crate) fn meets_initial_margin(
    seat: &Wide,
    risk: &Risk<'_>,
    pending: Option<&PendingOrder>,
) -> EngineResult<bool> {
    let reserved_fee = match pending {
        Some(order) => signed(order.fee)?,
        None => 0,
    };
    let equity = sub(equity_of(seat, risk)?, reserved_fee)?;
    let required = margin_times_bps(seat, risk, MarginKind::Initial, pending)?;
    Ok(mul(equity, BPS_DENOMINATOR_SIGNED)? >= required)
}

/// RULES 6 for a withdrawal: `meets_initial_margin`, or with `valuation`, the hold that
/// names each group's planned gap, each position of the account at its
/// `MarketRisk::withdrawal_price`: at a fresh mark as `meets_initial_margin` counts it; at
/// the settlement price a wound-down market's row holds, or at a frozen mark moved
/// against it across its group's planned gap, with its loss there in full and its profit
/// as zero; and its initial margin at the fresh mark, the settlement price or the frozen
/// mark (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5). A slot with
/// orders and no position counts at its mark, as it always does.
pub(crate) fn meets_initial_margin_to_withdraw(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    valuation: Option<&Hold<'_>>,
) -> EngineResult<bool> {
    let Some(hold) = valuation else {
        return meets_initial_margin(seat, risk, None);
    };
    let mut equity = i128::from(seat.money()?);
    let mut required: i128 = 0;
    for (market, slot) in seat.in_focus() {
        let size = worst_case_lots(slot, None)?;
        let holds = slot.base != 0 || slot.quote != 0;
        if !holds && size == 0 {
            continue;
        }
        let priced = risk.priced(market)?;
        let at = slot_withdrawal_price(slot, &priced, now, hold, market)?;
        if holds {
            equity = add(equity, withdrawal_value(slot, &priced, at)?)?;
        }
        required = add(required, requirement_at(size, at.price, priced.im_bps)?)?;
    }
    Ok(mul(equity, BPS_DENOMINATOR_SIGNED)? >= required)
}

/// The account's equity as `meets_initial_margin_to_withdraw` counts it under `hold`;
/// `StalePrice` when a position has no withdrawal price.
pub(crate) fn withdrawal_equity(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    hold: &Hold<'_>,
) -> EngineResult<i128> {
    equity_by(seat, |market, slot| {
        let priced = risk.priced(market)?;
        let at = slot_withdrawal_price(slot, &priced, now, hold, market)?;
        withdrawal_value(slot, &priced, at)
    })
}

/// What a withdrawal under `hold` values `slot` on `market` at: its mark for a slot with
/// no position, else `withdrawal_price_of`, `StalePrice` when there is none.
fn slot_withdrawal_price(
    slot: &PerpSlot,
    priced: &MarketRisk,
    now: i64,
    hold: &Hold<'_>,
    market: usize,
) -> EngineResult<WithdrawalPrice> {
    match slot.base {
        0 => Ok(WithdrawalPrice::live(priced.mark)),
        _ => withdrawal_price_of(priced, now, hold, market).ok_or(EngineError::StalePrice),
    }
}

/// What `slot` adds to equity at withdrawal price `at`.
fn withdrawal_value(
    slot: &PerpSlot,
    priced: &MarketRisk,
    at: WithdrawalPrice,
) -> EngineResult<i128> {
    let value = slot_value(slot, at.valued_at(slot.base)?, priced.funding_index)?;
    Ok(at.counted(value))
}

/// What a withdrawal under `hold` values a position on `market`, priced as `priced`, at.
fn withdrawal_price_of(
    priced: &MarketRisk,
    now: i64,
    hold: &Hold<'_>,
    market: usize,
) -> Option<WithdrawalPrice> {
    priced.withdrawal_price(now, hold.planned_gap(market))
}

/// RULES 8: liquidatable when equity is below maintenance margin.
pub(crate) fn below_maintenance(seat: &Wide, risk: &Risk<'_>) -> EngineResult<bool> {
    let equity = equity_of(seat, risk)?;
    let required = margin_times_bps(seat, risk, MarginKind::Maintenance, None)?;
    Ok(mul(equity, BPS_DENOMINATOR_SIGNED)? < required)
}

/// RULES 8 as a liquidation judges a target: `counted_equity` below `counted_maintenance`.
/// A leg whose mark may not act only ever lowers the one and raises the other, so it never
/// makes a seat harder to liquidate.
pub(crate) fn counted_below_maintenance(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    settling: bool,
) -> EngineResult<bool> {
    let equity = counted_equity(seat, risk, now, settling)?;
    let required = counted_maintenance(seat, risk)?;
    Ok(mul(equity, BPS_DENOMINATOR_SIGNED)? < required)
}

fn positions_fresh_by(
    seat: &Wide,
    risk: &Risk<'_>,
    fresh: impl Fn(usize, &MarketRisk) -> bool,
) -> EngineResult<bool> {
    for (market, slot) in seat.in_focus() {
        if slot.base != 0 && !fresh(market, &risk.priced(market)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn positions_are_fresh(seat: &Wide, risk: &Risk<'_>, now: i64) -> EngineResult<bool> {
    positions_fresh_by(seat, risk, |_, market| market.is_fresh(now))
}

/// RULES 9 for a withdrawal: `require_fresh_positions`, or with `valuation`, the hold that
/// names each group's planned gap, every market where the account holds a position needs a
/// `MarketRisk::withdrawal_price` (`StalePrice`).
pub(crate) fn require_withdrawal_prices(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    valuation: Option<&Hold<'_>>,
) -> EngineResult<()> {
    let Some(hold) = valuation else {
        return require_fresh_positions(seat, risk, now);
    };
    let valued = positions_fresh_by(seat, risk, |market, priced| {
        withdrawal_price_of(priced, now, hold, market).is_some()
    })?;
    if valued {
        Ok(())
    } else {
        Err(EngineError::StalePrice)
    }
}

/// RULES 8 for a seat that takes a position over: every market where it holds a position
/// needs a mark that may act, never a frozen one.
pub(crate) fn positions_may_act(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    settling: bool,
) -> EngineResult<bool> {
    positions_fresh_by(seat, risk, |_, market| {
        market.liquidation_mark(now, settling).is_some()
    })
}

/// RULES 8: the liquidator is checked against its initial margin after the takeover,
/// which prices every market where it rests orders too, so those markets must be
/// usable as well as the ones where it holds a position.
pub(crate) fn liquidator_markets_are_usable(
    seat: &Wide,
    risk: &Risk<'_>,
    now: i64,
    settling: bool,
) -> EngineResult<bool> {
    for (market, slot) in seat.in_focus() {
        let holds = slot.base != 0 || slot.open_bid_lots != 0 || slot.open_ask_lots != 0;
        if holds
            && risk
                .priced(market)?
                .liquidation_mark(now, settling)
                .is_none()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// RULES 9: a seat with a position or an order on a dislocated market cannot be
/// valued, so nothing that depends on its equity is decided until the incident ends.
pub(crate) fn require_valued(seat: &Wide, risk: &Risk<'_>) -> EngineResult<()> {
    for (market, slot) in seat.in_focus() {
        let holds =
            slot.base != 0 || slot.quote != 0 || slot.open_bid_lots != 0 || slot.open_ask_lots != 0;
        if holds {
            risk.priced(market)?;
        }
    }
    Ok(())
}

/// RULES 9: a stale feed on any market where the seat holds a position blocks every
/// decision that depends on the seat's equity.
pub(crate) fn require_fresh_positions(seat: &Wide, risk: &Risk<'_>, now: i64) -> EngineResult<()> {
    if positions_are_fresh(seat, risk, now)? {
        Ok(())
    } else {
        Err(EngineError::StalePrice)
    }
}

fn round_up_to_atoms(times_bps: i128) -> EngineResult<i128> {
    let whole = times_bps
        .checked_div(BPS_DENOMINATOR_SIGNED)
        .ok_or(EngineError::MathOverflow)?;
    let exact = mul(whole, BPS_DENOMINATOR_SIGNED)? == times_bps;
    if exact {
        Ok(whole)
    } else {
        add(whole, 1)
    }
}

impl Wide {
    /// RULES 6: equity in quote atoms over every position, inline and overflow, with
    /// unpaid funding counted as already paid. There is no form that takes a `Seat`
    /// alone: it would value a seat's inline positions and leave its pool positions out.
    pub fn equity(&self, markets: &[MarketRisk]) -> EngineResult<i128> {
        equity_of(self, &Risk::new(markets))
    }

    /// RULES 6: initial margin in quote atoms, rounded up. For whole-atom equity,
    /// `equity >= initial_margin` is exactly the unrounded comparison.
    pub fn initial_margin(&self, markets: &[MarketRisk]) -> EngineResult<i128> {
        round_up_to_atoms(margin_times_bps(
            self,
            &Risk::new(markets),
            MarginKind::Initial,
            None,
        )?)
    }

    /// RULES 6: maintenance margin in quote atoms, rounded up.
    pub fn maintenance_margin(&self, markets: &[MarketRisk]) -> EngineResult<i128> {
        round_up_to_atoms(margin_times_bps(
            self,
            &Risk::new(markets),
            MarginKind::Maintenance,
            None,
        )?)
    }

    /// RULES 8: a usable mark, healthy and no older than `max_price_age`, on `market`, the
    /// one to be liquidated, and equity below maintenance margin as `liquidate` counts
    /// them (`counted_below_maintenance`): every other leg whose mark may not act at its
    /// edge, never shielding the seat. A market held in isolated margin is judged on its
    /// bucket alone, every other on the cross account.
    pub fn is_liquidatable(
        &self,
        markets: &[MarketRisk],
        market: usize,
        now: i64,
    ) -> EngineResult<bool> {
        let risk = Risk::new(markets);
        let priced = risk.priced(market)?;
        let mut account = *self;
        account.focus(market)?;
        Ok(priced.usable_mark(now).is_some()
            && counted_below_maintenance(&account, &risk, now, false)?)
    }
}

/// RULES 6, "Fill checks", for a fill that does not grow the position: the account
/// must not come out riskier. Maintenance margin must not rise and equity divided by
/// maintenance margin must not fall. The ratios are compared by cross-multiplication;
/// both margins are non-negative, so the direction of the comparison is kept. An
/// account left with no position on any market, which is what a maintenance margin of
/// zero means, carries no risk at all: the fill passes if equity is not negative, so a
/// trader held below initial margin by resting orders can still close completely.
pub(crate) fn not_riskier(
    equity_before: i128,
    maintenance_before: i128,
    equity_after: i128,
    maintenance_after: i128,
) -> EngineResult<bool> {
    if maintenance_after == 0 {
        return Ok(equity_after >= 0);
    }
    if maintenance_after > maintenance_before {
        return Ok(false);
    }
    Ok(mul(equity_after, maintenance_before)? >= mul(equity_before, maintenance_after)?)
}

/// RULES 6, "Fill checks": whether a fill grows a position. A position that ends flat,
/// or ends smaller on the same side, does not. Everything else does, a change of side
/// included, because the account then carries a new exposure.
pub(crate) fn fill_grows_position(base_before: i64, base_after: i64) -> bool {
    let same_side = (base_before > 0) == (base_after > 0);
    let smaller = base_after.unsigned_abs() < base_before.unsigned_abs();
    !(base_after == 0 || (same_side && smaller))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    /// A wound-down perp whose settlement price is stamped `NOW`, well inside its price
    /// age, with `oracle_health` as the start leaves it: settling while lots are held,
    /// healthy on an empty market.
    fn wound_down(oracle_health: u8) -> MarketRisk {
        MarketRisk {
            is_perp: true,
            mark: 1_030,
            publish_time: NOW,
            max_price_age: 86_400,
            oracle_health,
            wound_down: true,
            ..MarketRisk::NONE
        }
    }

    #[test]
    fn a_wound_down_mark_is_never_fresh_or_acting_inside_its_price_age() {
        let holding = wound_down(ORACLE_SETTLING);
        assert!(!holding.is_fresh(NOW));
        assert_eq!(holding.liquidation_mark(NOW, true), None);

        let empty = wound_down(ORACLE_HEALTHY);
        assert!(!empty.is_fresh(NOW));
        assert_eq!(empty.usable_mark(NOW), None);
        assert_eq!(empty.liquidation_mark(NOW, false), None);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;
    use crate::state::Seat;
    use bytemuck::Zeroable;

    fn any_slot() -> PerpSlot {
        PerpSlot {
            base: kani::any(),
            quote: kani::any(),
            funding_checkpoint: kani::any(),
            open_bid_lots: kani::any(),
            open_ask_lots: kani::any(),
        }
    }

    /// Settling any position at any funding index moves the checkpoint to the index and
    /// changes nothing but `quote`, the way RULES 7 says: as the index rises a long pays
    /// and a short receives, as it falls the reverse, and a flat slot or an unmoved index
    /// pays nothing. Settling again at the same index changes nothing, so no move of the
    /// index is charged twice. A quote past `i64` is refused as `MathOverflow` and changes
    /// nothing.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn settling_funding_moves_quote_the_way_the_index_moved_and_only_once() {
        let before = any_slot();
        let index: i64 = kani::any();
        let mut slot = before;
        match settle_slot(&mut slot, index) {
            Ok(()) => {
                assert!(slot.funding_checkpoint == index);
                let untouched = PerpSlot {
                    quote: before.quote,
                    funding_checkpoint: before.funding_checkpoint,
                    ..slot
                };
                assert!(untouched == before);
                let rose = index > before.funding_checkpoint;
                let fell = index < before.funding_checkpoint;
                let (long, short) = (before.base > 0, before.base < 0);
                if (rose && long) || (fell && short) {
                    assert!(slot.quote < before.quote);
                }
                if (rose && short) || (fell && long) {
                    assert!(slot.quote > before.quote);
                }
                if before.base == 0 || index == before.funding_checkpoint {
                    assert!(slot.quote == before.quote);
                }
                let settled = slot;
                assert!(settle_slot(&mut slot, index) == Ok(()));
                assert!(slot == settled);
                kani::cover!(rose && long, "a long pays as the index rises");
                kani::cover!(rose && short, "a short receives as the index rises");
                kani::cover!(fell && long, "a long receives as the index falls");
            }
            Err(error) => {
                assert!(error == EngineError::MathOverflow);
                assert!(slot == before);
                kani::cover!(true, "a quote past i64 is refused");
            }
        }
    }

    /// The amount settled is `base * (index - checkpoint)`, exactly, with no rounding:
    /// for a position of `size` lots, long or short as `short` says, at any checkpoint,
    /// index and quote. `size` stays below 2^32 lots, more than any position the open
    /// interest cap allows (at most 2^24 lots); over all of `i64` the checker relates two
    /// signed products of 128 bits and does not finish in minutes.
    fn settles_exactly(short: bool) {
        let size = i64::from(kani::any::<u32>());
        let before = PerpSlot {
            base: if short { -size } else { size },
            ..any_slot()
        };
        let index: i64 = kani::any();
        let moved = i128::from(index) - i128::from(before.funding_checkpoint);
        let owed = i128::from(before.base).checked_mul(moved);
        let mut slot = before;
        if settle_slot(&mut slot, index).is_ok() {
            let Some(owed) = owed else { unreachable!() };
            assert!(i128::from(slot.quote) == i128::from(before.quote) - owed);
            kani::cover!(owed != 0, "a position pays or receives");
        }
    }

    /// `settles_exactly` for a long.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn settling_a_long_takes_exactly_base_times_the_index_move() {
        settles_exactly(false);
    }

    /// `settles_exactly` for a short.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn settling_a_short_takes_exactly_base_times_the_index_move() {
        settles_exactly(true);
    }

    /// One fill on a seat's position, of any size either way at any price, in cross or in
    /// isolated margin: `base` moves by the lots, and the position's `quote` and the money
    /// it lands in (collateral, or the bucket's cash) together move by `price * lots`,
    /// with no rounding; once `base` is back to zero all of it is in the money and `quote`
    /// is zero. Nothing else moves but the slot's generation, which rises by one when the
    /// position ends or flips. A refusal is `MathOverflow` or `BalanceCapExceeded`.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_fill_moves_the_position_and_its_money_by_price_times_lots() {
        let mut seat = Seat::zeroed();
        seat.slot_markets[0] = 1;
        seat.perp[0] = any_slot();
        seat.collateral = kani::any();
        let mut wide = Wide::inline(seat);
        let isolated: bool = kani::any();
        if isolated {
            wide.seat.isolated = 1;
            wide.overflow.modes = 1;
            wide.overflow.cash[0] = kani::any();
        }
        let money = |wide: &Wide| {
            if isolated {
                wide.overflow.cash[0]
            } else {
                wide.seat.collateral
            }
        };
        let before = wide;
        let lots: i128 = kani::any();
        let price: u64 = kani::any();
        let cost = i128::from(price).checked_mul(lots);
        match apply_trade(&mut wide, 0, lots, price) {
            Ok(()) => {
                let Some(cost) = cost else { unreachable!() };
                let (was, now) = (before.seat.perp[0], wide.seat.perp[0]);
                assert!(i128::from(now.base) == i128::from(was.base) + lots);
                let held = i128::from(now.quote) + i128::from(money(&wide));
                assert!(held == i128::from(was.quote) - cost + i128::from(money(&before)));
                assert!(now.base != 0 || now.quote == 0);
                assert!(now.base == 0 || money(&wide) == money(&before));
                let rest = PerpSlot {
                    base: was.base,
                    quote: was.quote,
                    ..now
                };
                assert!(rest == was);
                let mut others = wide;
                others.seat.perp[0] = was;
                others.seat.generation_ext = before.seat.generation_ext;
                others.seat.generation_low = before.seat.generation_low;
                if isolated {
                    others.overflow.cash[0] = before.overflow.cash[0];
                } else {
                    others.seat.collateral = before.seat.collateral;
                }
                others.traded = before.traded;
                assert!(others == before);
                let ended = was.base != 0 && (now.base == 0 || (was.base > 0) != (now.base > 0));
                assert!(wide.seat.generation(0) == u32::from(ended));
                assert!(wide.traded);
                kani::cover!(
                    isolated && now.base == 0 && was.base != 0,
                    "a bucket closes"
                );
                kani::cover!(
                    !isolated && now.base == 0 && was.base != 0,
                    "a cross position closes"
                );
                kani::cover!(ended && now.base != 0, "a position flips");
                kani::cover!(!ended && now.base != 0, "a position grows or shrinks");
            }
            Err(error) => {
                assert!(
                    error == EngineError::MathOverflow || error == EngineError::BalanceCapExceeded
                );
                kani::cover!(
                    error == EngineError::BalanceCapExceeded,
                    "a close past the cap"
                );
            }
        }
    }
}
