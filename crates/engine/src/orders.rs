use bytemuck::Zeroable;

use crate::book::{
    close_order_slot, crosses, eviction_index, find_by_sequence, insert_at, insert_index,
    release_order, release_seat_orders, remove_at, remove_seat_orders, replace_at, truncate,
};
use crate::error::{EngineError, EngineResult};
use crate::exits::{credit_parent_fills, FIRED_ORDER_REMOVALS, HOLDS_PER_STEP};
use crate::journal::{commit_wide, Journal, Tx, PLACE_JOURNAL_EXTRA_ENTRIES};
use crate::margin::{
    apply_trade, equity_of, fill_grows_position, is_fresh, margin_times_bps, meets_initial_margin,
    not_riskier, require_fresh_positions, require_valued, settle_in_focus, settle_slot,
    signed_lots, worst_case_lots, MarginKind, MarketRisk, PendingOrder, Risk,
};
use crate::math::{
    add, base_atoms, bid_lock, bps_ceil, count, credit, credit_signed, credit_token, debit,
    increment, index, mul, notional, signed, sub, u64_from, BPS_DENOMINATOR,
    BPS_DENOMINATOR_SIGNED,
};
use crate::overflow::{wide_of, OverflowStore, Wide};
use crate::price::{breaches_crossing_band, breaches_outer_band};
use crate::seats::{owned_seat, owned_seat_mut, refuse_reserved_seat, Env, Sha256};
use crate::shared_fill::{
    accept_shared, end_shared_order, rest_shared, shared_fill_size, SharedLimits,
};
use crate::state::{
    LedgerMut, MarketKind, MarketMut, MarketParams, Order, Seat, Side, TokenBalance, Trader,
    FEE_SEAT, INSURANCE_SEAT, MAX_FILLS, MAX_SKIPS, ORACLE_DISLOCATED, ORACLE_HEALTHY,
    ORDER_FLAG_ASK, ORDER_FLAG_SHARED, STATUS_PAUSED, STATUS_REDUCE_ONLY,
};
use crate::trigger_heap::TriggerHeap;

/// RULES 6: the maker's requirement for a growing fill is `(initial + maintenance) / 2`,
/// compared as `2 * equity >= initial + maintenance` so nothing is divided.
const MIDPOINT_DIVISOR: i128 = 2;

/// RULES 10: the role byte that ends a receipt's hash input.
pub const ROLE_MAKER: u8 = 0;
pub const ROLE_TAKER: u8 = 1;

const RECEIPT_INPUT_LEN: usize = 25;

/// RULES 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderType {
    Limit,
    PostOnly,
    ImmediateOrCancel,
    Market,
}

impl OrderType {
    fn rests(self) -> bool {
        matches!(self, OrderType::Limit | OrderType::PostOnly)
    }
}

/// RULES 3.4: how an order is held to its market's `min_notional`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MinimumNotional {
    /// Every order at its own price, a market order at its worst price, a reduce-only
    /// order included.
    EveryOrderAtItsPrice,
    /// The next layout's (`docs/next-layout/07-orders-seats-and-trader-calls.md`, R2):
    /// a market order at the mark and every other order at its own price, while a
    /// reduce-only order that closes the seat's whole position on the market passes
    /// however small it is.
    ClosingExempt,
}

/// Whether the exchange takes new risk. The next layout stops it while the exchange is
/// paused or its core switch is closed (`docs/next-layout/07-orders-seats-and-trader-calls.md`,
/// P2), when only reduce-only orders run, and each of their fills may only shrink its
/// maker (R1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trading {
    Open,
    Stopped,
}

impl Trading {
    /// The next layout's matching on the market `params` describes: a market whose status
    /// is reduce-only takes no new risk either, so its reduce-only orders match as under
    /// the exchange's stop (`docs/next-layout/07-orders-seats-and-trader-calls.md`, R1).
    pub fn on_market(self, params: &MarketParams) -> Trading {
        if params.status == STATUS_REDUCE_ONLY {
            Trading::Stopped
        } else {
            self
        }
    }
}

/// The skips under a stop that cost one step of a metered call: a skip of a maker at
/// twelve positions costs about 5,200 compute units and a fill about 78,000, so twelve
/// skips cost less than the fill they stand for (`docs/next-layout/README.md`, 5.1).
pub const SKIPS_PER_STEP: u32 = 12;

/// The unit table of a metered call, whose step limit is that many steps of `STEP_UNITS`
/// units. A step that removes a resting order costs `REMOVAL_UNITS`. A step that fills
/// costs `FILL_UNITS`: its own step, and `WALK_UNITS` for the walk `credit_parent_fills`
/// makes once the match is done, which credits the fill to its maker's exits and arms
/// those it gives lots. Every fill pays the walk, whether or not its maker's order carries
/// exits and whether or not the call filled that maker's seat before, so what a call fills
/// says nothing about its makers' exits, nor whether two orders it filled were one seat's
/// (`docs/next-layout/07-orders-seats-and-trader-calls.md`, 3.6). Under a stop, a resting
/// order passed costs `SKIP_UNITS`, and one a reduce-only order holds back to remove costs
/// `HOLD_UNITS`.
pub const STEP_UNITS: u32 = SKIPS_PER_STEP;
pub const REMOVAL_UNITS: u32 = 12;
pub const WALK_UNITS: u32 = 12;
pub const FILL_UNITS: u32 = STEP_UNITS + WALK_UNITS;
pub const SKIP_UNITS: u32 = 1;
pub const HOLD_UNITS: u32 = STEP_UNITS / HOLDS_PER_STEP;

/// What the matching of one metered call has spent its step limit on so far.
#[derive(Clone, Copy)]
struct Spent {
    removals: u32,
    fills: u32,
    skips: usize,
    held: usize,
}

impl Spent {
    /// Whether what was spent and `next` units more stay within `max_steps` steps.
    fn fits(self, max_steps: u32, next: u32) -> EngineResult<bool> {
        let units = |count: u64, each: u32| count.checked_mul(u64::from(each));
        let held = u64::try_from(self.held).map_err(|_| EngineError::MathOverflow)?;
        let skipped = u64::try_from(self.skips)
            .ok()
            .and_then(|skips| skips.checked_sub(held))
            .ok_or(EngineError::InvariantBroken)?;
        let spent = units(u64::from(self.removals), REMOVAL_UNITS)
            .and_then(|sum| sum.checked_add(units(u64::from(self.fills), FILL_UNITS)?))
            .and_then(|sum| sum.checked_add(units(skipped, SKIP_UNITS)?))
            .and_then(|sum| sum.checked_add(units(held, HOLD_UNITS)?))
            .and_then(|sum| sum.checked_add(u64::from(next)))
            .ok_or(EngineError::MathOverflow)?;
        let limit = units(u64::from(max_steps), STEP_UNITS).ok_or(EngineError::MathOverflow)?;
        Ok(spent <= limit)
    }
}

/// The units the next fill of a metered call costs: `FILL_UNITS`, at most the whole budget
/// of `max_steps`, so a call of one step still fills one order.
fn fill_cost(max_steps: u32) -> EngineResult<u32> {
    let budget = STEP_UNITS
        .checked_mul(max_steps.max(1))
        .ok_or(EngineError::MathOverflow)?;
    Ok(FILL_UNITS.min(budget))
}

/// Whether an order holds back the resting orders it passes whose makers a fill could only
/// grow, which cannot fill while the stop holds: every reduce-only order while the market
/// takes no new risk, whatever placed it, a trader or a fire, so such a wall loses the
/// same orders to either
/// (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, 12.5a). It holds back the
/// first `FIRED_ORDER_REMOVALS` it passes, one resting under a shared budget
/// (`ORDER_FLAG_SHARED`) as well, and once its budget ends with them still held back
/// removes them, as an expired order is removed, the open lots back to their maker; an
/// order that fills behind them leaves them, and one that walks every order it crosses and
/// fills nothing removes nothing. Every other order it passes stays, at most `MAX_SKIPS`
/// in a call.
fn holds_back(trading: Trading, reduce_only: bool) -> bool {
    trading == Trading::Stopped && reduce_only
}

/// RULES 2: a market order's price is its worst acceptable price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewOrder {
    pub side: Side,
    pub order_type: OrderType,
    pub price: u64,
    pub size: u64,
    pub secret: [u8; 16],
    pub reduce_only: bool,
    /// RULES 4: unix seconds after which the resting remainder is removed when
    /// matching reaches it. Zero means it rests until filled or cancelled.
    pub expiry: i64,
}

/// One fill. The seat indices are for the caller's private bookkeeping only; the
/// public tape carries the rest (RULES 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    pub fill_seq: u64,
    pub price: u64,
    pub size: u64,
    pub taker_side: Side,
    pub maker_receipt: [u8; 8],
    pub taker_receipt: [u8; 8],
    pub maker_seat: u32,
    pub taker_seat: u32,
    /// The maker order's sequence and flags, for the exits that ride on it.
    pub maker_sequence: u64,
    pub maker_flags: u8,
}

impl Fill {
    const EMPTY: Fill = Fill {
        fill_seq: 0,
        price: 0,
        size: 0,
        taker_side: Side::Bid,
        maker_receipt: [0; 8],
        taker_receipt: [0; 8],
        maker_seat: 0,
        taker_seat: 0,
        maker_sequence: 0,
        maker_flags: 0,
    };
}

