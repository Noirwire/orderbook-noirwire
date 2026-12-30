use crate::book::{release_seat_orders, remove_seat_orders, SeatRelease};
use crate::error::{EngineError, EngineResult};
use crate::isolated::settle_bucket_shortfall;
use crate::journal::{Journal, Tx, LIQUIDATION_JOURNAL_ENTRIES};
use crate::loss::{debt_marks_on, DebtMarks, LossRules, LossTally};
use crate::margin::{
    apply_trade, below_maintenance, counted_below_maintenance, counted_equity, counted_maintenance,
    equity_of, liquidator_markets_are_usable, margin_times_bps, meets_initial_margin,
    positions_may_act, settle_in_focus, settle_positions, settle_slot, signed_lots, MarginKind,
    MarketRisk, Risk,
};
use crate::math::{
    add, bps_ceil, count, credit_signed, index, mul, notional, signed, sub, u64_from,
    BPS_DENOMINATOR_SIGNED,
};
use crate::overflow::{wide_of, OverflowStore, Wide};
use crate::risk_page::market_bit;
use crate::seats::{owned_seat, refuse_reserved_seat, seats_in_range, Env};
use crate::state::{
    LedgerMut, MarketKind, MarketMut, MarketParams, Seat, Side, Trader, FEE_SEAT, INSURANCE_SEAT,
    RESERVED_SEATS, STATUS_PAUSED, STATUS_REDUCE_ONLY,
};

/// How a liquidation attempt ended. The numeric codes are stable.
///
/// RULES 8: a liquidator names a seat blind. Whether that seat exists, holds a
/// position or is healthy must not be public, so those cases are `Ok` with a status
/// and change nothing. The caller stores the status where only the liquidator reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LiquidationStatus {
    Liquidated = 1,
    TargetSeatNotOpen = 2,
    NoPosition = 3,
    NotLiquidatable = 4,
    /// The market being liquidated, or a market where the liquidator holds a position,
    /// is dislocated or settling, or its mark is older than its `max_price_age`
    /// (RULES 8 and 9).
    StalePrice = 5,
    /// RULES 8.3: the liquidation price is worse for the liquidator than the worst
    /// price it stated.
    WorstPriceExceeded = 6,
    /// RULES 8.4: the liquidator would not meet initial margin after the takeover.
    /// This can only happen when the target was liquidatable, so it is not an error.
    LiquidatorMarginInsufficient = 7,
    /// RULES 6: the liquidator would need a slot for this market and has none to take:
    /// all of its `SEAT_SLOTS` hold something and, with the pool, it holds `MAX_POSITIONS`
    /// markets or its home page has no free slot or is at its kind limit. The page's
    /// reserve causes it only when the takeover finds no free slot above the reserve and
    /// the liquidator already holds a slot taken from it: one seat holds at most one
    /// reserve slot at a time. Its own state, like the status before it.
    LiquidatorSlotsFull = 8,
}

/// What a liquidator asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidationRequest {
    pub target: u32,
    /// The most lots the liquidator wants to take over.
    pub size: u64,
    /// RULES 8.3: the worst price the liquidator accepts. It buys a long target's
    /// position, so a higher price is worse; it sells into a short target's, so a
    /// lower price is worse.
    pub worst_price: u64,
}

