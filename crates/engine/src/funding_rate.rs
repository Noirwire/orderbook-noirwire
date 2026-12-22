use crate::error::{EngineError, EngineResult};
use crate::math::BPS_DENOMINATOR_SIGNED;
use crate::state::FUNDING_CARRY_SCALE;

/// Micro-basis-points in one basis point, and parts per million in one.
pub const FUNDING_MICRO: i128 = 1_000_000;
/// Hourly steps in one funding period of eight hours.
pub const FUNDING_STEPS_PER_PERIOD: i128 = 8;

/// The settings of one market's funding rate. Rates are in micro-basis-points per eight
/// hours (1,000,000 is one basis point of the mark).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FundingRateParams {
    /// `I`, the base rate.
    pub base_micro_bp: u32,
    /// `S_max`, the largest imbalance term.
    pub skew_max_micro_bp: u32,
    /// The imbalance, in quote atoms, at which the imbalance term saturates.
    pub scale_atoms: u64,
    /// `m`, a multiplier in parts per million.
    pub mult_ppm: u32,
    /// The most the rate can be in either direction, in basis points.
    pub cap_bps: u16,
}

impl FundingRateParams {
    fn cap_micro(&self) -> i128 {
        i128::from(self.cap_bps).saturating_mul(FUNDING_MICRO)
    }
}

/// The funding rate per eight hours, in micro-basis-points; positive means longs pay
/// shorts.
///
/// `clamp(m * (I + S_max * clamp(skew / scale, -1, 1)), -cap, cap)`. `skew` is the signed
/// time-averaged net position of the users in quote atoms, positive when they are net
/// long, house seats excluded. With `interest_only` (a closed session) the imbalance
/// term is dropped and only `m * I` applies.
///
/// The whole expression is one fraction divided once, rounded toward zero, so the rate
/// is never larger in magnitude than the exact value; the clamp comes after. The
/// numerator can pass `i128` only for absurd settings, and then it is at least `2^43`
/// times the divisor, far beyond any cap, so the rate saturates at the cap in the
/// numerator's direction instead of refusing. `InvalidMarketParams` when the scale is
/// zero.
pub fn funding_rate_micro_bp(
    params: &FundingRateParams,
    skew: i128,
    interest_only: bool,
) -> EngineResult<i64> {
    if params.scale_atoms == 0 {
        return Err(EngineError::InvalidMarketParams);
    }
    let scale = i128::from(params.scale_atoms);
    let base = i128::from(params.base_micro_bp)
        .checked_mul(scale)
        .ok_or(EngineError::MathOverflow)?;
    let inner = if interest_only {
        base
    } else {
        let limit = scale;
        let saturated = skew.clamp(limit.saturating_neg(), limit);
        i128::from(params.skew_max_micro_bp)
            .checked_mul(saturated)
            .and_then(|term| base.checked_add(term))
            .ok_or(EngineError::MathOverflow)?
    };
    let cap = params.cap_micro();
    let divisor = FUNDING_MICRO
        .checked_mul(scale)
        .ok_or(EngineError::MathOverflow)?;
    let rate = match inner.checked_mul(i128::from(params.mult_ppm)) {
        Some(numerator) => numerator
            .checked_div(divisor)
            .ok_or(EngineError::MathOverflow)?
            .clamp(cap.saturating_neg(), cap),
        None if inner < 0 => cap.saturating_neg(),
        None => cap,
    };
    i64::try_from(rate).map_err(|_| EngineError::MathOverflow)
}

/// The rate in force for one hour: one eighth of the rate per eight hours, rounded toward
/// zero, so eight hours of it never charge more than the rate.
pub fn hourly_rate_micro_bp(rate_micro_bp: i64) -> i64 {
    rate_micro_bp / 8
}

/// One hourly step of the funding index at `mark` (quote atoms per lot) for a rate per
/// eight hours. Returns the whole atoms to add to the index and the new carry, in
/// 1/`FUNDING_CARRY_SCALE` of an atom, from the old `carry`.
///
/// The step per lot, `mark * rate / (10^6 * 10^4 * 8)` in carry units, is rounded toward
/// zero, added to the carry, and the whole atoms of the total go to the index; the rest
/// is the new carry, so nothing is created or lost and one step never moves the index
/// farther than the exact rate. Every seat settles against the same index, so the funding
/// paid over all seats whose bases sum to zero is zero. `MathOverflow` when the figures
/// or the whole atoms do not fit.
pub fn hourly_index_step(rate_micro_bp: i64, mark: u64, carry: i32) -> EngineResult<(i64, i32)> {
    let denominator = FUNDING_MICRO
        .checked_mul(BPS_DENOMINATOR_SIGNED)
        .and_then(|d| d.checked_mul(FUNDING_STEPS_PER_PERIOD))
        .ok_or(EngineError::MathOverflow)?;
    let exact = i128::from(mark)
        .checked_mul(i128::from(rate_micro_bp))
        .and_then(|a| a.checked_mul(FUNDING_CARRY_SCALE))
        .and_then(|a| a.checked_div(denominator))
        .ok_or(EngineError::MathOverflow)?;
    let total = exact
        .checked_add(i128::from(carry))
        .ok_or(EngineError::MathOverflow)?;
    let whole = total
        .checked_div(FUNDING_CARRY_SCALE)
        .ok_or(EngineError::MathOverflow)?;
    let left = whole
        .checked_mul(FUNDING_CARRY_SCALE)
        .and_then(|w| total.checked_sub(w))
        .ok_or(EngineError::MathOverflow)?;
    let whole = i64::try_from(whole).map_err(|_| EngineError::MathOverflow)?;
    let left = i32::try_from(left).map_err(|_| EngineError::MathOverflow)?;
    Ok((whole, left))
}