/// The fills of one `place_order`, in execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fills {
    len: usize,
    items: [Fill; MAX_FILLS],
}

impl Default for Fills {
    fn default() -> Self {
        Fills::new()
    }
}

impl Fills {
    pub const fn new() -> Self {
        Fills {
            len: 0,
            items: [Fill::EMPTY; MAX_FILLS],
        }
    }

    pub fn as_slice(&self) -> &[Fill] {
        self.items.get(..self.len).unwrap_or(&[])
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, fill: Fill) -> EngineResult<()> {
        let slot = self
            .items
            .get_mut(self.len)
            .ok_or(EngineError::StepLimitTooLarge)?;
        *slot = fill;
        self.len = self.len.checked_add(1).ok_or(EngineError::MathOverflow)?;
        Ok(())
    }
}

/// How an accepted order ended. The numeric codes are stable.
///
/// RULES 3: whatever depends on the contents of the book is reported here and never as
/// an error, because errors are public and the book is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaceStatus {
    /// The whole size was filled.
    Filled = 1,
    /// A remainder, or the whole order, rests on the book. On a full side it evicted
    /// a dead or the worst resting order to do so (RULES 3.8).
    Rested = 2,
    /// RULES 2: nothing rests by the order's type or flag; what did not match was
    /// cancelled. Covers an order that matched nothing at all.
    RemainderCancelled = 3,
    /// RULES 4: the step limit was reached while the order could still match.
    RemainderCancelledStepLimit = 4,
    /// RULES 3.8: the remainder would rest but that side of the book is full, holds no
    /// dead order (expired, or its owner may not make there), and its price is no
    /// better than the side's worst resting order.
    RemainderCancelledBookFull = 5,
    /// RULES 3.7: a post-only order that would match. Nothing at all was changed.
    RefusedPostOnlyWouldMatch = 6,
    /// RULES 4 and 6: the next fill would have left the taker with negative equity or,
    /// growing its position, below initial margin. Matching stopped there.
    RemainderCancelledFillCheck = 7,
    /// Under a stop, the order had walked past its walk budget of resting orders it could
    /// not fill without growing their makers (`MAX_SKIPS`), and the next crossing order was
    /// one more. An order a fire places removes such orders instead and never ends here.
    RemainderCancelledWalkLimit = 9,
}

impl PlaceStatus {
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Everything a trader's private record of the order needs, since a trader can read
/// neither logs nor return data. `filled + rested + cancelled` equals the size asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceOutcome {
    pub status: PlaceStatus,
    pub filled: u64,
    /// Sum of `fill_price * fill_size` over this order's fills, in quote atoms.
    pub filled_notional: u64,
    pub rested: u64,
    pub cancelled: u64,
    pub fee_paid: u64,
    /// The sequence number to cancel the resting remainder by. `None` if nothing rests.
    pub resting_order_seq: Option<u64>,
    /// RULES 4: the step limit, or under a stop the walk budget, was reached while the
    /// order could still match.
    pub truncated: bool,
}

/// RULES 10: the first 8 bytes of `sha256(secret || fill sequence LE || role byte)`.
pub fn receipt(hash: Sha256, secret: &[u8; 16], fill_seq: u64, role: u8) -> [u8; 8] {
    let sequence = fill_seq.to_le_bytes();
    let role = [role];
    let mut input = [0u8; RECEIPT_INPUT_LEN];
    let parts = secret.iter().chain(sequence.iter()).chain(role.iter());
    for (target, source) in input.iter_mut().zip(parts) {
        *target = *source;
    }
    let digest = hash(&input);
    let mut receipt = [0u8; 8];
    for (target, source) in receipt.iter_mut().zip(digest.iter()) {
        *target = *source;
    }
    receipt
}

struct Matching<'a> {
    params: &'a MarketParams,
    kind: MarketKind,
    market: usize,
    funding_index: i64,
    taker: u32,
    taker_side: Side,
    /// RULES 9a: the USDC guard passes. While it does not, no fill grows a position.
    quote_ok: bool,
}

#[derive(Clone, Copy)]
struct PartialFill {
    position: usize,
    remaining: u64,
    locked: u64,
}

/// The resting orders a stopped match walked past and leaves on the book. Matching meets
/// the maker side's orders best first, so the order met at depth `k` (the `k`-th from 0,
/// a step or a skip) sat at `len - 1 - k`. Bit `k` of `kept` says that order stays on the
/// book, and bit `k` of `filled` that it was filled, which for a kept order filled it to
/// its maker's flat. A call meets at most `MAX_FILLS` orders in steps and `MAX_SKIPS` in
/// skips, so 128 bits hold every depth.
#[derive(Clone, Copy, Default)]
pub(crate) struct Passed {
    kept: u128,
    filled: u128,
}

const _: () = assert!(MAX_FILLS + MAX_SKIPS <= u128::BITS as usize);

fn depth_bit(depth: u32) -> EngineResult<u128> {
    1u128.checked_shl(depth).ok_or(EngineError::InvariantBroken)
}

impl Passed {
    pub(crate) fn keep(&mut self, depth: u32) -> EngineResult<()> {
        self.kept |= depth_bit(depth)?;
        Ok(())
    }

    fn fill(&mut self, depth: u32) -> EngineResult<()> {
        self.filled |= depth_bit(depth)?;
        Ok(())
    }

    fn unkeep(&mut self, depths: u128) {
        self.kept &= !depths;
    }

    fn count(&self) -> EngineResult<usize> {
        index(self.kept.count_ones())
    }

    /// Moves the kept orders down to sit just above the `unreached` orders the match never
    /// met, in their order on the side, each less the fill its step made. A kept order's
    /// position is at or above `unreached` and above the one written before it, so none
    /// is overwritten before it is moved. Only a perp order is ever filled and kept, and a
    /// perp order locks nothing, so its lock stays as it is. It runs after the seats are
    /// committed, so an order or a fill it cannot find is a broken invariant that fails
    /// the call, never one it passes over.
    pub(crate) fn restore(
        &self,
        orders: &mut [Order],
        len: usize,
        unreached: usize,
        fills: &[Fill],
    ) -> EngineResult<()> {
        let mut to = unreached;
        let mut left = self.kept;
        while let Some(depth) = (u128::BITS - 1).checked_sub(left.leading_zeros()) {
            let bit = depth_bit(depth)?;
            left &= !bit;
            let at = len
                .checked_sub(1)
                .and_then(|last| last.checked_sub(index(depth).ok()?))
                .ok_or(EngineError::InvariantBroken)?;
            let mut order = *orders.get(at).ok_or(EngineError::InvariantBroken)?;
            if self.filled & bit != 0 {
                let earlier_fills = self.filled & bit.wrapping_sub(1);
                let fill = fills
                    .get(index(earlier_fills.count_ones())?)
                    .ok_or(EngineError::InvariantBroken)?;
                order.remaining = order
                    .remaining
                    .checked_sub(fill.size)
                    .ok_or(EngineError::InvariantBroken)?;
            }
            *orders.get_mut(to).ok_or(EngineError::InvariantBroken)? = order;
            to = to.checked_add(1).ok_or(EngineError::InvariantBroken)?;
        }
        Ok(())
    }
}

/// How a resting remainder finds room on its own side.
#[derive(Clone, Copy)]
enum Room {
    /// The side holds `len` orders and has room for one more.
    Free { len: usize },
    /// RULES 3.8: the side is full and the rest takes the place of the order at
    /// `evicted`.
    Evicts { evicted: usize },
}

struct PlacePlan {
    outcome: PlaceOutcome,
    maker_side: Side,
    maker_len: usize,
    /// The maker side's orders once the call ends: the ones matching never reached, then
    /// the ones it passed.
    maker_count: u32,
    partial: Option<PartialFill>,
    passed: Passed,
    room: Room,
    own_count: u32,
    rest: Option<(usize, Order)>,
    next_order_seq: u64,
    next_fill_seq: u64,
    traded_premium: i64,
    traded_size: u64,
    open_interest: u64,
}

/// What planning decided: a refusal that changes nothing, or the plan to apply. It lives
/// on the stack for one call, and the engine has no allocator to box the plan in.
#[allow(clippy::large_enum_variant)]
enum Planned {
    Refused(PlaceOutcome),
    Accepted(PlacePlan),
}

impl PlacePlan {
    /// Writes the plan into the book once the seats are committed. Every count and
    /// position it reads was made by the plan, so one it cannot use is a broken invariant
    /// that fails the call.
    fn apply(&self, market: &mut MarketMut<'_>, fills: &[Fill]) -> EngineResult<()> {
        let (makers, maker_count) = market.side_mut(self.maker_side);
        let kept = index(self.maker_count)?;
        let unreached = kept
            .checked_sub(self.passed.count()?)
            .ok_or(EngineError::InvariantBroken)?;
        self.passed
            .restore(makers, self.maker_len, unreached, fills)?;
        truncate(makers, self.maker_len, kept);
        if let Some(partial) = self.partial {
            let order = makers
                .get_mut(partial.position)
                .ok_or(EngineError::InvariantBroken)?;
            order.remaining = partial.remaining;
            order.locked = partial.locked;
        }
        *maker_count = self.maker_count;
        let (own, own_count) = market.side_mut(self.maker_side.opposite());
        if let Some((position, order)) = self.rest {
            match self.room {
                Room::Free { len } => insert_at(own, len, position, order),
                Room::Evicts { evicted } => replace_at(own, evicted, position, order),
            }
        }
        *own_count = self.own_count;
        market.book.next_order_seq = self.next_order_seq;
        market.book.next_fill_seq = self.next_fill_seq;
        market.book.traded_premium = self.traded_premium;
        market.book.traded_size = self.traded_size;
        market.book.open_interest = self.open_interest;
        Ok(())
    }
}