impl LiquidationStatus {
    pub const fn code(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidationOutcome {
    pub status: LiquidationStatus,
    /// Lots the liquidator took over.
    pub liquidated: u64,
    /// RULES 8.3: mark less the penalty for a long target, mark plus it for a short one.
    pub price: u64,
    pub orders_cancelled: u32,
    /// RULES 8.3a: the part of the penalty that went to the insurance seat, and with it
    /// what a capped penalty left of the target's equity (8.3).
    pub penalty_to_insurance: u64,
    /// RULES 8.5: what the insurance seat paid toward the target's negative equity.
    pub insurance_paid: u64,
    /// RULES 8.5: what the fee seat paid toward it, after the insurance seat.
    pub fee_seat_paid: u64,
    /// RULES 8.5: what insurance and the fee seat could not cover. When this is not
    /// zero the market is now reduce-only and the amount was added to its recorded
    /// shortfall.
    pub uncovered: u64,
}

impl LiquidationOutcome {
    fn nothing_done(status: LiquidationStatus) -> Self {
        LiquidationOutcome {
            status,
            liquidated: 0,
            price: 0,
            orders_cancelled: 0,
            penalty_to_insurance: 0,
            insurance_paid: 0,
            fee_seat_paid: 0,
            uncovered: 0,
        }
    }
}

struct LiquidationPlan {
    outcome: LiquidationOutcome,
    target: u32,
    bids: SeatRelease,
    asks: SeatRelease,
    bid_len: usize,
    ask_len: usize,
    bid_count: u32,
    ask_count: u32,
    uncovered_shortfall: u64,
    open_interest: u64,
    house: HouseTake,
    debt_marks: DebtMarks,
}

enum Planned {
    NothingDone(LiquidationStatus),
    Takeover(LiquidationPlan),
}

impl LiquidationPlan {
    fn apply(&self, market: &mut MarketMut<'_>) {
        remove_seat_orders(market.bids, self.bid_len, self.target, self.bids.from);
        remove_seat_orders(market.asks, self.ask_len, self.target, self.asks.from);
        market.book.bid_count = self.bid_count;
        market.book.ask_count = self.ask_count;
        market.book.open_interest = self.open_interest;
        if self.outcome.uncovered > 0 {
            market.params.uncovered_shortfall = self.uncovered_shortfall;
            market.params.status = STATUS_REDUCE_ONLY;
        }
    }
}

/// What a takeover charges its target (RULES 8.3).
struct Penalty {
    /// Per lot taken, paid to the liquidator through the liquidation price.
    per_lot: u64,
    /// What a capped `per_lot` leaves of the target's equity, paid to the insurance seat.
    left_over: u64,
}

/// RULES 8.3: `liq_penalty_bps` of the mark per lot, rounded up against the target
/// (RULES 1), but never more than the target can pay: its equity as the liquidation
/// counts it before the takeover (`counted_equity`), shared over its whole `position` on
/// the market and rounded down, and nothing when that equity is not positive. When that
/// cap binds, the atoms the rounding leaves of the equity, fewer than the lots of the
/// position, go to the insurance seat, so a later call on the rest of the position finds
/// exactly the same penalty per lot. So at the prices this liquidation uses, the insurance
/// seat pays no part of a liquidator's bonus, no penalty comes out of a profit no live
/// mark confirms, and no slicing of the position pays a liquidator more.
fn penalty(
    seat: &Wide,
    params: &MarketParams,
    risk: &Risk<'_>,
    mark: u64,
    position: u64,
    now: i64,
    settling: bool,
) -> EngineResult<Penalty> {
    let full = u64_from(bps_ceil(u128::from(mark), params.liq_penalty_bps)?)?;
    let payable = counted_equity(seat, risk, now, settling)?
        .max(0)
        .unsigned_abs();
    let position = u128::from(position);
    let shared = payable
        .checked_div(position)
        .ok_or(EngineError::MathOverflow)?;
    if shared >= u128::from(full) {
        return Ok(Penalty {
            per_lot: full,
            left_over: 0,
        });
    }
    let left_over = shared
        .checked_mul(position)
        .and_then(|paid| payable.checked_sub(paid))
        .ok_or(EngineError::InvariantBroken)?;
    Ok(Penalty {
        per_lot: u64_from(shared)?,
        left_over: u64_from(left_over)?,
    })
}

/// RULES 8.3: mark less the penalty for a long target, mark plus it for a short one.
fn liquidation_price(mark: u64, penalty: u64, target_is_long: bool) -> EngineResult<u64> {
    let price = if target_is_long {
        mark.checked_sub(penalty)
    } else {
        mark.checked_add(penalty)
    };
    price.ok_or(EngineError::MathOverflow)
}

/// What a flat target's negative equity was paid from, and what was left.
#[derive(Default)]
pub(crate) struct ShortfallPaid {
    pub(crate) insurance: u64,
    pub(crate) fee_seat: u64,
    pub(crate) uncovered: u64,
}

/// What `payer` gives toward `owed`, debited from its collateral: as much as is above
/// zero, never more than `owed`. Nothing when the seat is not open.
fn debit_payer(tx: &mut Tx<'_, '_, '_, '_>, payer: u32, owed: u64) -> EngineResult<u64> {
    let funds = match tx.seat(payer) {
        Ok(seat) => u64::try_from(seat.collateral).unwrap_or(0),
        Err(_) => 0,
    };
    let paid = owed.min(funds);
    if paid > 0 {
        credit_signed(
            &mut tx.seat_mut(payer)?.collateral,
            sub(0, i128::from(paid))?,
        )?;
    }
    Ok(paid)
}

/// RULES 8.5's order of payment toward a debt of `owed`: the insurance seat up to
/// `insurable`, then the fee seat, each from its collateral above zero; `credit` puts
/// each payment where the debt is. What neither pays is left uncovered.
pub(crate) fn pay_shortfall(
    tx: &mut Tx<'_, '_, '_, '_>,
    owed: u64,
    insurable: u64,
    mut credit: impl FnMut(&mut Tx<'_, '_, '_, '_>, i128) -> EngineResult<()>,
) -> EngineResult<ShortfallPaid> {
    let mut pay = |tx: &mut Tx<'_, '_, '_, '_>, payer: u32, wanted: u64| -> EngineResult<u64> {
        let paid = debit_payer(tx, payer, wanted)?;
        if paid > 0 {
            credit(tx, i128::from(paid))?;
        }
        Ok(paid)
    };
    let insurance = pay(tx, INSURANCE_SEAT, owed.min(insurable))?;
    let after_insurance = owed
        .checked_sub(insurance)
        .ok_or(EngineError::InvariantBroken)?;
    let fee_seat = pay(tx, FEE_SEAT, after_insurance)?;
    let uncovered = after_insurance
        .checked_sub(fee_seat)
        .ok_or(EngineError::InvariantBroken)?;
    Ok(ShortfallPaid {
        insurance,
        fee_seat,
        uncovered,
    })
}

/// RULES 8.5: a target left with no position and negative equity is made whole from
/// the insurance seat's collateral, then from the fee seat's, as far as they reach. A
/// target liquidated on a market it holds in isolated margin is judged on that bucket
/// alone (`isolated::settle_bucket_shortfall`).
///
/// With a room (`docs/next-layout/08-loss-bounds.md`, 3.1) the insurance seat pays at
/// most the room, and of a cross account's debt at most the part this takeover's own
/// loss made: what the target's collateral fell by in the call from `collateral_before`.
/// The rest came from positions closed in earlier calls, whose markets the flat seat no
/// longer shows, so it is never charged to this market's group: the fee seat pays it, and
/// what it cannot is recorded. A bucket holds one market, so its whole debt is its own.
pub(crate) fn settle_shortfall(
    tx: &mut Tx<'_, '_, '_, '_>,
    target: u32,
    market: usize,
    room: Option<u64>,
    collateral_before: i64,
) -> EngineResult<ShortfallPaid> {
    if let Some(slot) = tx.wide(target)?.isolated_slot(market)? {
        return settle_bucket_shortfall(tx, target, slot, room);
    }
    let flat = tx.wide(target)?.is_flat();
    let collateral = tx.seat(target)?.collateral;
    if !flat || collateral >= 0 {
        return Ok(ShortfallPaid::default());
    }
    let shortfall = collateral.unsigned_abs();
    let own =
        u64::try_from(sub(i128::from(collateral_before), i128::from(collateral))?).unwrap_or(0);
    let insurable = room.map_or(shortfall, |room| room.min(own));
    pay_shortfall(tx, shortfall, insurable, |tx, amount| {
        credit_signed(&mut tx.seat_mut(target)?.collateral, amount)
    })
}

/// What the target's side of a takeover comes to, once it is known to be liquidatable.
struct Takeover {
    bids: SeatRelease,
    asks: SeatRelease,
    liquidated: u64,
    price: u64,
    liquidator_side: Side,
    /// What the insurance seat receives, the target's part already taken from it.
    paid: ToInsurance,
}

/// RULES 8.3: the fewest lots whose takeover brings the target back to maintenance
/// margin plus the buffer, both as the liquidation counts them (`counted_maintenance`,
/// `counted_equity`). Closing one lot of the market liquidated, whose mark may act,
/// costs the target the full penalty, rounded up to a whole atom, and frees the lot's
/// maintenance margin and buffer, so with margin linear in size the answer is
/// `ceil(shortage / (mark * (mm_bps + buffer_bps) - 10000 * penalty_per_lot))`, both
/// sides already multiplied by 10,000. A divisor that is not positive takes the whole
/// position. A target that keeps part of its position after this size can pay the full
/// penalty on its whole position, so the cap of `penalty` never changes the answer.
fn lots_that_restore_margin(
    seat: &Wide,
    params: &MarketParams,
    risk: &Risk<'_>,
    now: i64,
    settling: bool,
) -> EngineResult<u64> {
    let market_index = usize::from(params.market_id);
    let mark = i128::from(risk.priced(market_index)?.mark);
    let position = i128::from(seat.slot(market_index)?.base.unsigned_abs());
    let buffer = mul(mul(position, mark)?, i128::from(params.liq_buffer_bps))?;
    let wanted = add(counted_maintenance(seat, risk)?, buffer)?;
    let held = mul(
        counted_equity(seat, risk, now, settling)?,
        BPS_DENOMINATOR_SIGNED,
    )?;
    let shortage = sub(wanted, held)?.max(0);
    let freed_bps = add(i128::from(params.mm_bps), i128::from(params.liq_buffer_bps))?;
    let penalty_per_lot = signed(bps_ceil(mark.unsigned_abs(), params.liq_penalty_bps)?)?;
    let freed_per_lot = sub(
        mul(mark, freed_bps)?,
        mul(penalty_per_lot, BPS_DENOMINATOR_SIGNED)?,
    )?;
    if freed_per_lot <= 0 {
        return Ok(u64::MAX);
    }
    let whole = shortage
        .checked_div(freed_per_lot)
        .ok_or(EngineError::MathOverflow)?;
    let exact = mul(whole, freed_per_lot)? == shortage;
    let lots = if exact { whole } else { add(whole, 1)? };
    Ok(u64::try_from(lots).unwrap_or(u64::MAX))
}

/// RULES 8.3: the smallest of the requested size, the position and the size that
/// restores margin; the whole position if less than the minimum size would remain.
fn liquidation_size(
    seat: &Wide,
    params: &MarketParams,
    risk: &Risk<'_>,
    requested: u64,
    now: i64,
    settling: bool,
) -> EngineResult<u64> {
    let position = seat
        .slot(usize::from(params.market_id))?
        .base
        .unsigned_abs();
    let restores = lots_that_restore_margin(seat, params, risk, now, settling)?;
    let size = requested.min(position).min(restores);
    let left = position
        .checked_sub(size)
        .ok_or(EngineError::InvariantBroken)?;
    if left > 0 && left < params.min_size {
        Ok(position)
    } else {
        Ok(size)
    }
}

/// RULES 8.1 and 8.2, the one decision of whether a seat is to be liquidated on a market:
/// the account that carries the market, its bucket or the cross account, is brought into
/// focus and its funding settled; it must hold a position on the market, and its equity
/// as a liquidation counts it must be below maintenance (`counted_below_maintenance`), so
/// a leg whose mark may not act counts at its edge and never shields the seat. Returns
/// the position, or the status a single call ends with. A single liquidation and the
/// account-wide sweep both decide here, so they cannot differ.
///
/// Under a group cap, `rules.insurance_room` set, the leg `held_back` names waits as not
/// liquidatable while another leg of its account may be taken now
/// (`docs/next-layout/08-loss-bounds.md`, 3.1).
fn liquidatable_in_focus(
    seat: &mut Wide,
    risk: &Risk<'_>,
    market_index: usize,
    now: i64,
    rules: &LossRules,
) -> EngineResult<Result<i64, LiquidationStatus>> {
    let position = match under_maintenance_in_focus(seat, risk, market_index, now, rules.settling)?
    {
        Ok(position) => position,
        Err(status) => return Ok(Err(status)),
    };
    if rules.insurance_room.is_some()
        && held_back(seat, risk, market_index, now, rules)? == Some(market_index)
    {
        return Ok(Err(LiquidationStatus::NotLiquidatable));
    }
    Ok(Ok(position))
}

/// `liquidatable_in_focus` before any leg is held back: the account in focus and its
/// funding settled, a position on the market, counted equity under maintenance.
fn under_maintenance_in_focus(
    seat: &mut Wide,
    risk: &Risk<'_>,
    market_index: usize,
    now: i64,
    settling: bool,
) -> EngineResult<Result<i64, LiquidationStatus>> {
    seat.focus(market_index)?;
    settle_in_focus(seat, risk)?;
    let position = seat.slot(market_index)?.base;
    if position == 0 {
        return Ok(Err(LiquidationStatus::NoPosition));
    }
    if !counted_below_maintenance(seat, risk, now, settling)? {
        return Ok(Err(LiquidationStatus::NotLiquidatable));
    }
    Ok(Ok(position))
}

/// The leg of a cross account in focus, below zero counted equity, that is taken last: its
/// leg of the lowest value at its stored mark, the highest market id on a tie, while any
/// other of its legs may be taken now, on a market whose mark may act and that is not in
/// `rules.paused`. So a takeover that leaves the account flat with a debt is the one of
/// its largest loss, and the insurance seat pays that loss from its own group's room
/// (`settle_shortfall`). None for a bucket, an account with one leg or not below zero, or
/// when no other leg may be taken now.
fn held_back(
    seat: &Wide,
    risk: &Risk<'_>,
    market_index: usize,
    now: i64,
    rules: &LossRules,
) -> EngineResult<Option<usize>> {
    if seat.holds_isolated(market_index) || counted_equity(seat, risk, now, rules.settling)? >= 0 {
        return Ok(None);
    }
    let mut legs = 0usize;
    let mut lowest: Option<(i128, usize)> = None;
    for (market, slot) in seat.in_focus() {
        if slot.base == 0 {
            continue;
        }
        legs = legs.saturating_add(1);
        let mark = i128::from(risk.leg(market)?.mark);
        let value = add(mul(i128::from(slot.base), mark)?, i128::from(slot.quote))?;
        if lowest.is_none_or(|(least, _)| value <= least) {
            lowest = Some((value, market));
        }
    }
    let Some((_, held)) = lowest.filter(|_| legs > 1) else {
        return Ok(None);
    };
    let other_may_act = seat.in_focus().any(|(market, slot)| {
        let open = u8::try_from(market)
            .ok()
            .and_then(market_bit)
            .is_some_and(|bit| rules.paused & bit == 0);
        market != held
            && slot.base != 0
            && open
            && risk
                .priced(market)
                .is_ok_and(|priced| priced.liquidation_mark(now, rules.settling).is_some())
    });
    Ok(other_may_act.then_some(held))
}

/// The markets a takeover of `seat` is due on, as a mask of market ids, valued from
/// `risk` once: the cross account once for every market it carries, and each bucket on
/// its own. A market counts when the seat holds a position there in an account
/// `liquidatable_in_focus` finds under maintenance and the market's mark may act, and the
/// market is not the leg that account holds back. An account that cannot be valued counts
/// nowhere, as a single call passes it over.
fn takeover_candidates(seat: &Wide, risk: &Risk<'_>, now: i64, rules: &LossRules) -> u64 {
    let due = |market: usize| -> (bool, Option<usize>) {
        let mut account = *seat;
        let under = matches!(
            under_maintenance_in_focus(&mut account, risk, market, now, rules.settling),
            Ok(Ok(_))
        );
        let held = if under && rules.insurance_room.is_some() {
            held_back(&account, risk, market, now, rules).unwrap_or(None)
        } else {
            None
        };
        (under, held)
    };
    let mut cross = None;
    let mut candidates = 0u64;
    for (market, slot) in seat.positions() {
        if slot.base == 0 {
            continue;
        }
        let acts = risk
            .priced(market)
            .is_ok_and(|priced| priced.liquidation_mark(now, rules.settling).is_some());
        if !acts {
            continue;
        }
        let (under, held) = if seat.holds_isolated(market) {
            due(market)
        } else {
            *cross.get_or_insert_with(|| due(market))
        };
        if under && held != Some(market) {
            candidates |= u8::try_from(market).ok().and_then(market_bit).unwrap_or(0);
        }
    }
    candidates
}

/// RULES 8.1 to 8.3 on the target's seat alone, on the account that carries the market:
/// its bucket when the market is held in isolated margin, else the cross account. Only
/// that account's markets are read, so a market of the other one that cannot be priced
/// never shields it. The target pays what a capped penalty left of its equity out of
/// that account's money (`to_insurance`, given `insurance`, the insurance seat's
/// collateral or none when it is not open). `Ok(Err(status))` is a target that is not
/// to be liquidated; the seat may have been touched and the caller rolls it back.
fn take_from_target(
    seat: &mut Wide,
    market: &MarketMut<'_>,
    risk: &Risk<'_>,
    request: &LiquidationRequest,
    now: i64,
    rules: &LossRules,
    insurance: Option<i64>,
) -> EngineResult<Result<Takeover, LiquidationStatus>> {
    let params = &*market.params;
    let market_index = usize::from(params.market_id);
    let target = request.target;
    let position = match liquidatable_in_focus(seat, risk, market_index, now, rules)? {
        Ok(position) => position,
        Err(status) => return Ok(Err(status)),
    };
    let target_is_long = position > 0;
    let mark = risk.priced(market_index)?.mark;
    let settling = rules.settling;
    let liquidated = liquidation_size(seat, params, risk, request.size, now, settling)?;
    let held = position.unsigned_abs();
    let charge = penalty(seat, params, risk, mark, held, now, settling)?;
    let price = liquidation_price(mark, charge.per_lot, target_is_long)?;
    let too_expensive = if target_is_long {
        price > request.worst_price
    } else {
        price < request.worst_price
    };
    if too_expensive {
        return Ok(Err(LiquidationStatus::WorstPriceExceeded));
    }
    let bids = market.live(Side::Bid)?;
    let asks = market.live(Side::Ask)?;
    let bids = release_seat_orders(seat, params, Side::Bid, bids, target, usize::MAX)?;
    let asks = release_seat_orders(seat, params, Side::Ask, asks, target, usize::MAX)?;
    let liquidator_side = if target_is_long { Side::Bid } else { Side::Ask };
    apply_trade(
        seat,
        market_index,
        signed_lots(liquidator_side.opposite(), liquidated)?,
        price,
    )?;
    let paid = to_insurance(insurance, params, mark, liquidated, price, charge.left_over)?;
    if paid.left_over > 0 {
        credit_signed(
            seat.cash_mut(market_index)?,
            sub(0, i128::from(paid.left_over))?,
        )?;
    }
    Ok(Ok(Takeover {
        bids,
        asks,
        liquidated,
        price,
        liquidator_side,
        paid,
    }))
}

/// What a takeover pays the insurance seat (RULES 8.3 and 8.3a).
#[derive(Clone, Copy, Default)]
struct ToInsurance {
    /// `liq_insurance_share_bps` of the penalty, rounded up, from the liquidator.
    share: u64,
    /// `Penalty::left_over`, from the target.
    left_over: u64,
}

/// RULES 8.3a: `liq_insurance_share_bps` of the penalty on `lots` taken at `price`,
/// rounded up so that no slicing of a position into small calls rounds it away, goes to
/// the insurance seat and the liquidator keeps the rest; with it goes `left_over`, what a
/// capped penalty left of the target's equity (8.3). Nothing when the insurance seat, of
/// collateral `insurance`, is not open or could not take the credit, so the reason never
/// fails a liquidation.
fn to_insurance(
    insurance: Option<i64>,
    params: &MarketParams,
    mark: u64,
    lots: u64,
    price: u64,
    left_over: u64,
) -> EngineResult<ToInsurance> {
    let penalty = u128::from(mark.abs_diff(price))
        .checked_mul(u128::from(lots))
        .ok_or(EngineError::MathOverflow)?;
    let share = u64_from(bps_ceil(penalty, params.liq_insurance_share_bps)?)?;
    let total = add(i128::from(share), i128::from(left_over))?;
    let fits =
        insurance.is_some_and(|mut collateral| credit_signed(&mut collateral, total).is_ok());
    Ok(if fits {
        ToInsurance { share, left_over }
    } else {
        ToInsurance::default()
    })
}

/// RULES 8.3a and 8.4 on the liquidator's seat: it receives the position, hands the
/// insurance seat its share of the penalty, the insurance seat also receives what the
/// target paid it (`Takeover::paid`), and the liquidator must then meet initial margin.
/// Returns what the insurance seat got, or the status that stops it:
/// `LiquidatorSlotsFull` when it has no slot for this market,
/// `LiquidatorMarginInsufficient` when the margin is not met. Only those two are
/// statuses: any other error, a broken invariant or an arithmetic limit such as the
/// liquidator's funding overflowing its quote, fails a single call and is passed over by
/// a range, so that no fault of the engine reads as a keeper that only needs more
/// collateral.
fn take_as_liquidator(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    risk: &Risk<'_>,
    liquidator: u32,
    takeover: &Takeover,
) -> EngineResult<Result<u64, LiquidationStatus>> {
    let params = &*market.params;
    let market_index = usize::from(params.market_id);
    let active = risk.priced(market_index)?;
    if tx.wide(liquidator)?.holds_isolated(market_index) {
        return Ok(Err(LiquidationStatus::LiquidatorSlotsFull));
    }
    match tx.claim_slot(liquidator, market_index, true) {
        Ok(()) => {}
        Err(
            EngineError::SlotsFull
            | EngineError::PoolFull
            | EngineError::PoolKindLimit
            | EngineError::PoolReserveOnly,
        ) => return Ok(Err(LiquidationStatus::LiquidatorSlotsFull)),
        Err(error) => return Err(error),
    }
    tx.update(liquidator, |taker| {
        settle_positions(taker, risk)?;
        settle_slot(taker.slot_mut(market_index)?, active.funding_index)?;
        apply_trade(
            taker,
            market_index,
            signed_lots(takeover.liquidator_side, takeover.liquidated)?,
            takeover.price,
        )
    })?;
    let ToInsurance { share, left_over } = takeover.paid;
    if share > 0 {
        let debit = sub(0, i128::from(share))?;
        credit_signed(&mut tx.seat_mut(liquidator)?.collateral, debit)?;
    }
    let penalty_to_insurance = share
        .checked_add(left_over)
        .ok_or(EngineError::MathOverflow)?;
    if penalty_to_insurance > 0 {
        let amount = i128::from(penalty_to_insurance);
        credit_signed(&mut tx.seat_mut(INSURANCE_SEAT)?.collateral, amount)?;
    }
    let meets = meets_initial_margin(&tx.wide(liquidator)?, risk, None)?;
    Ok(if meets {
        Ok(penalty_to_insurance)
    } else {
        Err(LiquidationStatus::LiquidatorMarginInsufficient)
    })
}

/// Everything a liquidation checks before it looks at the target's seat: the
/// arguments, the exchange and market state, and the liquidator's own seat and
/// positions. `target` is the public seat index, when there is one to compare with
/// the liquidator's. Returns whether the prices are fresh enough to liquidate; none
/// of it depends on the target's private state.
fn admit_liquidator(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    size: u64,
    target: Option<u32>,
    settling: bool,
) -> EngineResult<bool> {
    if market.checked_kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    let params = &*market.params;
    if env.exchange_paused {
        return Err(EngineError::ExchangePaused);
    }
    if params.status == STATUS_PAUSED {
        return Err(EngineError::MarketPaused);
    }
    if size == 0 {
        return Err(EngineError::ZeroAmount);
    }
    refuse_reserved_seat(liquidator.seat)?;
    if target == Some(liquidator.seat) {
        return Err(EngineError::SelfLiquidation);
    }
    tx.journal.require_capacity(LIQUIDATION_JOURNAL_ENTRIES)?;
    if owned_seat(tx.seats, liquidator)?.is_blocked() {
        return Err(EngineError::SeatBlocked);
    }
    let active = MarketRisk::new(params, market.price, market.book);
    let risk = Risk::with_active(env.markets, usize::from(params.market_id), active);
    let liquidator_fresh = tx
        .wide(liquidator.seat)
        .and_then(|seat| liquidator_markets_are_usable(&seat, &risk, env.now, settling));
    let usable = active.liquidation_mark(env.now, settling).is_some();
    Ok(usable && matches!(liquidator_fresh, Ok(true)))
}

/// What the house took over before any liquidator (`docs/next-layout/08-loss-bounds.md`,
/// 5): lots at the target's bankruptcy price, none when it took nothing.
#[derive(Clone, Copy, Default)]
struct HouseTake {
    lots: u64,
    price: u64,
}

/// The price at which closing a position of `lots` lots on the side `long` leaves the
/// target's equity, `deficit` atoms below zero at `mark`, at zero or just below: the mark
/// moved against the house by the deficit per lot, rounded down against the target, so
/// the house never pays more than the deficit and the atoms the rounding leaves, fewer
/// than the lots, stay the target's shortfall (RULES 8.5). None for a short target whose
/// price would not stay above zero.
fn bankruptcy_price(mark: u64, deficit: u128, lots: u64, long: bool) -> EngineResult<Option<u64>> {
    let per_lot = deficit
        .checked_div(u128::from(lots))
        .ok_or(EngineError::MathOverflow)?;
    let Ok(per_lot) = u64::try_from(per_lot) else {
        return Ok(None);
    };
    Ok(if long {
        mark.checked_add(per_lot)
    } else {
        mark.checked_sub(per_lot).filter(|price| *price > 0)
    })
}

/// The house's offset of a bankrupt target (08, 5.1): when the target is below
/// maintenance with equity at or below zero, this market is the only position of the
/// account that carries it, and the house seat holds the opposite side of this market in
/// cross margin, the house closes `q` lots of both at the target's bankruptcy price, `q`
/// the smaller position cut to what keeps the house at or above maintenance. Both seats
/// only reduce, so neither needs a slot or opens risk, and the target's deficit on those
/// lots becomes the house's loss at the mark, less what `bankruptcy_price` rounds away,
/// which stays the target's shortfall. The deficit priced in is the whole
/// account's, so the house takes only an account's last leg: a target that kept another
/// leg would keep its upside while the house paid its loss. Writes both seats when it
/// takes anything; any reason not to take is nothing taken, never an error.
fn house_first(
    tx: &mut Tx<'_, '_, '_, '_>,
    risk: &Risk<'_>,
    market_index: usize,
    target: u32,
    house: u32,
    now: i64,
    settling: bool,
) -> EngineResult<HouseTake> {
    let none = HouseTake::default();
    let (Ok(mut seat), Ok(mut taker)) = (tx.wide(target), tx.wide(house)) else {
        return Ok(none);
    };
    seat.focus(market_index)?;
    settle_in_focus(&mut seat, risk)?;
    let base = seat.slot(market_index)?.base;
    let other_legs = seat
        .in_focus()
        .any(|(market, slot)| market != market_index && slot.base != 0);
    if base == 0
        || other_legs
        || taker.holds_isolated(market_index)
        || !positions_may_act(&seat, risk, now, settling)?
        || !positions_may_act(&taker, risk, now, settling)?
        || !counted_below_maintenance(&seat, risk, now, settling)?
    {
        return Ok(none);
    }
    let equity = counted_equity(&seat, risk, now, settling)?;
    taker.focus(market_index)?;
    settle_in_focus(&mut taker, risk)?;
    let house_base = taker.slot(market_index)?.base;
    if equity > 0 || house_base == 0 || (house_base > 0) == (base > 0) {
        return Ok(none);
    }
    let active = risk.priced(market_index)?;
    let lots = base.unsigned_abs();
    let Some(price) = bankruptcy_price(active.mark, equity.unsigned_abs(), lots, base > 0)? else {
        return Ok(none);
    };
    let room = sub(
        mul(equity_of(&taker, risk)?, BPS_DENOMINATOR_SIGNED)?,
        margin_times_bps(&taker, risk, MarginKind::Maintenance, None)?,
    )?;
    let per_lot = sub(
        mul(
            i128::from(active.mark.abs_diff(price)),
            BPS_DENOMINATOR_SIGNED,
        )?,
        mul(i128::from(active.mark), i128::from(active.mm_bps))?,
    )?;
    let mut taken = lots.min(house_base.unsigned_abs());
    if room < 0 {
        return Ok(none);
    }
    if per_lot > 0 {
        let fits = room.checked_div(per_lot).ok_or(EngineError::MathOverflow)?;
        taken = taken.min(u64::try_from(fits).unwrap_or(u64::MAX));
    }
    if taken == 0 {
        return Ok(none);
    }
    let target_side = if base > 0 { Side::Ask } else { Side::Bid };
    apply_trade(
        &mut seat,
        market_index,
        signed_lots(target_side, taken)?,
        price,
    )?;
    let house_side = target_side.opposite();
    apply_trade(
        &mut taker,
        market_index,
        signed_lots(house_side, taken)?,
        price,
    )?;
    if below_maintenance(&taker, risk)? {
        return Ok(none);
    }
    tx.put(target, &seat)?;
    tx.put(house, &taker)?;
    Ok(HouseTake { lots: taken, price })
}

/// A call in which the house took lots takes nothing else: the target's orders on this
/// market are released, as a takeover releases them, and the keeper's own takeover waits
/// for its next call, which finds the house's side spent or its room used.
fn house_only(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    target: u32,
    took: HouseTake,
    target_was_long: bool,
) -> EngineResult<Takeover> {
    let params = &*market.params;
    let bids = market.live(Side::Bid)?;
    let asks = market.live(Side::Ask)?;
    let (bids, asks) = tx.update(target, |seat| {
        let bids = release_seat_orders(seat, params, Side::Bid, bids, target, usize::MAX)?;
        let asks = release_seat_orders(seat, params, Side::Ask, asks, target, usize::MAX)?;
        Ok((bids, asks))
    })?;
    Ok(Takeover {
        bids,
        asks,
        liquidated: 0,
        price: took.price,
        liquidator_side: if target_was_long {
            Side::Bid
        } else {
            Side::Ask
        },
        paid: ToInsurance::default(),
    })
}

fn plan_liquidation(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &LiquidationRequest,
    rules: &LossRules,
) -> EngineResult<Planned> {
    let target = request.target;
    let settling = rules.settling;
    if !admit_liquidator(
        tx,
        market,
        env,
        liquidator,
        request.size,
        Some(target),
        settling,
    )? {
        return Ok(Planned::NothingDone(LiquidationStatus::StalePrice));
    }
    let params = &*market.params;
    let market_index = usize::from(params.market_id);
    let active = MarketRisk::new(params, market.price, market.book);
    let risk = Risk::with_active(env.markets, market_index, active);
    let house = rules
        .house
        .filter(|house| *house != target && *house != liquidator.seat);

    let long_lots = |tx: &Tx<'_, '_, '_, '_>, seat: u32| -> EngineResult<i128> {
        Ok(i128::from(tx.wide(seat)?.slot(market_index)?.base.max(0)))
    };
    let house_longs = |tx: &Tx<'_, '_, '_, '_>| -> EngineResult<i128> {
        house.map_or(Ok(0), |house| long_lots(tx, house).or(Ok(0)))
    };
    let longs_before = long_lots(tx, target)
        .and_then(|a| add(a, long_lots(tx, liquidator.seat)?))
        .and_then(|a| add(a, house_longs(tx)?));
    if tx.seat(target).is_err() {
        return Ok(Planned::NothingDone(LiquidationStatus::TargetSeatNotOpen));
    }
    let target_was_long = tx.wide(target)?.slot(market_index)?.base > 0;
    let collateral_before = tx.seat(target)?.collateral;
    let insurance = tx.seat(INSURANCE_SEAT).ok().map(|seat| seat.collateral);
    let took = match house {
        Some(house) => house_first(tx, &risk, market_index, target, house, env.now, settling)?,
        None => HouseTake::default(),
    };
    let (takeover, penalty_to_insurance) = if took.lots > 0 {
        (house_only(tx, market, target, took, target_was_long)?, 0)
    } else {
        let taken = tx.wide(target).and_then(|mut seat| {
            let taken =
                take_from_target(&mut seat, market, &risk, request, env.now, rules, insurance)?;
            tx.put(target, &seat)?;
            Ok(taken)
        });
        let takeover = match taken {
            Ok(Ok(takeover)) => takeover,
            Ok(Err(status)) => return Ok(Planned::NothingDone(status)),
            Err(_) => return Ok(Planned::NothingDone(LiquidationStatus::NotLiquidatable)),
        };
        match take_as_liquidator(tx, market, &risk, liquidator.seat, &takeover)? {
            Ok(penalty) => (takeover, penalty),
            Err(status) => return Ok(Planned::NothingDone(status)),
        }
    };

    let paid = settle_shortfall(
        tx,
        target,
        market_index,
        rules.insurance_room,
        collateral_before,
    );
    let Ok(paid) = paid else {
        return Ok(Planned::NothingDone(LiquidationStatus::NotLiquidatable));
    };
    let debt_marks = debt_marks_on(&tx.wide(target)?, &risk, market_index, env.now, rules)?;
    let uncovered_shortfall = params.uncovered_shortfall.saturating_add(paid.uncovered);
    let longs_after = add(long_lots(tx, target)?, long_lots(tx, liquidator.seat)?)?;
    let longs_after = add(longs_after, house_longs(tx)?)?;
    let open_interest = add(
        i128::from(market.book.open_interest),
        sub(longs_after, longs_before?)?,
    )?;
    let open_interest = u64::try_from(open_interest).map_err(|_| EngineError::InvariantBroken)?;
    let (bid_len, ask_len) = (market.live(Side::Bid)?.len(), market.live(Side::Ask)?.len());
    let cancelled = takeover
        .bids
        .released
        .checked_add(takeover.asks.released)
        .ok_or(EngineError::InvariantBroken)?;
    let bids_left = bid_len
        .checked_sub(takeover.bids.released)
        .ok_or(EngineError::InvariantBroken)?;
    let asks_left = ask_len
        .checked_sub(takeover.asks.released)
        .ok_or(EngineError::InvariantBroken)?;
    Ok(Planned::Takeover(LiquidationPlan {
        outcome: LiquidationOutcome {
            status: LiquidationStatus::Liquidated,
            liquidated: takeover.liquidated,
            price: takeover.price,
            orders_cancelled: count(cancelled)?,
            penalty_to_insurance,
            insurance_paid: paid.insurance,
            fee_seat_paid: paid.fee_seat,
            uncovered: paid.uncovered,
        },
        target,
        bids: takeover.bids,
        asks: takeover.asks,
        bid_len,
        ask_len,
        bid_count: count(bids_left)?,
        ask_count: count(asks_left)?,
        uncovered_shortfall,
        open_interest,
        house: took,
        debt_marks,
    }))
}

/// RULES 8. Blind: when the target seat is not open, holds no position on this
/// market, is not below maintenance margin, this market or any market where the
/// liquidator holds a position is dislocated or settling or has a mark older than its
/// `max_price_age`, or the liquidation price is beyond the liquidator's worst price,
/// the call succeeds with that status and changes nothing. Otherwise the target's open
/// orders on this market are cancelled, the liquidator takes over the size of RULES 8.3
/// at the liquidation price, the penalty is split with the insurance seat, and a flat
/// target with negative equity is covered by the insurance seat, then the fee seat, and
/// what is left recorded on the market. Every other leg of the target's account whose
/// mark may not act, closed, dislocated, settling, stale or wound down, is counted at its
/// edge (`counted_below_maintenance`): its loss in full and its profit as zero, so it
/// never shields the target and is never taken over itself.
///
/// An `Err` comes from: a liquidator that is not the seat's owner, whose seat is not
/// open or is reserved, a paused exchange or market, invalid arguments, or a takeover
/// that fails inside the engine on the liquidator's side (a broken invariant, or
/// arithmetic that does not fit, such as the profit of a closed position on collateral
/// at its cap), which changes nothing. A liquidator that would not meet initial margin
/// afterwards is a status, and so is anything that does not fit on the target's side.
///
/// With the pool, `overflow`, the target and the liquidator are valued with their
/// overflow positions, a target's overflow position left empty gives its slot back, and
/// a liquidator with no inline slot free receives the position as an overflow position,
/// an ordinary claim while its home page has a free slot above the reserve and else a
/// privileged one, which the reserve does not stop while the liquidator holds no other
/// reserve slot. A liquidator whose home page has no free slot at all, or that would need
/// a second reserve slot, gets `LiquidatorSlotsFull`, a status.
pub fn liquidate(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &LiquidationRequest,
) -> EngineResult<LiquidationOutcome> {
    let rules = LossRules::default();
    let attempted = attempt_liquidation(
        ledger, market, journal, overflow, env, liquidator, request, &rules,
    )?;
    attempted.map(|(outcome, _)| outcome)
}

/// `liquidate` under `rules` (`loss`): a settling mark may act and the house may take
/// first, and the tally says what the house took and the insurance seat paid.
#[allow(clippy::too_many_arguments)]
pub(crate) fn liquidate_ruled(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &LiquidationRequest,
    rules: &LossRules,
) -> EngineResult<(LiquidationOutcome, LossTally)> {
    attempt_liquidation(
        ledger, market, journal, overflow, env, liquidator, request, rules,
    )?
}

/// `liquidate`, with its two kinds of failure apart. The inner `Err` is a call that
/// failed before anything was committed, every seat and pool position put back as it
/// was; the outer one is a commit that failed, which may have left the pool part way
/// and must fail the transaction.
#[allow(clippy::too_many_arguments)]
fn attempt_liquidation(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &LiquidationRequest,
    rules: &LossRules,
) -> EngineResult<EngineResult<(LiquidationOutcome, LossTally)>> {
    journal.begin();
    let planned = {
        let mut tx = Tx {
            seats: &mut *ledger.seats,
            journal: &mut *journal,
            overflow: overflow.as_deref_mut(),
        };
        plan_liquidation(&mut tx, market, env, liquidator, request, rules)
    };
    let takeover = match planned {
        Ok(Planned::NothingDone(status)) => {
            journal.undo(ledger.seats, overflow);
            let nothing = LiquidationOutcome::nothing_done(status);
            return Ok(Ok((nothing, LossTally::default())));
        }
        Ok(Planned::Takeover(plan)) => plan,
        Err(error) => {
            journal.undo(ledger.seats, overflow);
            return Ok(Err(error));
        }
    };
    let plan = journal.conclude(ledger.seats, overflow, Ok(takeover))?;
    plan.apply(market);
    if plan.outcome.uncovered > 0 {
        ledger.header.debt_epoch = ledger.header.debt_epoch.wrapping_add(1);
    }
    let tally = LossTally {
        insurance_spent: plan.outcome.insurance_paid,
        house_lots: plan.house.lots,
        house_price: plan.house.price,
        debt_waits: plan.debt_marks.debt_waits,
        owing: plan.debt_marks.owing,
    };
    Ok(Ok((plan.outcome, tally)))
}

/// What a liquidator asks of a sweep over a range of seats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeRequest {
    /// The first seat index to try.
    pub start: u32,
    /// How many seats from `start` to try.
    pub count: u16,
    /// The most lots to take over from each target, as in `LiquidationRequest`.
    pub size: u64,
    /// RULES 8.3: the worst price the liquidator accepts, as in `LiquidationRequest`.
    pub worst_price: u64,
    /// The sweep ends after this many takeovers. Zero takes none.
    pub max_takeovers: u8,
}

/// What a sweep did, summed over its takeovers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RangeOutcome {
    /// Takeovers that happened.
    pub taken: u8,
    /// Lots the liquidator took over.
    pub lots: u64,
    /// The quote atoms of those lots at the prices they were taken at.
    pub notional: u64,
    /// What the insurance seat and the fee seat paid toward the targets' negative equity.
    pub paid: u64,
    /// What they could not cover, added to the market's recorded shortfall.
    pub uncovered: u64,
    /// Resting orders of the targets that were cancelled.
    pub cancelled: u64,
    /// Why the sweep ended before its range did, when a stale price, the liquidator's
    /// margin or the liquidator's slots ended it. Nothing else ends it early but
    /// `max_takeovers`.
    pub stopped: Option<LiquidationStatus>,
    /// The first seat of the range the sweep did not finish with: where the next sweep
    /// should start. The end of the range when the sweep ran through it, else the seat
    /// it stopped at, so an early stop never skips a seat.
    pub next_start: u32,
}

