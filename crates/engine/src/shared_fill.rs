//! The fill rule of a shared-budget maker order: which fill sizes leave the maker
//! meeting its initial margin, and what the matching loop does with them.
//! `docs/next-layout/02-money-margin-and-liquidation.md`.

use crate::book::close_order_slot;
use crate::error::{EngineError, EngineResult};
use crate::journal::Journal;
use crate::margin::{
    equity_of, margin_times_bps, positions_are_fresh, signed_lots, MarginKind, Risk,
};
use crate::math::{add, mul, notional, sub, BPS_DENOMINATOR_SIGNED};
use crate::orders::{
    attempt_place_with, Blocked, Fills, MinimumNotional, NewOrder, OrderType, PlaceOutcome,
    Trading, SKIPS_PER_STEP,
};
use crate::overflow::{OverflowStore, Wide};
use crate::seats::Env;
use crate::state::{LedgerMut, MarketKind, MarketMut, Order, Side, Trader, MAX_SKIPS};

/// A seat's shared budget, as the admin set it: the largest notional of one shared order,
/// in quote atoms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedLimits {
    pub show_cap: u64,
}

/// Rests a shared-budget order (`docs/next-layout/02-money-margin-and-liquidation.md`,
/// 6.1): post-only and not reduce-only, on a perp market, of a notional at most the
/// budget's `show_cap` (`SharedOrderInvalid` otherwise). It locks nothing and its lots are
/// not counted in the seat's open lots, so it needs no margin for its whole size: only a
/// market the seat does not hold in isolated margin (`SharedBudgetIsolated`), a usable mark
/// on it (`StalePrice`) and equity for a fill of the market's smallest size at the order's
/// price (`InsufficientMargin`). It counts toward the seat's orders on the market like any
/// order. Every other check of `place_order_under` applies as it does to a post-only
/// order, which this is: one that would match is refused and changes nothing. Each fill is
/// margined then, strictly, and the order ends at its first fill. Its walk past barred
/// makers is metered as `place_order_v4`'s, every `SKIPS_PER_STEP` skips a step.
#[allow(clippy::too_many_arguments)]
pub fn place_shared_order(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    order: &NewOrder,
    limits: SharedLimits,
    minimum: MinimumNotional,
    trading: Trading,
    fills: &mut Fills,
) -> EngineResult<PlaceOutcome> {
    let shape_ok = order.order_type == OrderType::PostOnly
        && !order.reduce_only
        && notional(order.price, order.size)? <= u128::from(limits.show_cap);
    if !shape_ok {
        return Err(EngineError::SharedOrderInvalid);
    }
    if market.checked_kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    attempt_place_with(
        ledger,
        market,
        journal,
        overflow,
        env,
        trader,
        order,
        minimum,
        trading,
        Blocked::WalkPast {
            budget: MAX_SKIPS,
            per_step: SKIPS_PER_STEP,
        },
        Some(limits),
        fills,
    )?
}

/// The placement check of a shared order: a market the seat holds in cross margin
/// (`SharedBudgetIsolated`), a usable mark on `market`, and a fill of `min_size` lots of
/// `order` that the maker check would pass now. A seat that could fill nothing would only
/// spend the steps of the takers that reach it.
pub(crate) fn accept_shared(
    seat: &Wide,
    risk: &Risk<'_>,
    market: usize,
    order: &NewOrder,
    min_size: u64,
    now: i64,
) -> EngineResult<()> {
    if seat.isolated_slot(market)?.is_some() {
        return Err(EngineError::SharedBudgetIsolated);
    }
    if risk.priced(market)?.usable_mark(now).is_none() {
        return Err(EngineError::StalePrice);
    }
    let state = fill_state_of(seat, risk, market, order.price, order.side)?;
    if !shared_fill_passes(&state, min_size.max(1))? {
        return Err(EngineError::InsufficientMargin);
    }
    Ok(())
}

/// A shared order comes to rest: one more order of the seat on the market. Its lots stay
/// out of the open lots.
pub(crate) fn rest_shared(seat: &mut Wide, market: usize) -> EngineResult<()> {
    let open = seat.open_order_count_mut(market)?;
    *open = open.checked_add(1).ok_or(EngineError::MathOverflow)?;
    Ok(())
}

