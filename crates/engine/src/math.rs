use crate::error::{EngineError, EngineResult};
use crate::state::{TokenBalance, BALANCE_CAP};

pub(crate) const BPS_DENOMINATOR: u128 = 10_000;
pub(crate) const BPS_DENOMINATOR_SIGNED: i128 = 10_000;
const BPS_ROUND_UP: u128 = 9_999;

/// RULES 1: notional is `price * size` in quote atoms. Two u64 always fit a u128.
pub(crate) fn notional(price: u64, size: u64) -> EngineResult<u128> {
    u128::from(price)
        .checked_mul(u128::from(size))
        .ok_or(EngineError::MathOverflow)
}

/// RULES 1: fees and penalties round up against the payer.
pub(crate) fn bps_ceil(amount: u128, bps: u16) -> EngineResult<u128> {
    amount
        .checked_mul(u128::from(bps))
        .and_then(|scaled| scaled.checked_add(BPS_ROUND_UP))
        .and_then(|rounded| rounded.checked_div(BPS_DENOMINATOR))
        .ok_or(EngineError::MathOverflow)
}

/// RULES 5: a spot bid locks its notional plus the taker fee on that notional.
pub(crate) fn bid_lock(price: u64, size: u64, fee_bps: u16) -> EngineResult<u128> {
    let amount = notional(price, size)?;
    amount
        .checked_add(bps_ceil(amount, fee_bps)?)
        .ok_or(EngineError::MathOverflow)
}

pub(crate) fn base_atoms(size: u64, base_lot: u64) -> EngineResult<u128> {
    notional(size, base_lot)
}