/// RULES 8: `liquidate` against each seat of `start..start + count` that exists, in
/// order, as the same sequence of single calls would. Seats that no call could take
/// anything from are passed over without a journal entry: the reserved seats, the
/// liquidator's own, a seat that is not open and one with no position on this market.
/// The sweep ends after `max_takeovers` takeovers, or at the first stale price or the
/// first takeover the liquidator's margin or slots cannot carry, which `stopped` records. Every
/// other refusal of a single call is passed over, as a blind attempt's is, and so is a
/// seat whose takeover fails inside the engine: it is put back as it was, nothing is
/// recorded for it and the sweep goes on, so one such seat never stalls a keeper. An
/// `Err` is what fails every single call alike, checked before the first seat: a
/// liquidator that is not the seat's owner, a paused exchange or market, or invalid
/// arguments; or a takeover whose commit fails, which may have changed the pool.
///
/// Security: everything that does not depend on a target is checked once, before
/// any target seat is read, with the errors `liquidate` gives, and a stale price
/// ends the sweep at its start. So no refusal and no status of the sweep depends on
/// whether a target seat holds a position; only the takeovers do, and those the
/// liquidator makes itself. Seats it passes over leave no trace. With the pool,
/// `overflow`, each takeover is made as `liquidate` makes it with the pool.
pub fn liquidate_range(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &RangeRequest,
) -> EngineResult<RangeOutcome> {
    let rules = LossRules::default();
    let ruled = liquidate_range_ruled(
        ledger,
        market,
        journal,
        overflow,
        env,
        liquidator,
        request,
        &rules,
        &mut |_| true,
    )?;
    Ok(ruled.0)
}

