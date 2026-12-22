//! The fill rule of a shared-budget maker order: which fill sizes leave the maker
//! meeting its initial margin, and what the matching loop does with them.
//! `docs/next-layout/02-money-margin-and-liquidation.md` section 6.3.

use crate::error::{EngineError, EngineResult};
use crate::margin::signed_lots;
use crate::math::{add, mul, sub, BPS_DENOMINATOR_SIGNED};
use crate::state::Side;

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
    /// The market's initial margin in basis points, with any close guard already added.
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

/// RULES 6 (section 6.3): the exact closed interval of fill sizes in `[1, want]` after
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

/// RULES 6 (section 6.3): whether the maker meets initial margin after filling `lots`,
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

/// RULES 6 (section 6.3): the size a shared maker order fills at one step of the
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
