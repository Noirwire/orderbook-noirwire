//! The sizing check of the next layout's perp markets
//! (`docs/next-layout/08-loss-bounds.md`, section 2): whether a market's margins outlast
//! a liquidation that lags several price steps, and whether the open interest caps of
//! each group of markets that gap together stay inside that group's share of the
//! insurance fund.

use crate::error::{EngineError, EngineResult};
use crate::state::{MarketParams, FUNDING_PERIOD};

/// The groups of markets that gap together: crypto, stocks with the index, and metals.
pub const GROUPS: usize = 3;
/// The most price steps a liquidation may be planned to lag.
pub const MAX_KEEPER_STEPS: u8 = 6;
/// The smallest move a group may be planned to take at once, in basis points.
pub const MIN_GAP_BPS: u16 = 500;
/// The largest open interest cap, in lots, of a market whose exposure the group rule
/// cannot place: one with no mark yet, or one moving to another group.
pub const UNPLACED_CAP: u64 = 1;

const BPS: u16 = 10_000;
const BPS_ROUND_UP: u128 = 9_999;

/// The group of a market of `asset_class`: crypto 0, stocks and the index 1, metals 2.
/// A class with no group is `SizingSettingsInvalid`.
pub fn group_of(asset_class: u8) -> EngineResult<usize> {
    match asset_class {
        0 => Ok(0),
        1 | 2 => Ok(1),
        3 => Ok(2),
        _ => Err(EngineError::SizingSettingsInvalid),
    }
}

/// The admin's sizing settings: the keeper's planned latency in price steps, and each
/// group's planned gap and share of the insurance fund, in basis points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SizingSettings {
    pub keeper_steps: u8,
    pub gap_bps: [u16; GROUPS],
    pub share_bps: [u16; GROUPS],
}

impl SizingSettings {
    /// `keeper_steps` of 1 to `MAX_KEEPER_STEPS`, every gap of `MIN_GAP_BPS` to 10,000
    /// and shares that sum to 10,000 at most; `SizingSettingsInvalid` otherwise.
    pub fn check(&self) -> EngineResult<()> {
        let keeper = (1..=MAX_KEEPER_STEPS).contains(&self.keeper_steps);
        let gaps = self
            .gap_bps
            .iter()
            .all(|gap| (MIN_GAP_BPS..=BPS).contains(gap));
        let shares = self
            .share_bps
            .iter()
            .map(|share| u32::from(*share))
            .sum::<u32>()
            <= u32::from(BPS);
        if keeper && gaps && shares {
            Ok(())
        } else {
            Err(EngineError::SizingSettingsInvalid)
        }
    }

    /// What `group` may lose: its share of `insurance`, rounded down.
    pub fn allowance(&self, group: usize, insurance: u64) -> EngineResult<u128> {
        let share = self
            .share_bps
            .get(group)
            .ok_or(EngineError::SizingSettingsInvalid)?;
        u128::from(insurance)
            .checked_mul(u128::from(*share))
            .and_then(|scaled| scaled.checked_div(u128::from(BPS)))
            .ok_or(EngineError::MathOverflow)
    }

    fn gap(&self, group: usize) -> EngineResult<u16> {
        self.gap_bps
            .get(group)
            .copied()
            .ok_or(EngineError::SizingSettingsInvalid)
    }
}

/// How far `params` miss the margin rule with a keeper that lags `keeper_steps` price
/// steps: `worst + 1 - room` of section 2.2, zero when the market fits. A seat at
/// maintenance must still hold the penalty after `keeper_steps` moves of `max_move_bps`
/// against it and the funding steps they can reach, charged on the grown notional.
pub fn margin_deficit(params: &MarketParams, keeper_steps: u8) -> EngineResult<u128> {
    let bps = u128::from(BPS);
    let moved = bps
        .checked_add(u128::from(params.max_move_bps))
        .ok_or(EngineError::MathOverflow)?;
    let steps = u32::from(keeper_steps);
    let grown = moved.checked_pow(steps).ok_or(EngineError::MathOverflow)?;
    let base = bps.checked_pow(steps).ok_or(EngineError::MathOverflow)?;
    let lost = grown.checked_sub(base).ok_or(EngineError::MathOverflow)?;
    let period = u128::from(FUNDING_PERIOD.unsigned_abs());
    let interval = u128::from(params.funding_interval.unsigned_abs());
    let window = u128::from(keeper_steps)
        .checked_mul(u128::from(params.min_publish_gap))
        .ok_or(EngineError::MathOverflow)?;
    let funding_steps = window
        .checked_div(interval)
        .and_then(|steps| steps.checked_add(1))
        .ok_or(EngineError::InvalidMarketParams)?;
    let funding = u128::from(params.funding_cap_bps)
        .checked_mul(interval)
        .ok_or(EngineError::MathOverflow)?;
    let worst = period
        .checked_mul(bps)
        .and_then(|scale| scale.checked_mul(lost))
        .zip(
            funding_steps
                .checked_mul(funding)
                .and_then(|charged| charged.checked_mul(grown)),
        )
        .and_then(|(move_part, funding_part)| move_part.checked_add(funding_part))
        .zip(
            u128::from(params.liq_penalty_bps)
                .checked_mul(period)
                .and_then(|scaled| scaled.checked_mul(grown)),
        )
        .and_then(|(so_far, penalty_part)| so_far.checked_add(penalty_part))
        .ok_or(EngineError::MathOverflow)?;
    let room = u128::from(params.mm_bps)
        .checked_mul(period)
        .and_then(|scaled| scaled.checked_mul(base))
        .ok_or(EngineError::MathOverflow)?;
    Ok(worst.saturating_add(1).saturating_sub(room))
}