/// `liquidate_range` under `rules`, as `liquidate_ruled` is `liquidate` under them, the
/// tally summed over the sweep. `afford` is asked before each seat whether the call can
/// still pay for it, with the markets a valuation of the seat reads, or zero for a seat
/// the sweep passes over; a sweep it stops ends there, `next_start` at that seat and
/// `stopped` empty, exactly as a range that ended at that seat would. The compute a call
/// spends already shows its caller, a seat at a time if it asks for one, which seats hold
/// a position, so where a sweep stops tells nothing more.
#[allow(clippy::too_many_arguments)]
pub(crate) fn liquidate_range_ruled(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &RangeRequest,
    rules: &LossRules,
    afford: &mut dyn FnMut(usize) -> bool,
) -> EngineResult<(RangeOutcome, LossTally)> {
    let mut tally = LossTally::default();
    let mut rules = *rules;
    let market_index = usize::from(market.params.market_id);
    let seats = seats_in_range(ledger.seats.len(), request.start, request.count);
    let mut outcome = RangeOutcome {
        next_start: seats.end.max(request.start),
        ..RangeOutcome::default()
    };
    let fresh = {
        let mut tx = Tx {
            seats: &mut *ledger.seats,
            journal: &mut *journal,
            overflow: overflow.as_deref_mut(),
        };
        admit_liquidator(
            &mut tx,
            market,
            env,
            liquidator,
            request.size,
            None,
            rules.settling,
        )?
    };
    if !fresh {
        outcome.stopped = Some(LiquidationStatus::StalePrice);
        outcome.next_start = request.start;
        return Ok((outcome, tally));
    }
    for target in seats {
        if outcome.taken >= request.max_takeovers {
            outcome.next_start = target;
            break;
        }
        let at = index(target)?;
        let valued = if at < RESERVED_SEATS || target == liquidator.seat {
            0
        } else {
            markets_valued(
                target,
                ledger.seats.get(at),
                overflow.as_deref(),
                market_index,
            )
        };
        if !afford(valued) {
            outcome.next_start = target;
            break;
        }
        if valued == 0 {
            continue;
        }
        let single = LiquidationRequest {
            target,
            size: request.size,
            worst_price: request.worst_price,
        };
        let attempted = attempt_liquidation(
            ledger,
            market,
            journal,
            overflow.as_deref_mut(),
            env,
            liquidator,
            &single,
            &rules,
        )?;
        let Ok((result, taken)) = attempted else {
            continue;
        };
        tally.add(&taken)?;
        rules.spend_room(taken.insurance_spent);
        match result.status {
            LiquidationStatus::Liquidated => add_takeover(&mut outcome, &result)?,
            LiquidationStatus::StalePrice
            | LiquidationStatus::LiquidatorMarginInsufficient
            | LiquidationStatus::LiquidatorSlotsFull => {
                outcome.stopped = Some(result.status);
                outcome.next_start = target;
                break;
            }
            LiquidationStatus::TargetSeatNotOpen
            | LiquidationStatus::NoPosition
            | LiquidationStatus::NotLiquidatable
            | LiquidationStatus::WorstPriceExceeded => {}
        }
    }
    Ok((outcome, tally))
}

