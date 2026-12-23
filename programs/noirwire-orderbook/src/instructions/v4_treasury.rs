//! The next layout's treasury: funding the insurance seat, moving fees to it and paying
//! fees out. Each keeps the admin as its only signer, as on the current layout, and none
//! reads the feature gates or the pause flag, as on the current layout.

use anchor_lang::prelude::*;

use crate::errors::OrderbookError;
use crate::instructions::trader::{insure, AssetKind, FundInsurance};
use crate::instructions::treasury::{collect, move_fees, FeeAccounts, MoveFees};
use crate::instructions::v4_markets::perp_markets_of;
use crate::layout::require_gate;
use crate::loader::load_next_ledger_mut;
use crate::state::{Exchange, EXCHANGE_SEED, LEDGER_SEED};
use crate::v4::ROOT4_SEED;

/// `fund_insurance` on the next layout, with its accounts: the admin adds collateral to the
/// insurance seat out of the admin's own token account.
pub fn fund_insurance_v4(ctx: Context<FundInsurance>, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "fund_insurance_v4")?;
    insure(accounts, load_next_ledger_mut, amount)
}

/// `move_fees_to_insurance` on the next layout, with its accounts: collected perp fees go
/// from the fee seat to the insurance seat. Nothing leaves custody.
pub fn move_fees_to_insurance_v4(ctx: Context<MoveFees>, amount: u64) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "move_fees_to_insurance_v4")?;
    move_fees(ctx.accounts, load_next_ledger_mut, amount)
}

/// The accounts of `collect_fees_v4`: those of `collect_fees` and the root record. The
/// remaining accounts are risk pages, in any order and each at most once, together holding
/// the row of every perp market the root record names.
#[derive(Accounts)]
pub struct CollectFeesV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the registered mint, never a custody account; the admin chooses it.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// `collect_fees` on the next layout: the admin takes collected fees out of the fee seat
/// and custody, with every perp market's shortfall and source health read from its risk
/// row. Collateral is refused while any of them records a shortfall or is not healthy.
pub fn collect_fees_v4(ctx: Context<CollectFeesV4>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "collect_fees_v4")?;
    collect(
        &FeeAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_markets_of(&accounts.root4, ctx.remaining_accounts),
        load_next_ledger_mut,
        asset,
        amount,
    )
}