/// The margin rule at a change from `before` (none at creation) to `after`: refused with
/// `SizingMarginUnfit` when `after` misses the rule by more than `before` did, so a change
/// that does not make a failing market worse is never refused.
pub fn check_margin_change(
    before: Option<&MarketParams>,
    after: &MarketParams,
    keeper_steps: u8,
) -> EngineResult<()> {
    let deficit = margin_deficit(after, keeper_steps)?;
    let previous = match before {
        Some(params) => margin_deficit(params, keeper_steps)?,
        None => 0,
    };
    if deficit > 0 && deficit > previous {
        Err(EngineError::SizingMarginUnfit)
    } else {
        Ok(())
    }
}

/// One perp market as the group rule reads it: its group, its mark in quote atoms per lot
/// (0 while it has none), its open interest cap in lots and its liquidation penalty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exposure {
    pub group: usize,
    pub mark: u64,
    pub open_interest_cap: u64,
    pub liq_penalty_bps: u16,
}

impl Exposure {
    /// What the market can cost the insurance fund when its group gaps `gap_bps` at once:
    /// `ceil(open_interest_cap * mark * (gap_bps - penalty) / 10,000)`, zero when the gap
    /// is not above the penalty.
    pub fn loss(&self, gap_bps: u16) -> EngineResult<u128> {
        let beyond = gap_bps.saturating_sub(self.liq_penalty_bps);
        u128::from(self.open_interest_cap)
            .checked_mul(u128::from(self.mark))
            .and_then(|notional| notional.checked_mul(u128::from(beyond)))
            .and_then(|scaled| scaled.checked_add(BPS_ROUND_UP))
            .and_then(|rounded| rounded.checked_div(u128::from(BPS)))
            .ok_or(EngineError::MathOverflow)
    }

    /// Refused with `SizingCapUnplaced` when the cap is above `UNPLACED_CAP` and the
    /// market has no mark to place it at.
    pub fn check_placed(&self) -> EngineResult<()> {
        if self.mark == 0 && self.open_interest_cap > UNPLACED_CAP {
            Err(EngineError::SizingCapUnplaced)
        } else {
            Ok(())
        }
    }
}

/// What each group can cost the fund, summed over `markets`.
pub fn group_losses(
    settings: &SizingSettings,
    markets: impl IntoIterator<Item = Exposure>,
) -> EngineResult<[u128; GROUPS]> {
    let mut losses = [0u128; GROUPS];
    for market in markets {
        let loss = market.loss(settings.gap(market.group)?)?;
        let total = losses
            .get_mut(market.group)
            .ok_or(EngineError::SizingSettingsInvalid)?;
        *total = total.checked_add(loss).ok_or(EngineError::MathOverflow)?;
    }
    Ok(losses)
}

/// The group rule at a change of one market from `before` to `after`, with every other
/// perp market in `others` and `insurance` the insurance seat's collateral: refused with
/// `SizingCapUnplaced` when `after` cannot be placed, and with `SizingGroupUnfit` when a
/// group's loss after the change is above its allowance and above its loss before it, so
/// lowering a cap is never refused.
pub fn check_group_change(
    settings: &SizingSettings,
    others: &[Exposure],
    before: Exposure,
    after: Exposure,
    insurance: u64,
) -> EngineResult<()> {
    after.check_placed()?;
    if before.group != after.group && after.open_interest_cap > UNPLACED_CAP {
        return Err(EngineError::SizingCapUnplaced);
    }
    let before_losses = group_losses(settings, others.iter().copied().chain([before]))?;
    let after_losses = group_losses(settings, others.iter().copied().chain([after]))?;
    for (group, (was, is)) in before_losses.iter().zip(after_losses.iter()).enumerate() {
        if is > was && *is > settings.allowance(group, insurance)? {
            return Err(EngineError::SizingGroupUnfit);
        }
    }
    Ok(())
}