/// The markets a liquidation of `seat` on `market_index` values: every market it holds a
/// position on, when it is open and holds one on this market; zero when a sweep passes
/// it over.
fn markets_valued(
    target: u32,
    seat: Option<&Seat>,
    overflow: Option<&OverflowStore<'_>>,
    market_index: usize,
) -> usize {
    let Some(wide) = seat
        .filter(|seat| seat.is_open())
        .and_then(|seat| wide_of(target, seat, overflow).ok())
    else {
        return 0;
    };
    let holds = wide.slot(market_index).is_ok_and(|slot| slot.base != 0);
    if holds {
        wide.positions().count()
    } else {
        0
    }
}

/// What a liquidator asks of an account-wide sweep
/// (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountsRequest {
    /// The seats to sweep, and the size and worst price for the market the call acts on.
    pub range: RangeRequest,
    /// For the seat at `range.start`, the first market still to try: the call before
    /// tried the ones below it. Zero starts the seat afresh.
    pub from_market: u8,
}

/// What an account-wide sweep did, and where the next call goes on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccountsOutcome {
    /// The takeovers, summed, and `next_start`, as a range reports them.
    pub range: RangeOutcome,
    /// The first market still to try for the seat at `next_start`.
    pub next_market: u8,
    /// The sweep ended because the seat at `next_start` is due a takeover on
    /// `next_market`, which is not the market this call acts on: the next call must.
    pub named: bool,
}