/// Every end of a shared order, by a fill, a cancel, an expiry, an eviction or any other
/// removal: the order leaves the seat's count on the market, and no open lots, which it
/// never added.
pub(crate) fn end_shared_order(seat: &mut Wide, market: usize) -> EngineResult<()> {
    close_order_slot(seat, market)
}

/// The maker's state around a fill at `price` of its shared order on `market`, read from
/// its seat at the marks of `risk`. `R` is the initial requirement of the seat with this
/// market's slot emptied, which is the requirement of every other position.
fn fill_state_of(
    seat: &Wide,
    risk: &Risk<'_>,
    market: usize,
    price: u64,
    side: Side,
) -> EngineResult<SharedFillState> {
    let priced = risk.priced(market)?;
    let slot = *seat.slot(market)?;
    let mut others = *seat;
    let emptied = others.slot_mut(market)?;
    emptied.base = 0;
    emptied.quote = 0;
    emptied.open_bid_lots = 0;
    emptied.open_ask_lots = 0;
    Ok(SharedFillState {
        equity: equity_of(seat, risk)?,
        other_requirement_times_bps: margin_times_bps(&others, risk, MarginKind::Initial, None)?,
        base: slot.base,
        locked_bids: slot.open_bid_lots,
        locked_asks: slot.open_ask_lots,
        mark: priced.mark,
        price,
        side,
        im_bps: priced.im_bps,
    })
}

/// The size the matching loop fills of the shared order `maker` when it would otherwise
/// fill `size`: the clip of `shared_clip`, or 0 when no size up to `size` leaves the maker
/// meeting initial margin. A fill is margined only at marks that may act at `now`: 0 unless
/// the traded market's mark is usable and every market the maker holds a position on has
/// a fresh mark. A state that cannot be valued is 0 too: it is the maker's, so it is a
/// verdict on the order and never an error of the call.
pub(crate) fn shared_fill_size(
    seat: &Wide,
    risk: &Risk<'_>,
    market: usize,
    maker: &Order,
    side: Side,
    size: u64,
    now: i64,
) -> u64 {
    let traded = risk
        .priced(market)
        .is_ok_and(|priced| priced.usable_mark(now).is_some());
    if !traded || !positions_are_fresh(seat, risk, now).unwrap_or(false) {
        return 0;
    }
    fill_state_of(seat, risk, market, maker.price, side)
        .and_then(|state| shared_clip(&state, maker.remaining, size, size))
        .unwrap_or(0)
}

/// The maker's cross state around one fill, as plain numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedFillState {
    /// `E0`: the maker's whole cross equity with the funding of this market settled, in
    /// quote atoms. It includes this market's `base * mark + quote`; a fill moves that
    /// part by `n * (mark - price)` for a buy, so `quote` itself is not needed.
    pub equity: i128,
    /// `R`: the initial requirement multiplied by 10,000 of every other cross position.
    pub other_requirement_times_bps: i128,
    /// `b`: the maker's signed `base` lots on this market.
    pub base: i64,
    /// `Lb`: its locked open bid lots on this market, shared orders excluded.
    pub locked_bids: u64,
    /// `La`: its locked open ask lots on this market, shared orders excluded.
    pub locked_asks: u64,
    pub mark: u64,
    /// `p`: the price of the shared order.
    pub price: u64,
    /// The maker's side: `Bid` when the maker buys.
    pub side: Side,
    /// The market's initial margin in basis points.
    pub im_bps: u16,
}

/// The fill sizes, in lots, that pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillInterval {
    Empty,
    /// Every size from `lo` to `hi` inclusive, and no other, `1 <= lo <= hi`.
    Lots {
        lo: u64,
        hi: u64,
    },
}

/// One constraint `alpha - beta * n >= 0`, as the sizes `n` it allows: from `lo`, and up
/// to `hi` when there is one.
struct Allowed {
    lo: i128,
    hi: Option<i128>,
}

fn allowed(alpha: i128, beta: i128) -> Allowed {
    match beta {
        0 => Allowed {
            lo: 0,
            hi: (alpha < 0).then_some(-1),
        },
        beta if beta > 0 => Allowed {
            lo: 0,
            hi: Some(alpha.div_euclid(beta)),
        },
        beta => Allowed {
            lo: alpha
                .div_euclid(beta.saturating_neg())
                .saturating_neg()
                .max(0),
            hi: None,
        },
    }
}