/// RULES 7: what one fill adds to the premium sum, `size * clamp(price - mark, -c, +c)`
/// with `c = price * funding_cap_bps / 10000` rounded down and `mark` the mark the fill
/// was made at.
fn fill_premium(params: &MarketParams, price: u64, mark: u64, size: u64) -> Option<i128> {
    let bound = i128::from(price)
        .checked_mul(i128::from(params.funding_cap_bps))?
        .checked_div(BPS_DENOMINATOR_SIGNED)?;
    let gap = i128::from(price)
        .checked_sub(i128::from(mark))?
        .clamp(bound.checked_neg()?, bound);
    gap.checked_mul(i128::from(size))
}

fn taker_fee(params: &MarketParams, price: u64, size: u64) -> EngineResult<u128> {
    bps_ceil(notional(price, size)?, params.taker_fee_bps)
}

/// A seat's fee-receiving balance as it will be once a share of a fee is credited.
/// Spot fees are quote tokens, perp fees are collateral.
#[derive(Clone, Copy)]
enum FeeBalance {
    Tokens(TokenBalance),
    Collateral(i64),
}

/// RULES 5: the insurance seat pays only from collateral, so it takes no share of a
/// spot fee, which is a token balance.
fn insurance_fee_share_bps(params: &MarketParams, kind: MarketKind) -> u16 {
    match kind {
        MarketKind::Spot => 0,
        MarketKind::Perp => params.fee_insurance_share_bps,
    }
}

/// RULES 5: of each taker fee, the insurance share goes to the insurance seat, rounded
/// down, and the fee seat gets the rest, so the two always add up to the fee.
fn split_fee(params: &MarketParams, kind: MarketKind, fee: u128) -> EngineResult<(u128, u128)> {
    let to_insurance = fee
        .checked_mul(u128::from(insurance_fee_share_bps(params, kind)))
        .and_then(|scaled| scaled.checked_div(BPS_DENOMINATOR))
        .ok_or(EngineError::MathOverflow)?;
    let to_fee_seat = fee
        .checked_sub(to_insurance)
        .ok_or(EngineError::InvariantBroken)?;
    Ok((to_fee_seat, to_insurance))
}

fn fee_balance_after(seat: &Seat, ctx: &Matching<'_>, amount: u128) -> EngineResult<FeeBalance> {
    match ctx.kind {
        MarketKind::Spot => {
            let mut balance = *seat.token(ctx.params.quote_token)?;
            credit_token(&mut balance, amount)?;
            Ok(FeeBalance::Tokens(balance))
        }
        MarketKind::Perp => {
            let mut collateral = seat.collateral;
            credit_signed(&mut collateral, signed(amount)?)?;
            Ok(FeeBalance::Collateral(collateral))
        }
    }
}

fn store_fee_balance(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    seat: u32,
    balance: FeeBalance,
) -> EngineResult<()> {
    let seat = tx.seat_mut(seat)?;
    match balance {
        FeeBalance::Tokens(tokens) => *seat.token_mut(ctx.params.quote_token)? = tokens,
        FeeBalance::Collateral(collateral) => seat.collateral = collateral,
    }
    Ok(())
}

/// RULES 5, seller side as maker: `locked` base falls by the filled lots and quote
/// `available` rises by `fill_price * fill_size`.
/// RULES 5, buyer side as maker: `locked` quote falls by the amount reserved for the
/// filled size, the buyer pays the fill notional, the difference returns to `available`
/// and base `available` rises by the filled lots. Makers pay no fee.
fn settle_spot_maker(
    wide: &mut Wide,
    ctx: &Matching<'_>,
    maker: &Order,
    size: u64,
) -> EngineResult<u64> {
    let seat = &mut wide.seat;
    let params = ctx.params;
    let paid = notional(maker.price, size)?;
    let lots = base_atoms(size, params.base_lot)?;
    let locked_after = match ctx.taker_side {
        Side::Bid => {
            debit(
                &mut seat.token_mut(params.base_token)?.locked,
                lots,
                EngineError::InvariantBroken,
            )?;
            credit_token(seat.token_mut(params.quote_token)?, paid)?;
            0
        }
        Side::Ask => {
            let left = maker
                .remaining
                .checked_sub(size)
                .ok_or(EngineError::InvariantBroken)?;
            let after_payment = u128::from(maker.locked)
                .checked_sub(paid)
                .ok_or(EngineError::InvariantBroken)?;
            let locked_after =
                after_payment.min(bid_lock(maker.price, left, params.taker_fee_bps)?);
            let leaves_lock = u128::from(maker.locked)
                .checked_sub(locked_after)
                .ok_or(EngineError::InvariantBroken)?;
            let returned = after_payment
                .checked_sub(locked_after)
                .ok_or(EngineError::InvariantBroken)?;
            let quote = seat.token_mut(params.quote_token)?;
            debit(&mut quote.locked, leaves_lock, EngineError::InvariantBroken)?;
            credit(&mut quote.available, returned)?;
            credit_token(seat.token_mut(params.base_token)?, lots)?;
            u64_from(locked_after)?
        }
    };
    if size == maker.remaining {
        close_order_slot(wide, ctx.market)?;
    }
    Ok(locked_after)
}

/// RULES 5, taker side. A buyer pays the fill notional plus the fee from `available`,
/// so any price improvement never leaves it. A seller receives the notional and then
/// pays the fee from it.
fn settle_spot_taker(
    seat: &mut Seat,
    ctx: &Matching<'_>,
    price: u64,
    size: u64,
    fee: u128,
) -> EngineResult<()> {
    let params = ctx.params;
    let paid = notional(price, size)?;
    let lots = base_atoms(size, params.base_lot)?;
    match ctx.taker_side {
        Side::Bid => {
            let cost = paid.checked_add(fee).ok_or(EngineError::MathOverflow)?;
            debit(
                &mut seat.token_mut(params.quote_token)?.available,
                cost,
                EngineError::InsufficientBalance,
            )?;
            credit_token(seat.token_mut(params.base_token)?, lots)
        }
        Side::Ask => {
            debit(
                &mut seat.token_mut(params.base_token)?.available,
                lots,
                EngineError::InsufficientBalance,
            )?;
            let net = paid.checked_sub(fee).ok_or(EngineError::MathOverflow)?;
            credit_token(seat.token_mut(params.quote_token)?, net)
        }
    }
}

/// RULES 6 and 7: the maker's funding is settled, then its side of the fill applied.
fn settle_perp_maker(
    seat: &mut Wide,
    ctx: &Matching<'_>,
    maker: &Order,
    size: u64,
) -> EngineResult<()> {
    let maker_side = ctx.taker_side.opposite();
    settle_slot(seat.slot_mut(ctx.market)?, ctx.funding_index)?;
    apply_trade(
        seat,
        ctx.market,
        signed_lots(maker_side, size)?,
        maker.price,
    )?;
    if maker.is_shared() {
        return end_shared_order(seat, ctx.market);
    }
    let slot = seat.slot_mut(ctx.market)?;
    let open_lots = match maker_side {
        Side::Bid => &mut slot.open_bid_lots,
        Side::Ask => &mut slot.open_ask_lots,
    };
    *open_lots = open_lots
        .checked_sub(size)
        .ok_or(EngineError::InvariantBroken)?;
    if size == maker.remaining {
        close_order_slot(seat, ctx.market)?;
    }
    Ok(())
}

/// RULES 6: the taker's fee is taken from collateral, or from the market's bucket when
/// the market is held in isolated margin.
fn settle_perp_taker(
    seat: &mut Wide,
    ctx: &Matching<'_>,
    price: u64,
    size: u64,
    fee: u128,
) -> EngineResult<()> {
    apply_trade(seat, ctx.market, signed_lots(ctx.taker_side, size)?, price)?;
    credit_signed(seat.cash_mut(ctx.market)?, sub(0, signed(fee)?)?)
}

/// Which margin a side must still meet after a fill that grows its position.
#[derive(Clone, Copy)]
enum FillRole {
    Maker,
    Taker,
    /// The maker of a shared-budget order: initial margin after every fill, with no
    /// midpoint and no not-riskier escape.
    SharedMaker,
}