impl AccountsOutcome {
    fn stop_at(&mut self, seat: u32, market: u8) {
        self.range.next_start = seat;
        self.next_market = market;
    }
}

/// The lowest market of `candidates` at or above `from`.
fn lowest_from(candidates: u64, from: u8) -> Option<u8> {
    let below = u32::from(from);
    let left = candidates
        .checked_shr(below)
        .and_then(|rest| rest.checked_shl(below))
        .unwrap_or(0);
    if left == 0 {
        None
    } else {
        u8::try_from(left.trailing_zeros()).ok()
    }
}

/// The open seat `target` with its overflow positions, when a sweep may take from it.
fn open_target(
    target: u32,
    seat: Option<&Seat>,
    overflow: Option<&OverflowStore<'_>>,
) -> Option<Wide> {
    seat.filter(|seat| seat.is_open())
        .and_then(|seat| wide_of(target, seat, overflow).ok())
}

/// What an account-wide sweep does with its next seat, which its caller pays for before
/// the sweep does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatWork {
    /// Nothing is read of it: a reserved seat, the liquidator's own, or one not open.
    Skipped,
    /// It is open and holds no position: it is read, with its pool positions.
    Passed,
    /// It is valued, or a takeover of it attempted: this many markets are read.
    Valued(usize),
}

