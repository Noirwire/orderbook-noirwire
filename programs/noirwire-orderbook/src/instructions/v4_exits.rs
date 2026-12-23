//! The next layout's exits: cancelling orders and withdrawing. None reads the feature
//! gates or the pause flag, so a trader can always leave.

use anchor_lang::prelude::*;

use crate::instructions::trader::{keyed_owner, withdraw_core, AssetKind, WithdrawAccounts};
use crate::instructions::trading::{cancel_one, cancel_seat_orders, key_call_of};
use crate::layout::require_gate;
use crate::loader::{load, load_next_ledger_mut, Scope};
use crate::market::MarketAccounts;
use crate::risk::RiskTable;
use crate::state::{
    Exchange, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED, VIEW_SEED,
};
use crate::v4::{Root4Data, ROOT4_SEED};

/// The accounts of `cancel_order_v4`, `cancel_all_v4` and `sync_view_v4`.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct CancelV4<'info> {
    pub order_key: Signer<'info>,
    /// CHECK: Its owner is read from its data and its address checked against that owner by the loader.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
}

impl<'info> CancelV4<'info> {
    pub(crate) fn market(&self, market_id: u8) -> Result<MarketAccounts<'_>> {
        MarketAccounts::load(&self.market, &self.book, &self.price_feed, market_id)
    }
}

/// `cancel_order` on the next layout: the same cancel of one resting order by its
/// sequence number, with an order that is not on the book answered in the result.
pub fn cancel_order_v4(
    ctx: Context<CancelV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order_seq: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_order_v4")?;
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    cancel_one(
        &mut ledger,
        &mut view,
        &owner,
        || accounts.market(market_id),
        client_order_id,
        order_seq,
    )
}

/// `cancel_all` on the next layout: the same cancel of up to `max_cancels` of the
/// trader's resting orders on one market.
pub fn cancel_all_v4(
    ctx: Context<CancelV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    max_cancels: u32,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_all_v4")?;
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    cancel_seat_orders(
        &mut ledger,
        &mut view,
        &owner,
        || accounts.market(market_id),
        client_order_id,
        max_cancels,
    )
}

/// The next layout's risk table for a withdrawal or a move between balances: every perp
/// market the root record names, each from its row in the risk pages `pages`, which are
/// exactly the pages of those markets by rising page number. A perp market whose page is
/// not among them is refused, so a debit is never valued without a market the seat may
/// hold a position on.
pub(crate) fn perp_rows(root4: &AccountInfo, pages: &[AccountInfo]) -> Result<RiskTable> {
    let root = load::<Root4Data>(root4, Scope::Global)?;
    let mut risk = RiskTable::next_layout();
    risk.add_pages(pages, root.created_mask, root.perp_mask, None)?;
    Ok(risk)
}

/// The accounts of `withdraw_v4`. The remaining accounts are exactly the risk pages that
/// hold the rows of the perp markets, by rising page number.
#[derive(Accounts)]
pub struct WithdrawV4<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the owner.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// `withdraw` on the next layout: the same rules, with every perp market valued from its
/// risk row, as `place_order_v4` values them. A withdrawal that would leave the seat
/// under initial margin is refused.
pub fn withdraw_v4(ctx: Context<WithdrawV4>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "withdraw_v4")?;
    let owner = accounts.owner.key();
    withdraw_core(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_rows(&accounts.root4, ctx.remaining_accounts),
        load_next_ledger_mut,
        &owner,
        false,
        asset,
        amount,
    )
}

/// The accounts of `withdraw_by_key_v4`, as `withdraw_v4`'s but signed by an order key.
#[derive(Accounts)]
pub struct WithdrawByKeyV4<'info> {
    pub order_key: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The loader derives its address from its stored owner.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: Checked against registered custody seeds.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Checked against registered custody.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Must be the owner's associated token account.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Checked by custody_leg.
    pub token_program: UncheckedAccount<'info>,
}

/// `withdraw_by_key` on the next layout: the expiry is accepted and the key consumed,
/// then `withdraw_v4`'s rules, paying the owner's associated token account only.
pub fn withdraw_by_key_v4(
    ctx: Context<WithdrawByKeyV4>,
    expires_at: i64,
    replacement: Pubkey,
    asset: AssetKind,
    amount: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "withdraw_by_key_v4")?;
    let owner = keyed_owner(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    withdraw_core(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_rows(&accounts.root4, ctx.remaining_accounts),
        load_next_ledger_mut,
        &owner,
        true,
        asset,
        amount,
    )
}