/// RULES 6, "Fill checks", with the fill already applied to `after` and everything
/// valued at the current mark, fresh or not. Equity must never be negative. A fill that
/// grows the position needs equity of at least initial margin for the taker and at
/// least the midpoint of initial and maintenance margin for the maker, and must not
/// leave the position above the market's `position_cap`, and fails outright while the
/// USDC guard does not pass (RULES 9a). A fill that does not grow it passes if initial
/// margin holds afterwards, or else if it leaves the account no riskier than it found
/// it.
fn passes_fill_check(
    before: &Wide,
    after: &Wide,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    role: FillRole,
) -> EngineResult<bool> {
    if ctx.kind == MarketKind::Spot {
        return Ok(true);
    }
    let base_after = after.slot(ctx.market)?.base;
    let grows = fill_grows_position(before.slot(ctx.market)?.base, base_after);
    if grows && (!ctx.quote_ok || base_after.unsigned_abs() > ctx.params.position_cap) {
        return Ok(false);
    }
    let equity = equity_of(after, risk)?;
    if equity < 0 {
        return Ok(false);
    }
    let equity_times_bps = mul(equity, BPS_DENOMINATOR_SIGNED)?;
    let initial = margin_times_bps(after, risk, MarginKind::Initial, None)?;
    if matches!(role, FillRole::SharedMaker) {
        return Ok(equity_times_bps >= initial);
    }
    let maintenance = margin_times_bps(after, risk, MarginKind::Maintenance, None)?;
    if grows {
        return match role {
            FillRole::Taker | FillRole::SharedMaker => Ok(equity_times_bps >= initial),
            FillRole::Maker => {
                Ok(mul(equity_times_bps, MIDPOINT_DIVISOR)? >= add(initial, maintenance)?)
            }
        };
    }
    if equity_times_bps >= initial {
        return Ok(true);
    }
    let maintenance_before = margin_times_bps(before, risk, MarginKind::Maintenance, None)?;
    not_riskier(
        equity_of(before, risk)?,
        maintenance_before,
        equity,
        maintenance,
    )
}

fn long_lots(seat: &Wide, market: usize) -> EngineResult<i128> {
    Ok(i128::from(seat.slot(market)?.base.max(0)))
}

/// RULES 6: total long size after a fill that changes each side's long lots by
/// `long_changes`, or `None` when the fill would raise it above the market's cap.
fn open_interest_after(
    ctx: &Matching<'_>,
    open_interest: u64,
    long_changes: [i128; 2],
) -> EngineResult<Option<u64>> {
    if ctx.kind == MarketKind::Spot {
        return Ok(Some(open_interest));
    }
    let mut total = i128::from(open_interest);
    for change in long_changes {
        total = add(total, change)?;
    }
    let total = u64::try_from(total).map_err(|_| EngineError::InvariantBroken)?;
    let raised_above_cap = total > open_interest && total > ctx.params.open_interest_cap;
    Ok((!raised_above_cap).then_some(total))
}

/// What became of one proposed fill.
enum FillVerdict {
    Filled {
        fee: u128,
        maker_locked_after: u64,
        open_interest_after: u64,
    },
    /// RULES 4: the resting order fails its check, or cannot take the fill at all.
    MakerFails,
    /// RULES 4: the taker fails its check, or cannot take the fill at all.
    TakerFails,
}

/// One side of a proposed fill: `after` becomes a copy of the side's seat with the fill
/// applied by `settle`. `None` when the side cannot take the fill or fails its check;
/// otherwise what `settle` reports and the change in the side's long lots on the market.
/// Kept out of `try_fill` so that each side's two copies live in a frame of their own.
#[inline(never)]
fn checked_side(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    seat: u32,
    role: FillRole,
    after: &mut Wide,
    settle: impl FnOnce(&mut Wide) -> EngineResult<u64>,
) -> EngineResult<Option<(u64, i128)>> {
    let mut before = tx.wide(seat)?;
    before.focus(ctx.market)?;
    *after = before;
    let passes = settle(after).and_then(|reported| {
        passes_fill_check(&before, after, ctx, risk, role).map(|passes| passes.then_some(reported))
    });
    let Ok(Some(reported)) = passes else {
        return Ok(None);
    };
    let long_change = match ctx.kind {
        MarketKind::Spot => 0,
        MarketKind::Perp => sub(
            long_lots(after, ctx.market)?,
            long_lots(&before, ctx.market)?,
        )?,
    };
    Ok(Some((reported, long_change)))
}

/// The order's budget ended with the orders it met and held back (`holds_back`) still held
/// back, at the depths set in `held_back`: each is removed now, as an expired order is, the
/// open lots back to its maker. The order met at depth `k` sat at `len - 1 - k` of
/// `makers`.
#[inline(never)]
fn remove_held_back(
    tx: &mut Tx<'_, '_, '_, '_>,
    params: &MarketParams,
    maker_side: Side,
    makers: &[Order],
    passed: &mut Passed,
    held_back: u128,
) -> EngineResult<()> {
    let mut left = held_back;
    while left != 0 {
        let depth = left.trailing_zeros();
        left &= !depth_bit(depth)?;
        let maker = makers
            .len()
            .checked_sub(1)
            .and_then(|last| last.checked_sub(index(depth).ok()?))
            .and_then(|at| makers.get(at))
            .ok_or(EngineError::InvariantBroken)?;
        tx.update(maker.seat, |seat| {
            release_order(seat, params, maker_side, maker)
        })?;
    }
    passed.unkeep(held_back);
    Ok(())
}

/// Applies one fill to copies of both seats, checks them (RULES 6), and only then
/// writes anything. A side that cannot take the fill for any reason, an arithmetic
/// limit included, is a verdict and never an error, because the reason lies in the
/// book or in another trader's seat (RULES 3).
#[inline(never)]
fn try_fill(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    maker: &Order,
    size: u64,
    open_interest: u64,
) -> EngineResult<FillVerdict> {
    let Ok(fee) = taker_fee(ctx.params, maker.price, size) else {
        return Ok(FillVerdict::TakerFails);
    };
    let (to_fee_seat, to_insurance) = split_fee(ctx.params, ctx.kind, fee)?;

    let mut maker_after = Wide::inline(Seat::zeroed());
    let maker_role = if maker.is_shared() {
        FillRole::SharedMaker
    } else {
        FillRole::Maker
    };
    let maker_side = checked_side(
        tx,
        ctx,
        risk,
        maker.seat,
        maker_role,
        &mut maker_after,
        |wide| match ctx.kind {
            MarketKind::Spot => settle_spot_maker(wide, ctx, maker, size),
            MarketKind::Perp => settle_perp_maker(wide, ctx, maker, size).map(|()| 0),
        },
    )?;
    let Some((maker_locked_after, maker_long_change)) = maker_side else {
        return Ok(FillVerdict::MakerFails);
    };

    let mut taker_after = Wide::inline(Seat::zeroed());
    let taker_side = checked_side(
        tx,
        ctx,
        risk,
        ctx.taker,
        FillRole::Taker,
        &mut taker_after,
        |wide| {
            match ctx.kind {
                MarketKind::Spot => settle_spot_taker(&mut wide.seat, ctx, maker.price, size, fee),
                MarketKind::Perp => settle_perp_taker(wide, ctx, maker.price, size, fee),
            }
            .map(|()| 0)
        },
    )?;
    let Some((_, taker_long_change)) = taker_side else {
        return Ok(FillVerdict::TakerFails);
    };
    let Some(open_interest_after) =
        open_interest_after(ctx, open_interest, [maker_long_change, taker_long_change])?
    else {
        return Ok(FillVerdict::TakerFails);
    };

    let fee_seat_after = match to_fee_seat {
        0 => None,
        amount => Some(fee_balance_after(tx.seat(FEE_SEAT)?, ctx, amount)),
    };
    let insurance_after = match to_insurance {
        0 => None,
        amount => Some(fee_balance_after(tx.seat(INSURANCE_SEAT)?, ctx, amount)),
    };
    if matches!(fee_seat_after, Some(Err(_))) || matches!(insurance_after, Some(Err(_))) {
        return Ok(FillVerdict::TakerFails);
    }
    if let Some(Ok(balance)) = fee_seat_after {
        store_fee_balance(tx, ctx, FEE_SEAT, balance)?;
    }
    if let Some(Ok(balance)) = insurance_after {
        store_fee_balance(tx, ctx, INSURANCE_SEAT, balance)?;
    }
    tx.put(maker.seat, &maker_after)?;
    tx.put(ctx.taker, &taker_after)?;
    Ok(FillVerdict::Filled {
        fee,
        maker_locked_after,
        open_interest_after,
    })
}

/// RULES 5 charges the fee per fill, rounded up, so `n` fills can cost up to `n` atoms
/// more than the single rounding inside the lock. A bid that can take must hold that
/// many atoms on top of its lock. Otherwise a shortfall would surface only when the
/// book happened to supply the fills, and an error would then reveal the book (RULES 3).
/// With a zero fee nothing is rounded and nothing extra is needed.
fn fee_rounding_headroom(params: &MarketParams, order: &NewOrder, max_steps: u32) -> u128 {
    if params.taker_fee_bps == 0 || order.order_type == OrderType::PostOnly {
        0
    } else {
        u128::from(max_steps)
    }
}

/// RULES 3.6, spot: the trader's available balance covers the lock.
fn accept_spot(
    tx: &Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    order: &NewOrder,
    max_steps: u32,
) -> EngineResult<()> {
    let params = ctx.params;
    let seat = tx.seat(ctx.taker)?;
    let (available, needed) = match order.side {
        Side::Bid => (
            seat.token(params.quote_token)?.available,
            bid_lock(order.price, order.size, params.taker_fee_bps)?
                .checked_add(fee_rounding_headroom(params, order, max_steps))
                .ok_or(EngineError::MathOverflow)?,
        ),
        Side::Ask => (
            seat.token(params.base_token)?.available,
            base_atoms(order.size, params.base_lot)?,
        ),
    };
    if u128::from(available) >= needed {
        Ok(())
    } else {
        Err(EngineError::InsufficientBalance)
    }
}

