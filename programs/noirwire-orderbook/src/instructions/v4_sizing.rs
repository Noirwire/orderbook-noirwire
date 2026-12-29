//! The next layout's sizing check (`docs/next-layout/08-loss-bounds.md`, section 2): the
//! admin's sizing settings, the checks a perp market's creation and limit change run
//! while gate bit 10 is set, and the checks of its change of group, one of which runs
//! whatever the bits.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    check_group_change, check_margin_change, group_of, EngineError, Exposure, MarketParams,
    RiskRow, SizingSettings, GROUPS, INSURANCE_SEAT, KIND_PERP, UNPLACED_CAP,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::v4_loss::profit_wait_of;
use crate::layout::require_gate;
use crate::loader::{load_mut, load_next_ledger, Scope};
use crate::state::{Exchange, EXCHANGE_SEED};
use crate::v4::{each_row, Root4Data, ROOT4_SEED};

/// The sizing settings as `set_sizing_v4` takes them: the keeper's planned latency in
/// price steps, and each group's planned gap and share of the insurance fund in basis
/// points, crypto, stocks with the index, then metals.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct SizingSettingsV4 {
    pub keeper_steps: u8,
    pub gap_bps: [u16; GROUPS],
    pub share_bps: [u16; GROUPS],
}

impl From<SizingSettingsV4> for SizingSettings {
    fn from(settings: SizingSettingsV4) -> Self {
        SizingSettings {
            keeper_steps: settings.keeper_steps,
            gap_bps: settings.gap_bps,
            share_bps: settings.share_bps,
        }
    }
}

#[derive(Accounts)]
pub struct SetSizingV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: writes the sizing settings to the root record. Settings
/// outside their bounds are `SizingSettingsInvalid` and change nothing. No market is
/// checked against the new figures here; each is at its next checked change.
pub fn set_sizing_v4(ctx: Context<SetSizingV4>, settings: SizingSettingsV4) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_sizing_v4")?;
    let settings = SizingSettings::from(settings);
    settings.check().map_err(engine)?;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.set_sizing(&settings);
    Ok(())
}

/// A perp market created while the check is on: its margins against the rule, and a cap
/// of one lot at most, since it has no mark to place a larger one at.
pub(crate) fn check_created(root: &Root4Data, params: &MarketParams) -> Result<()> {
    let Some(settings) = root.sizing_on() else {
        return Ok(());
    };
    if params.kind != KIND_PERP {
        return Ok(());
    }
    check_margin_change(None, params, settings.keeper_steps).map_err(engine)?;
    if params.open_interest_cap > UNPLACED_CAP {
        return Err(engine(EngineError::SizingCapUnplaced));
    }
    Ok(())
}

/// A perp market's limits changed from `before` to `after` while the check is on, at its
/// own `mark`: the margin rule, then the group rule against every other perp market's row
/// and the insurance seat. `named` is the ledger, then the risk pages of every perp market
/// the root record names, by rising page number.
pub(crate) fn check_limits_change(
    root: &Root4Data,
    exchange: &Exchange,
    named: &[AccountInfo],
    market_id: u8,
    mark: u64,
    before: &MarketParams,
    after: &MarketParams,
) -> Result<()> {
    let Some(settings) = root.sizing_on() else {
        return Ok(());
    };
    if after.kind != KIND_PERP {
        return Ok(());
    }
    check_margin_change(Some(before), after, settings.keeper_steps).map_err(engine)?;
    let (ledger, pages) = named.split_first().ok_or(ErrorCode::AccountNotEnoughKeys)?;
    let insurance = insurance_of(exchange, ledger)?;
    let mut others = Vec::new();
    let mut asset_class = None;
    each_row(
        pages,
        root.created_mask,
        root.perp_mask,
        root.perp_mask,
        |id, row| {
            if id == market_id {
                asset_class = Some(row.asset_class);
            } else {
                others.push(row.exposure()?);
            }
            Ok(())
        },
    )?;
    let group =
        group_of(asset_class.ok_or(engine(EngineError::RiskRowMissing))?).map_err(engine)?;
    let exposure = |params: &MarketParams| Exposure {
        group,
        mark,
        open_interest_cap: params.open_interest_cap,
        liq_penalty_bps: params.liq_penalty_bps,
    };
    check_group_change(
        &settings,
        &others,
        exposure(before),
        exposure(after),
        insurance,
    )
    .map_err(engine)
}

/// A perp market's extension takes `asset_class` in place of `stored`, its row being `row`
/// at `now`; a class of the same group moves nothing. While the sizing check is on, a move
/// takes the market's exposure between groups, which neither group checked, so it is
/// `SizingCapUnplaced` while the cap is above one lot. Whatever the bits, a move would
/// also take the row's pending loss out of its group's profit wait, so it is
/// `GroupChangeUnsettled` while the row has an incident, a record, a debt mark or an
/// `owing` mark, or is inside the wait after the last of them.
pub(crate) fn check_group_move(
    root: &Root4Data,
    params: &MarketParams,
    stored: u8,
    asset_class: u8,
    row: &RiskRow,
    now: i64,
) -> Result<()> {
    if params.kind != KIND_PERP
        || group_of(stored).map_err(engine)? == group_of(asset_class).map_err(engine)?
    {
        return Ok(());
    }
    if root.sizing_on().is_some() && params.open_interest_cap > UNPLACED_CAP {
        return Err(engine(EngineError::SizingCapUnplaced));
    }
    let wait_ends = row
        .settled_at
        .saturating_add(i64::from(profit_wait_of(root)));
    require!(
        !row.is_unsettled() && row.owing == 0 && now >= wait_ends,
        OrderbookError::GroupChangeUnsettled
    );
    Ok(())
}

/// The insurance seat's collateral, zero when it is below zero.
fn insurance_of(exchange: &Exchange, ledger: &AccountInfo) -> Result<u64> {
    let ledger = load_next_ledger(exchange, ledger)?;
    let seat = usize::try_from(INSURANCE_SEAT)
        .ok()
        .and_then(|at| ledger.seats.get(at))
        .ok_or(engine(EngineError::SeatNotOpen))?;
    Ok(u64::try_from(seat.collateral).unwrap_or(0))
}