pub(crate) fn u64_from(value: u128) -> EngineResult<u64> {
    u64::try_from(value).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn i64_from(value: i128) -> EngineResult<i64> {
    i64::try_from(value).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn signed(value: u128) -> EngineResult<i128> {
    i128::try_from(value).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn index(value: u32) -> EngineResult<usize> {
    usize::try_from(value).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn count(value: usize) -> EngineResult<u32> {
    u32::try_from(value).map_err(|_| EngineError::MathOverflow)
}

pub(crate) fn add(a: i128, b: i128) -> EngineResult<i128> {
    a.checked_add(b).ok_or(EngineError::MathOverflow)
}

pub(crate) fn sub(a: i128, b: i128) -> EngineResult<i128> {
    a.checked_sub(b).ok_or(EngineError::MathOverflow)
}

pub(crate) fn mul(a: i128, b: i128) -> EngineResult<i128> {
    a.checked_mul(b).ok_or(EngineError::MathOverflow)
}

pub(crate) fn increment(value: u64) -> EngineResult<u64> {
    value.checked_add(1).ok_or(EngineError::MathOverflow)
}

pub(crate) fn credit(balance: &mut u64, amount: u128) -> EngineResult<()> {
    *balance = u128::from(*balance)
        .checked_add(amount)
        .ok_or(EngineError::MathOverflow)
        .and_then(u64_from)?;
    Ok(())
}

pub(crate) fn debit(balance: &mut u64, amount: u128, shortfall: EngineError) -> EngineResult<()> {
    *balance = u128::from(*balance)
        .checked_sub(amount)
        .ok_or(shortfall)
        .and_then(u64_from)?;
    Ok(())
}

/// RULES 12: a credit that would take a seat's holding of one token, available plus
/// locked, above the cap is refused.
pub(crate) fn credit_token(balance: &mut TokenBalance, amount: u128) -> EngineResult<()> {
    let held = u128::from(balance.available)
        .checked_add(u128::from(balance.locked))
        .and_then(|held| held.checked_add(amount));
    match held {
        Some(held) if held <= u128::from(BALANCE_CAP) => credit(&mut balance.available, amount),
        _ => Err(EngineError::BalanceCapExceeded),
    }
}

/// RULES 12: collateral stays within the cap in both directions.
pub(crate) fn credit_signed(balance: &mut i64, amount: i128) -> EngineResult<()> {
    let after = add(i128::from(*balance), amount)?;
    if after.unsigned_abs() > u128::from(BALANCE_CAP) {
        return Err(EngineError::BalanceCapExceeded);
    }
    *balance = i64_from(after)?;
    Ok(())
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// A share of any `bps` of any amount is refused, as `MathOverflow`, exactly when the
    /// amount times the bps, rounded up, passes `u128`; every other amount gets a share.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_bps_share_is_refused_only_past_u128() {
        let amount: u128 = kani::any();
        let bps: u16 = kani::any();
        let rounded = amount
            .checked_mul(u128::from(bps))
            .and_then(|exact| exact.checked_add(BPS_ROUND_UP));
        match bps_ceil(amount, bps) {
            Ok(_) => {
                assert!(rounded.is_some());
                kani::cover!(
                    amount > u128::from(u64::MAX),
                    "a share of an amount past u64"
                );
            }
            Err(error) => {
                assert!(error == EngineError::MathOverflow);
                assert!(rounded.is_none());
                kani::cover!(true, "a scaled amount past u128 is refused");
            }
        }
    }

    /// A share of any `bps` of any amount below 2^32 atoms is the exact share rounded up,
    /// against the payer: never below it and less than one atom above it. The bound keeps
    /// the proof within minutes: the checker relates the division to a product, and at
    /// 2^36 atoms it does not finish in five.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_bps_share_rounds_up_by_less_than_one_atom() {
        let amount = u128::from(kani::any::<u32>());
        let bps: u16 = kani::any();
        let Ok(share) = bps_ceil(amount, bps) else {
            unreachable!()
        };
        let exact = amount * u128::from(bps);
        let scaled = BPS_DENOMINATOR * share;
        assert!(scaled >= exact);
        assert!(scaled - exact < BPS_DENOMINATOR);
        kani::cover!(scaled == exact, "a share with no remainder");
        kani::cover!(scaled > exact, "a share rounded up");
    }

    /// A signed credit of any amount to any balance lands exactly, or is refused and
    /// changes nothing: past the collateral cap on either side it is
    /// `BalanceCapExceeded`, and a sum past `i128` is `MathOverflow`.
    #[kani::proof]
    fn a_signed_credit_lands_exactly_or_changes_nothing() {
        let start: i64 = kani::any();
        let amount: i128 = kani::any();
        let sum = i128::from(start).checked_add(amount);
        let mut balance = start;
        match credit_signed(&mut balance, amount) {
            Ok(()) => {
                assert!(sum == Some(i128::from(balance)));
                assert!(balance.unsigned_abs() <= BALANCE_CAP);
                kani::cover!(amount > 0, "a credit lands");
                kani::cover!(amount < 0, "a debit lands");
            }
            Err(error) => {
                assert!(balance == start);
                match sum {
                    Some(sum) => {
                        assert!(error == EngineError::BalanceCapExceeded);
                        assert!(sum.unsigned_abs() > u128::from(BALANCE_CAP));
                        kani::cover!(sum > 0, "refused above the cap");
                        kani::cover!(sum < 0, "refused below the cap");
                    }
                    None => {
                        assert!(error == EngineError::MathOverflow);
                        kani::cover!(true, "a sum past i128 is refused");
                    }
                }
            }
        }
    }

    /// Two signed credits that both land leave the balance where one credit of their sum
    /// does, so splitting a credit never changes where the balance ends.
    #[kani::proof]
    fn two_signed_credits_that_land_end_where_their_sum_does() {
        let start: i64 = kani::any();
        let (first, second): (i128, i128) = (kani::any(), kani::any());
        let mut stepped = start;
        if credit_signed(&mut stepped, first).is_ok() && credit_signed(&mut stepped, second).is_ok()
        {
            let Some(total) = first.checked_add(second) else {
                unreachable!()
            };
            let mut once = start;
            assert!(credit_signed(&mut once, total).is_ok());
            assert!(once == stepped);
            kani::cover!(first > 0 && second < 0, "a credit, then a debit");
        }
    }
}