/// RULES 3.6, perps: the margin check on everything the market's margin pool holds (the
/// cross account, or the market's own isolated bucket), with `pending` counted the way it
/// could weigh most. RULES 9: needs a fresh feed on this market and on every market where
/// that pool holds a position, and no other pool's market is read.
fn require_initial_margin(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    pending: &PendingOrder,
    now: i64,
) -> EngineResult<()> {
    if !risk.priced(ctx.market)?.is_fresh(now) {
        return Err(EngineError::StalePrice);
    }
    let meets = tx.update(ctx.taker, |seat| {
        seat.focus(ctx.market)?;
        require_fresh_positions(seat, risk, now)?;
        settle_in_focus(seat, risk)?;
        meets_initial_margin(seat, risk, Some(pending))
    })?;
    if meets {
        Ok(())
    } else {
        Err(EngineError::InsufficientMargin)
    }
}

/// RULES 2: a reduce-only order may only shrink the position, and its size is capped
/// to the position at placement. Returns the capped size.
///
/// RULES 9 lets it through on a stale feed and without a margin check, but only while
/// it cannot raise the worst-case size. It can when the seat has resting orders on the
/// same side: once the position is gone they stand alone. That case is judged as if the
/// order filled in full, so the verdict never depends on the book (RULES 3). A seat
/// that cannot be valued, because it holds something on a dislocated market, is refused
/// here rather than by the fill checks.
fn accept_reduce_only(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    order: &NewOrder,
    now: i64,
) -> EngineResult<u64> {
    let mut valued = tx.wide(ctx.taker)?;
    valued.focus(ctx.market)?;
    require_valued(&valued, risk)?;
    let slot = tx.update(ctx.taker, |seat| {
        if seat.holds_slot(ctx.market)? {
            settle_slot(seat.slot_mut(ctx.market)?, ctx.funding_index)?;
        }
        Ok(*seat.slot(ctx.market)?)
    })?;
    if !shrinks(order.side, slot.base) {
        return Err(EngineError::ReduceOnlyWouldIncrease);
    }
    let size = order.size.min(slot.base.unsigned_abs());
    let filled_in_full = PendingOrder {
        market: ctx.market,
        resting: None,
        base_change: signed_lots(order.side, size)?,
        fee: taker_fee(ctx.params, order.price, size)?,
    };
    let grows = worst_case_lots(&slot, Some(&filled_in_full))? > worst_case_lots(&slot, None)?;
    if grows {
        require_initial_margin(tx, ctx, risk, &filled_in_full, now)?;
    }
    Ok(size)
}

/// RULES 3.6, perps: counting the order as resting in full and reserving its taker
/// fee, equity is at least initial margin. Then the order's size, the open orders on
/// its side and the position if it is on that side are at most the market's
/// `position_cap` together. A position on the other side does not offset them, so no
/// later close leaves an open order that the cap would stop from filling.
fn accept_perp(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    risk: &Risk<'_>,
    order: &NewOrder,
    now: i64,
) -> EngineResult<()> {
    tx.update(ctx.taker, |seat| {
        settle_slot(seat.slot_mut(ctx.market)?, ctx.funding_index)
    })?;
    let resting_in_full = PendingOrder {
        market: ctx.market,
        resting: Some((order.side, order.size)),
        base_change: 0,
        fee: taker_fee(ctx.params, order.price, order.size)?,
    };
    require_initial_margin(tx, ctx, risk, &resting_in_full, now)?;
    let slot = *tx.wide(ctx.taker)?.slot(ctx.market)?;
    let base = i128::from(slot.base);
    let (on_side, open_on_side) = match order.side {
        Side::Bid => (base.max(0), slot.open_bid_lots),
        Side::Ask => (sub(0, base)?.max(0), slot.open_ask_lots),
    };
    let reach = add(
        add(on_side, i128::from(open_on_side))?,
        i128::from(order.size),
    )?;
    if reach > i128::from(ctx.params.position_cap) {
        return Err(EngineError::PositionCapExceeded);
    }
    Ok(())
}

/// RULES 5: a resting spot order locks what it could spend. A resting perp order
/// counts its lots toward worst-case size.
fn rest_on_seat(
    tx: &mut Tx<'_, '_, '_, '_>,
    ctx: &Matching<'_>,
    price: u64,
    size: u64,
) -> EngineResult<u64> {
    tx.claim_slot(ctx.taker, ctx.market, false)?;
    tx.update(ctx.taker, |wide| rest_on_wide(wide, ctx, price, size))
}

fn rest_on_wide(wide: &mut Wide, ctx: &Matching<'_>, price: u64, size: u64) -> EngineResult<u64> {
    let params = ctx.params;
    let seat = &mut wide.seat;
    let mut order_lock = 0u64;
    match (ctx.kind, ctx.taker_side) {
        (MarketKind::Spot, Side::Bid) => {
            let amount = bid_lock(price, size, params.taker_fee_bps)?;
            let quote = seat.token_mut(params.quote_token)?;
            debit(
                &mut quote.available,
                amount,
                EngineError::InsufficientBalance,
            )?;
            credit(&mut quote.locked, amount)?;
            order_lock = u64_from(amount)?;
        }
        (MarketKind::Spot, Side::Ask) => {
            let amount = base_atoms(size, params.base_lot)?;
            let base = seat.token_mut(params.base_token)?;
            debit(
                &mut base.available,
                amount,
                EngineError::InsufficientBalance,
            )?;
            credit(&mut base.locked, amount)?;
        }
        (MarketKind::Perp, side) => {
            let slot = wide.slot_mut(ctx.market)?;
            let open_lots = match side {
                Side::Bid => &mut slot.open_bid_lots,
                Side::Ask => &mut slot.open_ask_lots,
            };
            *open_lots = open_lots
                .checked_add(size)
                .ok_or(EngineError::MathOverflow)?;
        }
    }
    let open = wide.open_order_count_mut(ctx.market)?;
    *open = open.checked_add(1).ok_or(EngineError::MathOverflow)?;
    Ok(order_lock)
}

/// RULES 3.1a: the sender's access lists, read with the market's public switches and
/// the order's own type and flag, never the book. A reduce-only order passes whatever
/// the lists say.
fn check_access(params: &MarketParams, seat: &Seat, order: &NewOrder) -> EngineResult<()> {
    if order.reduce_only {
        return Ok(());
    }
    if seat.is_blocked() {
        return Err(EngineError::SeatBlocked);
    }
    if order.order_type.rests() && !seat.may_make(params) {
        return Err(EngineError::MakerNotListed);
    }
    if order.order_type != OrderType::PostOnly && !seat.may_take(params) {
        return Err(EngineError::TakerNotListed);
    }
    Ok(())
}

/// Whether a reduce-only order covers the seat's whole position on `market`, from the
/// side that closes it.
fn closes_position(seat: &Wide, market: usize, order: &NewOrder) -> EngineResult<bool> {
    if !order.reduce_only {
        return Ok(false);
    }
    let base = seat.slot(market)?.base;
    Ok(shrinks(order.side, base) && order.size >= base.unsigned_abs())
}

/// Whether an order on `side` is on the side that shrinks a position of `base` lots.
fn shrinks(side: Side, base: i64) -> bool {
    match side {
        Side::Ask => base > 0,
        Side::Bid => base < 0,
    }
}

/// The most lots trading on `side` can take a position of `base` lots toward zero without
/// passing it: none when any trade on `side` grows the position.
fn toward_flat(side: Side, base: i64) -> u64 {
    if shrinks(side, base) {
        base.unsigned_abs()
    } else {
        0
    }
}

/// RULES 3.4: the price `order`'s notional is judged at under `minimum`, or `None` when
/// the rule lets it through at any size.
fn minimum_price(
    minimum: MinimumNotional,
    market: &MarketMut<'_>,
    seat: &Wide,
    order: &NewOrder,
) -> EngineResult<Option<u64>> {
    let market_id = usize::from(market.params.market_id);
    match minimum {
        MinimumNotional::EveryOrderAtItsPrice => Ok(Some(order.price)),
        MinimumNotional::ClosingExempt if closes_position(seat, market_id, order)? => Ok(None),
        MinimumNotional::ClosingExempt if order.order_type == OrderType::Market => {
            match market.price.price {
                0 => Err(EngineError::PriceUnavailable),
                mark => Ok(Some(mark)),
            }
        }
        MinimumNotional::ClosingExempt => Ok(Some(order.price)),
    }
}

