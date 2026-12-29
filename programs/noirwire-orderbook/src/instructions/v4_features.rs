//! The next layout's feature switches.

use anchor_lang::prelude::*;

use super::v4_loss::{exchange_waits, MIN_DEAD_AFTER};
use super::v4_triggers::require_heaps_hold;
use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{load_mut, Scope};
use crate::state::{Exchange, EXCHANGE_SEED};
use crate::v4::{
    gates_allowed, Root4Data, ATTACHED_EXITS, GROUP_WAIT, PROFIT_WAIT, ROOT4_SEED, SIZING,
    WIND_DOWN,
};

/// Refuses with `GroupWaitUnsettled` a change of the gates from `root`'s to `gates` that
/// opens the group wait (`Root4Data::require_open`) while profit waits across the
/// exchange at `now` (`exchange_waits`): no page was stamped while it was closed, so a
/// scope read from them would miss what happened then (08, 4.2). `pages` are the risk
/// pages of every perp market the root record names, by rising page number; a change
/// that opens nothing reads neither them nor the clock.
pub(crate) fn require_group_wait_may_open(
    root: &Root4Data,
    gates: u32,
    pages: &[AccountInfo],
    now: impl FnOnce() -> Result<i64>,
) -> Result<()> {
    let opens = |gates| {
        Root4Data { gates, ..*root }
            .require_open(GROUP_WAIT)
            .is_ok()
    };
    if opens(root.gates) || !opens(gates) {
        return Ok(());
    }
    require!(
        !exchange_waits(root, pages, now()?)?,
        OrderbookError::GroupWaitUnsettled
    );
    Ok(())
}

#[derive(Accounts)]
pub struct SetFeaturesV4<'info> {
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

/// Admin only: sets the root record's feature gates to `gates`, which sets or clears each
/// bit. Refused with `InvalidSettings`, changing nothing: a bit this build does not
/// define, so a gate no instruction reads can never be stored as open; more than one
/// newly set bit; and a newly set bit whose prerequisites `gates` leaves clear. Setting
/// attached exits is refused with `HeapShort` unless every perp market the root record
/// names has a heap of two entries a ledger seat, by the capacity the root record
/// publishes (`require_heaps_hold`). Setting the sizing check is refused with
/// `SizingSettingsInvalid` unless the stored sizing settings are within their bounds.
/// Setting the profit wait is refused with `LossSettingsInvalid` until the pool is on,
/// since the principal it reads lives in the sidecar. Setting the wind-down switch is
/// refused with `LossSettingsInvalid` while the dead feed limit is not set. A change that
/// opens the group wait, setting its bit or a prerequisite under a stored bit, is refused
/// with `GroupWaitUnsettled` while profit waits across the exchange, read from the
/// remaining accounts: the risk pages of every perp market the root record names, by
/// rising page number, read only (`require_group_wait_may_open`). Any other change reads
/// none. Clearing any bits is always allowed.
pub fn set_features_v4(ctx: Context<SetFeaturesV4>, gates: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_features_v4")?;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    require!(
        gates_allowed(root.gates, gates),
        OrderbookError::InvalidSettings
    );
    let added = gates & !root.gates;
    if added & ATTACHED_EXITS != 0 {
        require_heaps_hold(&root, accounts.exchange.seat_capacity)?;
    }
    if added & SIZING != 0 {
        root.sizing().check().map_err(engine)?;
    }
    if added & PROFIT_WAIT != 0 {
        require!(root.home_pages != 0, OrderbookError::LossSettingsInvalid);
    }
    if added & WIND_DOWN != 0 {
        require!(
            root.dead_after >= MIN_DEAD_AFTER,
            OrderbookError::LossSettingsInvalid
        );
    }
    require_group_wait_may_open(&root, gates, ctx.remaining_accounts, || {
        Ok(Clock::get()?.unix_timestamp)
    })?;
    root.gates = gates;
    Ok(())
}