impl SeatWork {
    fn of(seat: Option<&Wide>) -> SeatWork {
        match seat {
            None => SeatWork::Skipped,
            Some(seat) if seat.positions().any(|(_, slot)| slot.base != 0) => {
                SeatWork::Valued(seat.positions().count())
            }
            Some(_) => SeatWork::Passed,
        }
    }
}

/// The account-wide sweep with no loss rule and no meter: `liquidate_accounts_ruled`
/// as `liquidate_range` is `liquidate_range_ruled`.
pub fn liquidate_accounts(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &AccountsRequest,
) -> EngineResult<AccountsOutcome> {
    let rules = LossRules::default();
    let ruled = liquidate_accounts_ruled(
        ledger,
        market,
        journal,
        overflow,
        env,
        liquidator,
        request,
        &rules,
        &mut |_| true,
    )?;
    Ok(ruled.0)
}

/// RULES 8 over a range of seats, each valued once for every market it holds
/// (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.8). `market` is the market
/// the call acts on. Each seat's accounts are valued from `env.markets` alone
/// (`takeover_candidates`); a seat with no candidate is passed over without a journal
/// entry; a seat whose lowest candidate is `market` is attempted there by
/// `attempt_liquidation`, the single call, and valued again above that market; a seat
/// whose lowest candidate is another market ends the sweep with that seat and market
/// named, for the next call to act on. For the seat at `range.start` candidates below
/// `from_market` are left out, so a sweep resumed from its own outcome tries no market
/// twice.
///
/// It ends as `liquidate_range_ruled` ends, with the same errors, and `afford` is asked
/// before each seat, each valuation and each attempt with the work it is (`SeatWork`), so
/// a seat that is not open costs its caller next to nothing and a table that is mostly
/// empty is swept in few calls.
///
/// Security: what does not depend on a target is checked once, before any seat is read.
/// A seat passed over leaves no trace. A named seat tells the caller that it is under
/// maintenance and holds the named market, which a single call tells a liquidator whose
/// margin cannot carry the takeover; the caller stores it where only the liquidator
/// reads it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn liquidate_accounts_ruled(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    liquidator: Trader<'_>,
    request: &AccountsRequest,
    rules: &LossRules,
    afford: &mut dyn FnMut(SeatWork) -> bool,
) -> EngineResult<(AccountsOutcome, LossTally)> {
    let mut tally = LossTally::default();
    let mut rules = *rules;
    let acting = market.params.market_id;
    let asked = &request.range;
    let seats = seats_in_range(ledger.seats.len(), asked.start, asked.count);
    let mut outcome = AccountsOutcome {
        range: RangeOutcome {
            next_start: seats.end.max(asked.start),
            ..RangeOutcome::default()
        },
        ..AccountsOutcome::default()
    };
    let fresh = {
        let mut tx = Tx {
            seats: &mut *ledger.seats,
            journal: &mut *journal,
            overflow: overflow.as_deref_mut(),
        };
        admit_liquidator(
            &mut tx,
            market,
            env,
            liquidator,
            asked.size,
            None,
            rules.settling,
        )?
    };
    if !fresh {
        outcome.range.stopped = Some(LiquidationStatus::StalePrice);
        outcome.stop_at(asked.start, request.from_market);
        return Ok((outcome, tally));
    }
    let rows = Risk::new(env.markets);
    for target in seats {
        let mut from = if target == asked.start {
            request.from_market
        } else {
            0
        };
        if outcome.range.taken >= asked.max_takeovers {
            outcome.stop_at(target, from);
            break;
        }
        let at = index(target)?;
        let passed_over = at < RESERVED_SEATS || target == liquidator.seat;
        loop {
            let seat = if passed_over {
                None
            } else {
                open_target(target, ledger.seats.get(at), overflow.as_deref())
            };
            let work = SeatWork::of(seat.as_ref());
            if !afford(work) {
                outcome.stop_at(target, from);
                return Ok((outcome, tally));
            }
            let candidates = match (seat, work) {
                (Some(seat), SeatWork::Valued(_)) => {
                    takeover_candidates(&seat, &rows, env.now, &rules)
                }
                _ => 0,
            };
            let Some(next) = lowest_from(candidates, from) else {
                break;
            };
            if next != acting {
                outcome.stop_at(target, next);
                outcome.named = true;
                return Ok((outcome, tally));
            }
            if !afford(work) {
                outcome.stop_at(target, next);
                return Ok((outcome, tally));
            }
            from = next.saturating_add(1);
            let single = LiquidationRequest {
                target,
                size: asked.size,
                worst_price: asked.worst_price,
            };
            let attempted = attempt_liquidation(
                ledger,
                market,
                journal,
                overflow.as_deref_mut(),
                env,
                liquidator,
                &single,
                &rules,
            )?;
            let Ok((result, taken)) = attempted else {
                continue;
            };
            tally.add(&taken)?;
            rules.spend_room(taken.insurance_spent);
            match result.status {
                LiquidationStatus::Liquidated => {
                    add_takeover(&mut outcome.range, &result)?;
                    if outcome.range.taken >= asked.max_takeovers {
                        outcome.stop_at(target, from);
                        return Ok((outcome, tally));
                    }
                }
                LiquidationStatus::StalePrice
                | LiquidationStatus::LiquidatorMarginInsufficient
                | LiquidationStatus::LiquidatorSlotsFull => {
                    outcome.range.stopped = Some(result.status);
                    outcome.stop_at(target, next);
                    return Ok((outcome, tally));
                }
                LiquidationStatus::TargetSeatNotOpen
                | LiquidationStatus::NoPosition
                | LiquidationStatus::NotLiquidatable
                | LiquidationStatus::WorstPriceExceeded => {}
            }
        }
    }
    Ok((outcome, tally))
}