/// RULES 3.1 to 3.5, in order.
fn check_acceptance(
    market: &MarketMut<'_>,
    env: &Env<'_>,
    kind: MarketKind,
    seat: &Wide,
    order: &NewOrder,
    minimum: MinimumNotional,
) -> EngineResult<()> {
    let params = &*market.params;
    if env.exchange_paused {
        return Err(EngineError::ExchangePaused);
    }
    if params.status == STATUS_PAUSED {
        return Err(EngineError::MarketPaused);
    }
    let unusable_flags =
        order.reduce_only && (kind == MarketKind::Spot || order.order_type == OrderType::PostOnly);
    if unusable_flags {
        return Err(EngineError::InvalidOrderFlags);
    }
    if params.status == STATUS_REDUCE_ONLY && !order.reduce_only {
        return Err(EngineError::MarketReduceOnly);
    }
    if params.oracle_health == ORACLE_DISLOCATED {
        return Err(EngineError::OracleDislocated);
    }
    if kind == MarketKind::Perp && !env.quote_ok && !order.reduce_only {
        return Err(EngineError::QuoteGuardTripped);
    }
    check_access(params, &seat.seat, order)?;
    if order.size == 0 || order.size < params.min_size {
        return Err(EngineError::SizeTooSmall);
    }
    let on_tick = order.price > 0 && order.price.checked_rem(params.tick) == Some(0);
    if !on_tick {
        return Err(EngineError::PriceOffTick);
    }
    if let Some(price) = minimum_price(minimum, market, seat, order)? {
        if notional(price, order.size)? < u128::from(params.min_notional) {
            return Err(EngineError::NotionalTooSmall);
        }
    }
    let already_expired = order.expiry != 0 && env.now > order.expiry;
    if already_expired {
        return Err(EngineError::OrderExpired);
    }
    let mark = market.price.price;
    if mark == 0 {
        return Err(EngineError::PriceUnavailable);
    }
    let outside_bands = breaches_crossing_band(order.side, order.price, mark, params.band_bps)?
        || breaches_outer_band(order.price, mark)?;
    if outside_bands {
        return Err(EngineError::PriceOutsideBand);
    }
    let fresh = is_fresh(market.price.publish_time, params.max_price_age, env.now);
    if !order.reduce_only && !fresh {
        return Err(EngineError::StalePrice);
    }
    let may_rest = order.order_type.rests() && !order.reduce_only;
    let open_orders = seat.open_order_count(usize::from(params.market_id))?;
    if may_rest && u16::from(open_orders) >= params.max_open_orders {
        return Err(EngineError::TooManyOpenOrders);
    }
    Ok(())
}

/// Takes `order` off `side` of its seat, as `release_order` does, in one edit of the
/// seat. Never inlined: each release `plan_place` makes would otherwise keep a copy of
/// the seat in its frame, which then passes the 4 KB the program runs in.
#[inline(never)]
fn release_on_seat(
    tx: &mut Tx<'_, '_, '_, '_>,
    params: &MarketParams,
    side: Side,
    order: &Order,
) -> EngineResult<()> {
    tx.update(order.seat, |seat| release_order(seat, params, side, order))
}

/// The base of `seat`'s position on `market`. Never inlined, as `release_on_seat`: each
/// read `plan_place` makes would otherwise keep a copy of the seat in its frame.
#[inline(never)]
fn position_base(tx: &Tx<'_, '_, '_, '_>, seat: u32, market: usize) -> EngineResult<i64> {
    Ok(tx.wide(seat)?.slot(market)?.base)
}

/// Never inlined: with its one caller it would pass the 4 KB frame the program runs in.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn plan_place(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    minimum: MinimumNotional,
    trading: Trading,
    metered: bool,
    shared: Option<SharedLimits>,
    fills: &mut Fills,
) -> EngineResult<Planned> {
    let kind = market.checked_kind()?;
    let params = &*market.params;
    let market_index = usize::from(params.market_id);
    let max_steps = index(env.max_steps)?;
    if max_steps > MAX_FILLS {
        return Err(EngineError::StepLimitTooLarge);
    }
    refuse_reserved_seat(trader.seat)?;
    tx.journal.require_capacity(
        place_journal_entries(env.max_steps, trading, order.reduce_only)
            .ok_or(EngineError::MathOverflow)?,
    )?;
    owned_seat(tx.seats, trader)?;
    let seat = tx.wide(trader.seat)?;
    if params.taker_fee_bps > 0 && tx.seat(FEE_SEAT).is_err() {
        return Err(EngineError::FeeSeatNotOpen);
    }
    let insurance_takes_fees =
        params.taker_fee_bps > 0 && insurance_fee_share_bps(params, kind) > 0;
    if insurance_takes_fees && tx.seat(INSURANCE_SEAT).is_err() {
        return Err(EngineError::InsuranceSeatNotOpen);
    }
    check_acceptance(market, env, kind, &seat, order, minimum)?;
    let needs_slot =
        kind == MarketKind::Perp && (!order.reduce_only || seat.holds_slot(market_index)?);
    if needs_slot {
        tx.claim_slot(trader.seat, market_index, false)?;
    }

    let maker_side = order.side.opposite();
    let makers = market.live(maker_side)?;
    let own = market.live(order.side)?;
    let best_crosses = |cursor: usize| {
        cursor
            .checked_sub(1)
            .and_then(|position| makers.get(position).map(|maker| (position, *maker)))
            .filter(|(_, maker)| crosses(order.side, order.price, maker.price))
    };

    let ctx = Matching {
        params,
        kind,
        market: market_index,
        funding_index: market.book.funding_index,
        taker: trader.seat,
        taker_side: order.side,
        quote_ok: env.quote_ok,
    };
    let risk = Risk::with_active(
        env.markets,
        market_index,
        MarketRisk::new(params, market.price, market.book),
    );
    let mut remaining = order.size;
    match kind {
        MarketKind::Spot => accept_spot(tx, &ctx, order, env.max_steps)?,
        MarketKind::Perp if shared.is_some() => {
            let seat = tx.wide(trader.seat)?;
            accept_shared(&seat, &risk, market_index, order, params.min_size, env.now)?;
        }
        MarketKind::Perp if order.reduce_only => {
            remaining = accept_reduce_only(tx, &ctx, &risk, order, env.now)?;
        }
        MarketKind::Perp => accept_perp(tx, &ctx, &risk, order, env.now)?,
    }

    if order.order_type == OrderType::PostOnly && best_crosses(makers.len()).is_some() {
        return Ok(Planned::Refused(PlaceOutcome {
            status: PlaceStatus::RefusedPostOnlyWouldMatch,
            filled: 0,
            filled_notional: 0,
            rested: 0,
            cancelled: order.size,
            fee_paid: 0,
            resting_order_seq: None,
            truncated: false,
        }));
    }

    let mut cursor = makers.len();
    let mut steps = 0u32;
    let mut skips = 0usize;
    let mut filled = 0u64;
    let mut filled_notional = 0u64;
    let mut fee_paid = 0u128;
    let mut truncated = false;
    let mut walk_spent = false;
    let mut taker_failed = false;
    let mut partial = None;
    let mut passed = Passed::default();
    let mut held_back = 0u128;
    let mut held = 0usize;
    let mut walks = 0u32;
    let fresh = is_fresh(market.price.publish_time, params.max_price_age, env.now);
    let shrink_only =
        kind == MarketKind::Perp && (trading == Trading::Stopped || (metered && !fresh));
    let mut next_fill_seq = market.book.next_fill_seq;
    let mut open_interest = market.book.open_interest;
    let mark = market.price.price;
    let counts_for_funding =
        kind == MarketKind::Perp && params.oracle_health == ORACLE_HEALTHY && fresh;
    let mut premium = Some(0i128);
    let mut counted = Some(0u64);
    let mut taker_moved = order.reduce_only;
    while remaining > 0 {
        if taker_moved {
            let position = position_base(tx, trader.seat, market_index)?.unsigned_abs();
            remaining = remaining.min(position);
            if remaining == 0 {
                break;
            }
            taker_moved = false;
        }
        let Some((position, maker)) = best_crosses(cursor) else {
            break;
        };
        if !metered && steps >= env.max_steps {
            truncated = true;
            break;
        }
        let depth = steps
            .checked_add(u32::try_from(skips).map_err(|_| EngineError::MathOverflow)?)
            .ok_or(EngineError::MathOverflow)?;
        let breaches_band = breaches_crossing_band(maker_side, maker.price, mark, params.band_bps)?;
        let barred = !tx.seat(maker.seat)?.may_make(params);
        let removed =
            maker.seat == trader.seat || breaches_band || barred || maker.is_expired(env.now);
        let room = if shrink_only && !removed {
            Some(toward_flat(
                maker_side,
                position_base(tx, maker.seat, market_index)?,
            ))
        } else {
            None
        };
        let unfillable = room == Some(0);
        let removable =
            unfillable && holds_back(trading, order.reduce_only) && held < FIRED_ORDER_REMOVALS;
        let next = if removable {
            HOLD_UNITS
        } else if unfillable {
            SKIP_UNITS
        } else if removed {
            REMOVAL_UNITS
        } else {
            fill_cost(env.max_steps)?
        };
        let spent = Spent {
            removals: steps
                .checked_sub(walks)
                .ok_or(EngineError::InvariantBroken)?,
            fills: walks,
            skips,
            held,
        };
        if metered && !spent.fits(env.max_steps, next)? {
            truncated = true;
            break;
        }
        if unfillable {
            if skips >= MAX_SKIPS {
                truncated = true;
                walk_spent = true;
                break;
            }
            skips = skips.checked_add(1).ok_or(EngineError::MathOverflow)?;
            passed.keep(depth)?;
            if removable {
                held_back |= depth_bit(depth)?;
                held = held.checked_add(1).ok_or(EngineError::MathOverflow)?;
            }
            cursor = position;
            continue;
        }
        steps = steps.checked_add(1).ok_or(EngineError::MathOverflow)?;
        if removed {
            release_on_seat(tx, params, maker_side, &maker)?;
            cursor = position;
            continue;
        }
        let mut size = remaining.min(maker.remaining);
        if let Some(room) = room {
            size = size.min(room);
        }
        if maker.is_shared() {
            let seat = tx.wide(maker.seat)?;
            size = shared_fill_size(
                &seat,
                &risk,
                market_index,
                &maker,
                maker_side,
                size,
                env.now,
            );
            if size == 0 {
                release_on_seat(tx, params, maker_side, &maker)?;
                cursor = position;
                continue;
            }
        }
        let verdict = try_fill(tx, &ctx, &risk, &maker, size, open_interest)?;
        let (fee, locked_after) = match verdict {
            FillVerdict::Filled {
                fee,
                maker_locked_after,
                open_interest_after,
            } => {
                open_interest = open_interest_after;
                (fee, maker_locked_after)
            }
            FillVerdict::MakerFails => {
                release_on_seat(tx, params, maker_side, &maker)?;
                cursor = position;
                continue;
            }
            FillVerdict::TakerFails => {
                taker_failed = true;
                break;
            }
        };
        fills.push(Fill {
            fill_seq: next_fill_seq,
            price: maker.price,
            size,
            taker_side: order.side,
            maker_receipt: receipt(env.hash, &maker.secret, next_fill_seq, ROLE_MAKER),
            taker_receipt: receipt(env.hash, &order.secret, next_fill_seq, ROLE_TAKER),
            maker_seat: maker.seat,
            taker_seat: trader.seat,
            maker_sequence: maker.sequence,
            maker_flags: maker.flags,
        })?;
        walks = walks.checked_add(1).ok_or(EngineError::MathOverflow)?;
        passed.fill(depth)?;
        held_back = 0;
        next_fill_seq = increment(next_fill_seq)?;
        fee_paid = fee_paid.checked_add(fee).ok_or(EngineError::MathOverflow)?;
        filled = filled.checked_add(size).ok_or(EngineError::MathOverflow)?;
        let fill_notional = u64::try_from(notional(maker.price, size)?).unwrap_or(u64::MAX);
        filled_notional = filled_notional.saturating_add(fill_notional);
        if counts_for_funding {
            premium = premium
                .zip(fill_premium(params, maker.price, mark, size))
                .and_then(|(sum, more)| sum.checked_add(more));
            counted = counted.and_then(|sum| sum.checked_add(size));
        }
        remaining = remaining
            .checked_sub(size)
            .ok_or(EngineError::InvariantBroken)?;
        taker_moved = order.reduce_only;
        if size == maker.remaining || maker.is_shared() {
            cursor = position;
        } else if remaining > 0 {
            passed.keep(depth)?;
            cursor = position;
        } else {
            partial = Some(PartialFill {
                position,
                remaining: maker
                    .remaining
                    .checked_sub(size)
                    .ok_or(EngineError::InvariantBroken)?,
                locked: locked_after,
            });
        }
    }

    if truncated && held_back != 0 {
        remove_held_back(tx, params, maker_side, makers, &mut passed, held_back)?;
    }
    let order_seq = market.book.next_order_seq;
    let rests_after_fills = remaining > 0 && filled > 0 && order.order_type.rests();
    if rests_after_fills && kind == MarketKind::Perp && tx.seat(trader.seat)?.isolated != 0 {
        taker_failed |= tx.wide(trader.seat)?.bucket_spent(market_index)?;
    }
    let stopped = truncated || taker_failed;
    let would_rest = remaining > 0 && !stopped && order.order_type.rests() && !order.reduce_only;
    let side_is_full = own.len() >= market.capacity(order.side);
    let evicted = if would_rest && side_is_full {
        eviction_index(own, order.side, order.price, |resting| {
            Ok(resting.is_expired(env.now) || !tx.seat(resting.seat)?.may_make(params))
        })?
    } else {
        None
    };
    let rests = would_rest && (!side_is_full || evicted.is_some());
    let mut own_len_after = own.len();
    if let Some(removed) = evicted {
        let dropped = own.get(removed).ok_or(EngineError::InvariantBroken)?;
        release_on_seat(tx, params, order.side, dropped)?;
        own_len_after = own_len_after
            .checked_sub(1)
            .ok_or(EngineError::InvariantBroken)?;
    }
    let mut rest = None;
    if rests {
        let locked = match shared {
            Some(_) => {
                tx.update(trader.seat, |wide| rest_shared(wide, market_index))?;
                0
            }
            None => rest_on_seat(tx, &ctx, order.price, remaining)?,
        };
        let resting = Order {
            price: order.price,
            remaining,
            sequence: order_seq,
            locked,
            expiry: order.expiry,
            secret: order.secret,
            seat: trader.seat,
            flags: match order.side {
                Side::Bid => 0,
                Side::Ask => ORDER_FLAG_ASK,
            } | shared.map_or(0, |_| ORDER_FLAG_SHARED),
            ..Order::zeroed()
        };
        let position = insert_index(own, order.side, order.price);
        let position = match evicted {
            Some(removed) if removed < position => position
                .checked_sub(1)
                .ok_or(EngineError::InvariantBroken)?,
            _ => position,
        };
        rest = Some((position, resting));
        own_len_after = own_len_after
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
    }

    let rested = if rests { remaining } else { 0 };
    let cancelled = order
        .size
        .checked_sub(filled)
        .and_then(|unfilled| unfilled.checked_sub(rested))
        .ok_or(EngineError::InvariantBroken)?;
    let status = if walk_spent {
        PlaceStatus::RemainderCancelledWalkLimit
    } else if truncated {
        PlaceStatus::RemainderCancelledStepLimit
    } else if taker_failed {
        PlaceStatus::RemainderCancelledFillCheck
    } else if rests {
        PlaceStatus::Rested
    } else if would_rest {
        PlaceStatus::RemainderCancelledBookFull
    } else if cancelled > 0 {
        PlaceStatus::RemainderCancelled
    } else {
        PlaceStatus::Filled
    };
    let traded = premium
        .and_then(|premium| i64::try_from(premium).ok())
        .and_then(|premium| market.book.traded_premium.checked_add(premium))
        .zip(counted.and_then(|counted| market.book.traded_size.checked_add(counted)));
    let (traded_premium, traded_size) =
        traded.unwrap_or((market.book.traded_premium, market.book.traded_size));
    Ok(Planned::Accepted(PlacePlan {
        outcome: PlaceOutcome {
            status,
            filled,
            filled_notional,
            rested,
            cancelled,
            fee_paid: u64::try_from(fee_paid).unwrap_or(u64::MAX),
            resting_order_seq: rests.then_some(order_seq),
            truncated,
        },
        traded_premium,
        traded_size,
        open_interest,
        maker_side,
        maker_len: makers.len(),
        maker_count: count(
            cursor
                .checked_add(passed.count()?)
                .ok_or(EngineError::MathOverflow)?,
        )?,
        partial,
        passed,
        room: match evicted {
            Some(evicted) => Room::Evicts { evicted },
            None => Room::Free { len: own.len() },
        },
        own_count: count(own_len_after)?,
        rest,
        next_order_seq: increment(order_seq)?,
        next_fill_seq,
    }))
}

