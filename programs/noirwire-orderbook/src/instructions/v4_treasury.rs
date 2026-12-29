//! The next layout's treasury: funding the insurance seat, moving fees to it and paying
//! fees out. Each keeps the admin as its only signer, as on the current layout, and none
//! reads the pause flag, as on the current layout. Only a collection of collateral fees
//! reads a feature gate: the profit wait's.

use anchor_lang::prelude::*;

use noirwire_orderbook_engine::{deposit, Asset, INSURANCE_SEAT};

use crate::custody::{checked_holding, custody_leg, transfer_in};
use crate::errors::{engine, OrderbookError};
use crate::instructions::trader::AssetKind;
use crate::instructions::treasury::{collect, move_fees, FeeAccounts, MoveFees};
use crate::instructions::v4_inbox::CURSOR_SEED;
use crate::instructions::v4_loss::exchange_waits;
use crate::instructions::v4_markets::perp_markets_of;
use crate::instructions::v4_reconcile::{book_insurance, book_outflow, coverage, METER_SEED};
use crate::layout::require_gate;
use crate::loader::{load, load_next_ledger, load_next_ledger_mut, Scope};
use crate::state::{Exchange, EXCHANGE_SEED, LEDGER_SEED};
use crate::v4::{Root4Data, PROFIT_WAIT, ROOT4_SEED};

/// The accounts of `fund_insurance_v4`: those of `fund_insurance`, then the custody meter.
#[derive(Accounts)]
pub struct FundInsuranceV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the admin.
    #[account(mut)]
    pub from: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral inflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
}

/// `fund_insurance` on the next layout: the admin adds collateral to the insurance seat
/// out of the admin's own token account, booked into the custody meter. The part that
/// pays what the seat owed before it may book past the cap, up to `BOOKED_CEILING`; any
/// more is held to the cap (`CustodyCapReached`).
pub fn fund_insurance_v4(ctx: Context<FundInsuranceV4>, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "fund_insurance_v4")?;
    let token = custody_leg(
        &accounts.exchange,
        accounts.exchange.collateral_token,
        &accounts.custody_authority,
        &accounts.custody,
        &accounts.token_program,
    )?;
    checked_holding(&accounts.from, &token.mint, accounts.admin.key)?;
    {
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut seats = ledger.engine();
        deposit(&mut seats, INSURANCE_SEAT, Asset::Collateral, amount).map_err(engine)?;
    }
    let owed_before = owed_before(accounts, amount)?;
    book_insurance(&accounts.meter, amount, owed_before)?;
    transfer_in(&accounts.from, &accounts.custody, &accounts.admin, amount)
}

/// What the insurance seat owed before `amount` reached it: the amount less its collateral
/// now, when that is positive.
fn owed_before(accounts: &FundInsuranceV4, amount: u64) -> Result<u64> {
    let ledger = load_next_ledger(&accounts.exchange, &accounts.ledger)?;
    let seat = usize::try_from(INSURANCE_SEAT).map_err(|_| OrderbookError::MathOverflow)?;
    let after = ledger
        .seats
        .get(seat)
        .ok_or(OrderbookError::AccountMissing)?
        .collateral;
    let owed = i128::from(amount).saturating_sub(i128::from(after)).max(0);
    u64::try_from(owed).map_err(|_| error!(OrderbookError::MathOverflow))
}

/// `move_fees_to_insurance` on the next layout, with its accounts: collected perp fees go
/// from the fee seat to the insurance seat. Nothing leaves custody.
pub fn move_fees_to_insurance_v4(ctx: Context<MoveFees>, amount: u64) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "move_fees_to_insurance_v4")?;
    move_fees(ctx.accounts, load_next_ledger_mut, amount)
}

/// The accounts of `collect_fees_v4`: those of `collect_fees` and the root record. The
/// remaining accounts are exactly the risk pages that hold the rows of the perp markets
/// the root record names, by rising page number.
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral outflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// the unswept credit that covers the meter beside custody.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// Refuses with `ProfitWaiting` a collection of collateral fees while the profit wait is
/// open and profit waits across the exchange at `now` (`exchange_waits`), read from
/// `pages`, the risk pages of every perp market the root record names. The fee seat is
/// paid from every market, so it waits as a seat bound to every group does, whatever bit
/// 15 says (08, 4.2). Spot fees carry no perp profit, and with the profit wait closed
/// nothing is read, the clock included.
pub(crate) fn require_fees_free(
    root4: &AccountInfo,
    pages: &[AccountInfo],
    asset: AssetKind,
    now: impl FnOnce() -> Result<i64>,
) -> Result<()> {
    if !matches!(asset, AssetKind::Collateral) {
        return Ok(());
    }
    let root = load::<Root4Data>(root4, Scope::Global)?;
    if root.require_open(PROFIT_WAIT).is_err() {
        return Ok(());
    }
    require!(
        !exchange_waits(&root, pages, now()?)?,
        OrderbookError::ProfitWaiting
    );
    Ok(())
}

/// `collect_fees` on the next layout: the admin takes collected fees out of the fee seat
/// and custody, with every perp market's shortfall and source health read from its risk
/// row. Collateral is refused while any of them records a shortfall or is not healthy,
/// and, while the profit wait is open, with `ProfitWaiting` while profit waits across the
/// exchange (`require_fees_free`). A collateral payout is booked out of the custody meter,
/// and refused with `CustodyShort` while custody and the cursor's unswept credit hold
/// less than the meter books.
pub fn collect_fees_v4(ctx: Context<CollectFeesV4>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "collect_fees_v4")?;
    require_fees_free(&accounts.root4, ctx.remaining_accounts, asset, || {
        Ok(Clock::get()?.unix_timestamp)
    })?;
    let (token_index, _) = asset.resolve(&accounts.exchange);
    let covered = coverage(
        &accounts.exchange,
        &accounts.custody,
        &accounts.cursor,
        token_index,
    )?;
    collect(
        &FeeAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_markets_of(&accounts.root4, ctx.remaining_accounts, 0),
        load_next_ledger_mut,
        asset,
        amount,
    )?;
    book_outflow(&accounts.meter, amount, covered)
}
