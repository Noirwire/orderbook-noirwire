//! The next layout's feature switches.

use anchor_lang::prelude::*;

use crate::errors::OrderbookError;
use crate::layout::require_gate;
use crate::loader::{load_mut, Scope};
use crate::state::{Exchange, EXCHANGE_SEED};
use crate::v4::{Root4Data, FEATURES, ROOT4_SEED};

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
/// bit. A bit this build does not define is refused with `InvalidSettings`, so a gate no
/// instruction reads can never be stored as open.
pub fn set_features_v4(ctx: Context<SetFeaturesV4>, gates: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_features_v4")?;
    require!(gates & !FEATURES == 0, OrderbookError::InvalidSettings);
    load_mut::<Root4Data>(&accounts.root4, Scope::Global)?.gates = gates;
    Ok(())
}