/// RULES 2 to 6: validates, locks funds or checks margin, matches against the book for
/// at most `env.max_steps` fills and self-cancels, and rests the remainder if the
/// order type allows. On a full side the remainder evicts a dead resting order (expired,
/// or its owner may not make on the market), or else the worst one when its price is
/// strictly better (RULES 3.8).
///
/// RULES 3: an `Err` depends only on public settings, the mark price and the trader's
/// own state, and changes nothing. What depends on the book comes back as `Ok` with a
/// status. `RefusedPostOnlyWouldMatch` also changes nothing, byte for byte.
///
/// RULES 3.0, the order's expiry time, is the caller's check: it is made against the
/// rollup clock before this function is reached.
pub fn place_order(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    fills: &mut Fills,
) -> EngineResult<PlaceOutcome> {
    place_order_under(
        ledger,
        market,
        journal,
        None,
        env,
        trader,
        order,
        MinimumNotional::EveryOrderAtItsPrice,
        Trading::Open,
        fills,
    )
}

/// `place_order` with the order held to its market's minimum by `minimum`, while the
/// exchange takes new risk or, under `Trading::Stopped` or, for a call that meters its
/// passes, on a perp whose mark is not fresh (file 07 R8), only fills that shrink their
/// maker: each perp fill is capped where its maker is flat, and a resting order whose
/// maker it would grow is skipped and stays on the book as it was, while matching goes on
/// within the price and step limits. A skip writes nothing and is not a step: it spends
/// the walk budget, `MAX_SKIPS` skips, and the order that would skip once more ends with
/// `RemainderCancelledWalkLimit`. A reduce-only order whose budget ends on the first
/// `FIRED_ORDER_REMOVALS` it skipped removes them, as a fired close does (`holds_back`).
///
/// With the pool, `overflow`, the sender and every maker it meets are valued with their
/// overflow positions, and a market beyond the sender's inline slots opens an overflow
/// position on its home page (`docs/next-layout/01-seats-pool-and-conditional-orders.md`,
/// 9). A home page that cannot grant it refuses the order with the pool's error before
/// anything changes.
#[allow(clippy::too_many_arguments)]
pub fn place_order_under(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    minimum: MinimumNotional,
    trading: Trading,
    fills: &mut Fills,
) -> EngineResult<PlaceOutcome> {
    place_order_within(
        ledger, market, journal, overflow, env, trader, order, minimum, trading, false, None, fills,
    )
}