fn add_takeover(total: &mut RangeOutcome, taken: &LiquidationOutcome) -> EngineResult<()> {
    let overflow = EngineError::MathOverflow;
    let value = u64_from(notional(taken.price, taken.liquidated)?)?;
    let paid = taken
        .insurance_paid
        .checked_add(taken.fee_seat_paid)
        .ok_or(overflow)?;
    total.taken = total.taken.checked_add(1).ok_or(overflow)?;
    total.lots = total.lots.checked_add(taken.liquidated).ok_or(overflow)?;
    total.notional = total.notional.checked_add(value).ok_or(overflow)?;
    total.paid = total.paid.checked_add(paid).ok_or(overflow)?;
    total.uncovered = total
        .uncovered
        .checked_add(taken.uncovered)
        .ok_or(overflow)?;
    total.cancelled = total
        .cancelled
        .checked_add(u64::from(taken.orders_cancelled))
        .ok_or(overflow)?;
    Ok(())
}

#[cfg(kani)]
mod proofs {
    use super::*;
    use crate::journal::JournalEntry;
    use crate::state::{BALANCE_CAP, SEAT_OPEN};
    use bytemuck::Zeroable;

    const TARGET: u32 = 2;

    fn seat_with(collateral: i64, open: bool) -> Seat {
        let mut seat = Seat::zeroed();
        seat.collateral = collateral;
        if open {
            seat.status = SEAT_OPEN;
        }
        seat
    }

    fn any_collateral() -> i64 {
        let collateral: i64 = kani::any();
        kani::assume(collateral.unsigned_abs() <= BALANCE_CAP);
        collateral
    }

    /// What a payer seat can give: its collateral above zero, when the seat is open.
    fn above_zero(seat: &Seat) -> u64 {
        if seat.is_open() {
            u64::try_from(seat.collateral).unwrap_or(0)
        } else {
            0
        }
    }

    /// A flat target's debt of any size is paid by the insurance seat up to what it may
    /// insure and holds above zero, then by the fee seat up to what it holds above zero,
    /// and what neither pays stays with the target: the three parts add up to the debt,
    /// each payer's collateral falls by exactly what it paid, the target's rises by the
    /// sum, and no collateral is made or lost. A payer that is not open pays nothing.
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_shortfall_is_paid_insurance_first_and_its_parts_add_up_to_the_debt() {
        let owed: u64 = kani::any();
        kani::assume(owed <= BALANCE_CAP);
        let insurable: u64 = kani::any();
        let debtor = seat_with(-(owed as i64), true);
        let fee_seat = seat_with(any_collateral(), kani::any());
        let insurance = seat_with(any_collateral(), kani::any());
        let mut seats = [fee_seat, insurance, debtor];
        let mut entries = [JournalEntry::zeroed(); LIQUIDATION_JOURNAL_ENTRIES];
        let mut journal = Journal::new(&mut entries);
        let mut tx = Tx {
            seats: &mut seats,
            journal: &mut journal,
            overflow: None,
        };
        let paid = pay_shortfall(&mut tx, owed, insurable, |tx, amount| {
            credit_signed(&mut tx.seat_mut(TARGET)?.collateral, amount)
        });
        let Ok(paid) = paid else { unreachable!() };
        assert!(paid.insurance == owed.min(insurable).min(above_zero(&insurance)));
        assert!(paid.fee_seat == (owed - paid.insurance).min(above_zero(&fee_seat)));
        assert!(paid.insurance + paid.fee_seat + paid.uncovered == owed);
        let [fee_after, insurance_after, debtor_after] = seats;
        assert!(
            i128::from(insurance_after.collateral)
                == i128::from(insurance.collateral) - i128::from(paid.insurance)
        );
        assert!(
            i128::from(fee_after.collateral)
                == i128::from(fee_seat.collateral) - i128::from(paid.fee_seat)
        );
        assert!(i128::from(debtor_after.collateral) == -i128::from(paid.uncovered));
        kani::cover!(
            paid.insurance > 0 && paid.fee_seat > 0 && paid.uncovered > 0,
            "insurance, then the fee seat, and the rest uncovered"
        );
        kani::cover!(
            paid.insurance == insurable && insurable < owed && above_zero(&insurance) > insurable,
            "insurance stops at what it may insure"
        );
        kani::cover!(
            !insurance.is_open() && paid.fee_seat > 0,
            "a closed insurance seat pays nothing"
        );
        kani::cover!(owed > 0 && paid.insurance == owed, "insurance pays it all");
    }
}