/// The exact closed interval of fill sizes in `[1, want]` after
/// which the maker still meets initial margin with no escape, or `Empty`.
///
/// Mirrors `meets_initial_margin` in `margin.rs` with no reserved fee, a maker pays
/// none: `10,000 * equity >= required`, where `required` is `slot_requirement`'s
/// `worst_case_lots * mark * im_bps` summed with the other markets' share, and
/// `worst_case_lots` is `max(0, base + bids, asks - base)`. The comparison stays in
/// times-bps units, so there is no rounding to reproduce: the margin is not divided.
/// Division appears only in turning each of the three affine constraints into a bound on
/// `n`, as a floor or a ceiling (`div_euclid`).
pub fn max_fill_interval(state: &SharedFillState, want: u64) -> EngineResult<FillInterval> {
    let sigma = signed_lots(state.side, 1)?;
    let mark = i128::from(state.mark);
    let cost_per_lot = mul(sigma, sub(i128::from(state.price), mark)?)?;
    let k = mul(mark, i128::from(state.im_bps))?;
    let g = sub(
        mul(state.equity, BPS_DENOMINATOR_SIGNED)?,
        state.other_requirement_times_bps,
    )?;
    let beta = mul(BPS_DENOMINATOR_SIGNED, cost_per_lot)?;
    let base = i128::from(state.base);
    let long_term = add(base, i128::from(state.locked_bids))?;
    let short_term = sub(i128::from(state.locked_asks), base)?;
    let k_sigma = mul(k, sigma)?;
    let constraints = [
        allowed(g, beta),
        allowed(sub(g, mul(k, long_term)?)?, add(beta, k_sigma)?),
        allowed(sub(g, mul(k, short_term)?)?, sub(beta, k_sigma)?),
    ];
    let mut lo: i128 = 1;
    let mut hi = i128::from(want);
    for constraint in constraints {
        lo = lo.max(constraint.lo);
        if let Some(bound) = constraint.hi {
            hi = hi.min(bound);
        }
    }
    if lo > hi {
        return Ok(FillInterval::Empty);
    }
    match (u64::try_from(lo), u64::try_from(hi)) {
        (Ok(lo), Ok(hi)) => Ok(FillInterval::Lots { lo, hi }),
        _ => Err(EngineError::MathOverflow),
    }
}

/// Whether the maker meets initial margin after filling `lots`,
/// computed directly. The matching loop runs it once more on the clipped fill.
pub fn shared_fill_passes(state: &SharedFillState, lots: u64) -> EngineResult<bool> {
    let sigma = signed_lots(state.side, 1)?;
    let mark = i128::from(state.mark);
    let filled = i128::from(lots);
    let gain = mul(mul(sigma, filled)?, sub(mark, i128::from(state.price))?)?;
    let equity = add(state.equity, gain)?;
    let base = add(i128::from(state.base), mul(sigma, filled)?)?;
    let worst_case = add(base, i128::from(state.locked_bids))?
        .max(sub(i128::from(state.locked_asks), base)?)
        .max(0);
    let required = add(
        state.other_requirement_times_bps,
        mul(mul(worst_case, mark)?, i128::from(state.im_bps))?,
    )?;
    Ok(mul(equity, BPS_DENOMINATOR_SIGNED)? >= required)
}

/// The size a shared maker order fills at one step of the
/// matching loop; 0 means the order is released with no fill. The interval is cut by
/// `[1, e]` with `e = min(maker remaining, taker remaining, step size)` and the fill is
/// the upper end of what is left, never a smaller size and never outside the interval.
/// When it is not 0 the order's remainder is cancelled after the fill.
pub fn shared_clip(
    state: &SharedFillState,
    maker_remaining: u64,
    taker_remaining: u64,
    step_size: u64,
) -> EngineResult<u64> {
    let want = maker_remaining.min(taker_remaining).min(step_size);
    match max_fill_interval(state, want)? {
        FillInterval::Empty => Ok(0),
        FillInterval::Lots { hi, .. } => Ok(hi),
    }
}