/// `place_order_under` for a next-layout order. With `metered`, its removals, fills with
/// their walks, skips and held-back orders all spend the units of `env.max_steps` steps
/// (`STEP_UNITS`), so the walk and the fills of one call share one budget and a long walk
/// leaves fewer fills (`docs/next-layout/07-orders-seats-and-trader-calls.md`, R1 and
/// 3.6). Without it they are free of that unit budget and each step counts once, as in
/// `place_order_under`. A fill of an order that carries exits arms them in `heap`, the
/// market's (`MarketDataMissing` without it).
#[allow(clippy::too_many_arguments)]
pub fn place_order_within(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    minimum: MinimumNotional,
    trading: Trading,
    metered: bool,
    heap: Option<&mut TriggerHeap<'_>>,
    fills: &mut Fills,
) -> EngineResult<PlaceOutcome> {
    attempt_place(
        ledger, market, journal, overflow, env, trader, order, minimum, trading, metered, heap,
        fills,
    )?
}

/// The journal entries a placement of at most `max_steps` steps needs: one a step, one
/// each for the orders it may remove when it holds them back under a stop (`holds_back`),
/// and the extra ones of every placement. Checked before anything is read, and what a
/// caller sizes the journal of one order with.
pub fn place_journal_entries(max_steps: u32, trading: Trading, reduce_only: bool) -> Option<usize> {
    let removals = if holds_back(trading, reduce_only) {
        FIRED_ORDER_REMOVALS
    } else {
        0
    };
    usize::try_from(max_steps)
        .ok()?
        .checked_add(removals)?
        .checked_add(PLACE_JOURNAL_EXTRA_ENTRIES)
}

/// `place_order_within`, with its two kinds of failure apart. The inner `Err` is an order
/// refused before the journal concluded, every seat and overflow position put back as it
/// was and the book untouched; the outer one came once the journal concluded, from the
/// commit of the seats and the pool, from writing the book or from crediting the fills to
/// the makers' exits, which may have left any of them part way and must fail the
/// transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attempt_place(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    minimum: MinimumNotional,
    trading: Trading,
    metered: bool,
    heap: Option<&mut TriggerHeap<'_>>,
    fills: &mut Fills,
) -> EngineResult<EngineResult<PlaceOutcome>> {
    attempt_place_with(
        ledger, market, journal, overflow, env, trader, order, minimum, trading, metered, None,
        heap, fills,
    )
}

/// `attempt_place`, for a shared-budget order when `shared` holds the seat's budget.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attempt_place_with(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    minimum: MinimumNotional,
    trading: Trading,
    metered: bool,
    shared: Option<SharedLimits>,
    heap: Option<&mut TriggerHeap<'_>>,
    fills: &mut Fills,
) -> EngineResult<EngineResult<PlaceOutcome>> {
    fills.clear();
    journal.begin();
    let planned = {
        let mut tx = Tx {
            seats: &mut *ledger.seats,
            journal: &mut *journal,
            overflow: overflow.as_deref_mut(),
        };
        plan_place(
            &mut tx, market, env, trader, order, minimum, trading, metered, shared, fills,
        )
    };
    let accepted = match planned {
        Ok(Planned::Refused(outcome)) => {
            journal.undo(ledger.seats, overflow);
            fills.clear();
            return Ok(Ok(outcome));
        }
        Ok(Planned::Accepted(plan)) => plan,
        Err(error) => {
            journal.undo(ledger.seats, overflow);
            fills.clear();
            return Ok(Err(error));
        }
    };
    let market_id = market.params.market_id;
    let applied = journal
        .conclude(ledger.seats, overflow.as_deref_mut(), Ok(accepted))
        .and_then(|plan| plan.apply(market, fills.as_slice()).map(|()| plan.outcome))
        .and_then(|outcome| {
            credit_parent_fills(
                overflow,
                ledger.seats,
                market_id,
                fills.as_slice(),
                env.now,
                heap,
            )
            .map(|()| outcome)
        });
    if applied.is_err() {
        fills.clear();
    }
    applied.map(Ok)
}

/// RULES 5: cancels one resting order by its sequence number and returns what it had
/// locked. Never blocked by a pause or a stale price (RULES 9). An order of another
/// trader is reported as not found, so a sequence number reveals nothing. With the pool,
/// `overflow`, the seat may rest the order on an overflow position, and a position left
/// empty gives its pool slot back.
pub fn cancel_order(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    trader: Trader<'_>,
    order_seq: u64,
) -> EngineResult<()> {
    market.checked_kind()?;
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let on_bids = find_by_sequence(market.live(Side::Bid)?, order_seq).map(|hit| (Side::Bid, hit));
    let on_asks = find_by_sequence(market.live(Side::Ask)?, order_seq).map(|hit| (Side::Ask, hit));
    let (side, (position, order)) = on_bids
        .or(on_asks)
        .filter(|(_, (_, order))| order.seat == trader.seat)
        .ok_or(EngineError::OrderNotFound)?;
    let len = market.live(side)?.len();
    let count_after = count(len.checked_sub(1).ok_or(EngineError::InvariantBroken)?)?;
    let mut working = wide_of(trader.seat, stored, overflow.as_deref())?;
    release_order(&mut working, market.params, side, &order)?;
    commit_wide(stored, trader.seat, overflow, working)?;
    let (orders, live_count) = market.side_mut(side);
    remove_at(orders, len, position);
    *live_count = count_after;
    Ok(())
}

/// Cancels up to `max_cancels` of the trader's resting orders on one market, bids
/// first, best price first within a side. Returns how many were cancelled. With the
/// pool, `overflow`, the seat may rest the orders on an overflow position.
pub fn cancel_all(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    trader: Trader<'_>,
    max_cancels: u32,
) -> EngineResult<u32> {
    market.checked_kind()?;
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let budget = index(max_cancels)?;
    let mut working = wide_of(trader.seat, stored, overflow.as_deref())?;
    let bids = market.live(Side::Bid)?;
    let asks = market.live(Side::Ask)?;
    let from_bids = release_seat_orders(
        &mut working,
        market.params,
        Side::Bid,
        bids,
        trader.seat,
        budget,
    )?;
    let ask_budget = budget
        .checked_sub(from_bids.released)
        .ok_or(EngineError::InvariantBroken)?;
    let from_asks = release_seat_orders(
        &mut working,
        market.params,
        Side::Ask,
        asks,
        trader.seat,
        ask_budget,
    )?;
    let (bid_len, ask_len) = (bids.len(), asks.len());
    let bid_count = count(
        bid_len
            .checked_sub(from_bids.released)
            .ok_or(EngineError::InvariantBroken)?,
    )?;
    let ask_count = count(
        ask_len
            .checked_sub(from_asks.released)
            .ok_or(EngineError::InvariantBroken)?,
    )?;
    let cancelled = count(
        from_bids
            .released
            .checked_add(from_asks.released)
            .ok_or(EngineError::MathOverflow)?,
    )?;
    commit_wide(stored, trader.seat, overflow, working)?;
    remove_seat_orders(market.bids, bid_len, trader.seat, from_bids.from);
    remove_seat_orders(market.asks, ask_len, trader.seat, from_asks.from);
    market.book.bid_count = bid_count;
    market.book.ask_count = ask_count;
    Ok(cancelled)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_kind() -> MarketKind {
        if kani::any() {
            MarketKind::Spot
        } else {
            MarketKind::Perp
        }
    }

    /// Any fee, at any insurance share, splits into a fee seat part and an insurance part
    /// that add up to it exactly, and a spot fee gives insurance nothing. Nothing panics:
    /// a refusal is `MathOverflow`, for a fee times the share past `u128`, or
    /// `InvariantBroken`, for a share whose part would pass the fee.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_fee_splits_into_two_parts_that_add_up_to_it() {
        let mut params = MarketParams::zeroed();
        params.fee_insurance_share_bps = kani::any();
        let kind = any_kind();
        let fee: u128 = kani::any();
        match split_fee(&params, kind, fee) {
            Ok((to_fee_seat, to_insurance)) => {
                assert!(to_fee_seat.checked_add(to_insurance) == Some(fee));
                assert!(kind == MarketKind::Perp || to_insurance == 0);
                kani::cover!(to_fee_seat > 0 && to_insurance > 0, "both seats get a part");
                kani::cover!(kind == MarketKind::Spot && fee > 0, "a spot fee");
            }
            Err(error) => {
                let overflow = error == EngineError::MathOverflow;
                assert!(overflow || error == EngineError::InvariantBroken);
                kani::cover!(overflow, "a scaled fee past u128 is refused");
                kani::cover!(!overflow, "a part that would pass the fee is refused");
            }
        }
    }

    /// At a share of at most 10,000 bps, which every market's settings check, no fee below
    /// 2^32 atoms is refused, and its insurance part is the share rounded down, less than
    /// one atom below the exact share, so the fee seat keeps the remainder. The bound keeps
    /// the proof within minutes, as for `bps_ceil`.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn the_insurance_part_of_a_fee_rounds_down_by_less_than_one_atom() {
        let mut params = MarketParams::zeroed();
        params.fee_insurance_share_bps = kani::any();
        kani::assume(u128::from(params.fee_insurance_share_bps) <= BPS_DENOMINATOR);
        let fee = u128::from(kani::any::<u32>());
        let Ok((_, to_insurance)) = split_fee(&params, MarketKind::Perp, fee) else {
            unreachable!()
        };
        let exact = fee * u128::from(params.fee_insurance_share_bps);
        let scaled = BPS_DENOMINATOR * to_insurance;
        assert!(scaled <= exact);
        assert!(exact - scaled < BPS_DENOMINATOR);
        kani::cover!(scaled < exact, "the fee seat keeps a remainder");
    }
}
