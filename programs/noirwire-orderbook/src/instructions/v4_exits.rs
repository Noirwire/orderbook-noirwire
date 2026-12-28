//! The next layout's exits: cancelling orders and withdrawing. No feature gate and not
//! the pause flag refuses one, so a trader can always leave; bit 9 `sessions` only lets a
//! withdrawal value more positions.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{Hold, MAX_OPEN_ORDERS};

use crate::errors::OrderbookError;
use crate::instructions::trader::{
    keyed_owner, withdraw_core, AssetKind, SeatPool, WithdrawAccounts,
};
use crate::instructions::trading::{
    cancel_one_in, cancel_seat_orders_in, key_call_of, move_between_balances, TransferInput,
};
use crate::instructions::v4_funding::MarketExtData;
use crate::instructions::v4_inbox::CURSOR_SEED;
use crate::instructions::v4_loss::{
    principal_sidecar, require_transfer_free, withdraw_loss, write_principal,
};
use crate::instructions::v4_reconcile::{book_outflow, coverage, METER_SEED};
use crate::layout::require_gate;
use crate::loader::{load, load_market_ref, load_next_ledger_mut, Scope};
use crate::market::MarketAccounts;
use crate::pool::{
    carries_tag, named_pool, read_sidecar, seats_of, sidecar_rows, split_remaining, PoolAccounts,
    SIDECAR_SEED,
};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, ViewData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED, VIEW_SEED,
};
use crate::v4::{Root4Data, ROOT4_SEED, SESSIONS};

/// The accounts of `cancel_order_v4`, `cancel_all_v4` and `sync_view_v4`: those of
/// `place_order_v4`, with its flags, so no public account's signature list tells a cancel
/// or a sync from an order. The tape, the statistics and the extension are named and never
/// read or written. The remaining accounts are the risk pages an order on the market names,
/// skipped unread, then, if any, the sidecar and the pool pages the seat's slots live on
/// (`pool::named_pool`); a seat that holds a position in the pool must name them for a
/// cancel, or the call is refused with `ChainIncomplete`.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct CancelV4<'info> {
    pub order_key: Signer<'info>,
    /// CHECK: Its owner is read from its data and its address checked against that owner by the loader.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// where the risk pages end.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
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
    /// CHECK: The market's tape, named writable as `place_order_v4` names it. Neither read
    /// nor written nor checked: a client that names another account sets only its own call
    /// apart.
    #[account(mut)]
    pub tape: UncheckedAccount<'info>,
    /// CHECK: The statistics, named writable as `place_order_v4` names them. Neither read nor
    /// written nor checked.
    #[account(mut)]
    pub stats4: UncheckedAccount<'info>,
    /// CHECK: The market's extension, named as `place_order_v4` names it, writable when the
    /// root record lists one. Neither read nor checked.
    pub market_ext: UncheckedAccount<'info>,
}

impl<'info> CancelV4<'info> {
    pub(crate) fn market(&self, market_id: u8) -> Result<MarketAccounts<'_>> {
        MarketAccounts::load(&self.market, &self.book, &self.price_feed, market_id)
    }
}

/// The pool accounts among a cancel's or a sync's `remaining` accounts, after the risk
/// pages an order on the market names, which are skipped unread; the root record `root4`
/// says whether the pool is on.
pub(crate) fn cancel_pool_accounts<'a, 'info>(
    root4: &AccountInfo,
    remaining: &'a [AccountInfo<'info>],
) -> Result<&'a [AccountInfo<'info>]> {
    let home_pages = load::<Root4Data>(root4, Scope::Global)?.home_pages;
    Ok(split_remaining(remaining, home_pages).1)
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
    let pool_accounts = cancel_pool_accounts(&accounts.root4, ctx.remaining_accounts)?;
    let mut pool = named_pool(pool_accounts, ledger.seats.len(), false)?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    cancel_one_in(
        &mut ledger,
        &mut view,
        &owner,
        || accounts.market(market_id),
        overflow.as_mut(),
        client_order_id,
        order_seq,
    )
}

/// Refuses a `cancel_all_v4` limit of 0 or above `MAX_OPEN_ORDERS`, every order a seat can
/// rest on one market, with `CancelLimitInvalid`.
pub(crate) fn require_cancel_limit(max_cancels: u32) -> Result<()> {
    let within =
        usize::try_from(max_cancels).is_ok_and(|limit| (1..=MAX_OPEN_ORDERS).contains(&limit));
    require!(within, OrderbookError::CancelLimitInvalid);
    Ok(())
}

/// `cancel_all` on the next layout: the same cancel of up to `max_cancels` of the
/// trader's resting orders on one market, where `max_cancels` is 1 to 32.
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
    require_cancel_limit(max_cancels)?;
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let pool_accounts = cancel_pool_accounts(&accounts.root4, ctx.remaining_accounts)?;
    let mut pool = named_pool(pool_accounts, ledger.seats.len(), false)?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    cancel_seat_orders_in(
        &mut ledger,
        &mut view,
        &owner,
        || accounts.market(market_id),
        overflow.as_mut(),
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

/// A call's remaining accounts on the caller's own seat split into the risk pages of every
/// perp market (`perp_rows`) and the pool accounts it names after them, loaded, if any.
pub(crate) fn own_seat_accounts<'a, 'info>(
    root4: &AccountInfo,
    ledger: &AccountInfo,
    remaining: &'a [AccountInfo<'info>],
) -> Result<(&'a [AccountInfo<'info>], Option<PoolAccounts<'a, 'info>>)> {
    let home_pages = load::<Root4Data>(root4, Scope::Global)?.home_pages;
    let (pages, pool_accounts) = split_remaining(remaining, home_pages);
    let pool = named_pool(pool_accounts, seats_of(ledger)?, false)?;
    Ok((pages, pool))
}

/// `transfer_between_balances_v4` once its order key is used, at `now`: the move between
/// the seat's collateral and its spot balance, every perp market valued from its row in
/// the risk pages that open `remaining`, every position at a fresh mark. Once the pool is
/// on, the sidecar, writable, comes first after the risk pages (`PrincipalUnnamed`
/// otherwise), and the seat's principal moves with the money
/// (`docs/next-layout/08-loss-bounds.md`, 4.1): down as a collateral withdrawal moves it
/// for a move out of collateral, which is refused while profit waits, and up as a
/// collateral deposit moves it for a move in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn transfer_next(
    exchange: &Exchange,
    root4: &AccountInfo,
    ledger: &AccountInfo,
    view: &mut ViewData,
    owner: &[u8; 32],
    now: i64,
    remaining: &[AccountInfo],
    client_order_id: u64,
    transfer: TransferInput,
) -> Result<()> {
    let root = *load::<Root4Data>(root4, Scope::Global)?;
    let (pages, pool_accounts) = split_remaining(remaining, root.home_pages);
    let (sidecar, _) = principal_sidecar(&root, pool_accounts)?;
    require_transfer_free(&root, pages, transfer.to_collateral, now)?;
    {
        let mut pool = named_pool(pool_accounts, seats_of(ledger)?, false)?;
        let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
        let mut seats = load_next_ledger_mut(exchange, ledger)?;
        move_between_balances(
            exchange,
            &mut seats,
            view,
            owner,
            now,
            || perp_rows(root4, pages),
            overflow.as_mut(),
            client_order_id,
            transfer,
        )?;
    }
    match sidecar {
        Some(sidecar) => write_principal(
            sidecar,
            exchange,
            ledger,
            view.seat,
            transfer.amount,
            transfer.to_collateral,
        ),
        None => Ok(()),
    }
}

/// The accounts of `withdraw_v4`. The sidecar, whose row says whether the seat still
/// lists an exit, is read only once the root record has turned the pool on, so before
/// that it need not exist; it is named read only, since the rollup refuses a writable
/// account that does not exist, and writable when the call names pool pages. Once the
/// pool is on, a collateral withdrawal, and a spot one that gives the seat back, write the
/// seat's principal to it and so name it writable (`PrincipalUnnamed` otherwise). The
/// remaining accounts are exactly the risk pages that hold the rows of the perp markets,
/// by rising page number, then, once the pool is on, optionally the pool pages the
/// seat's slots live on. A seat that holds a position in the pool must name them, or the
/// call is refused with `ChainIncomplete`. While bit 9 `sessions` is set, the call may
/// name last the extensions of markets it holds a position on, read only, so a
/// wound-down one is valued at its settlement price (`withdrawal_valuation`).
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
    /// CHECK: Read only once the pool is on, and then checked by the loader against its
    /// seeds, tag, size and readiness.
    #[account(seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral outflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// the unswept credit that covers the meter beside custody.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// `withdraw` on the next layout: the same rules, with every perp market valued from its
/// risk row, as `place_order_v4` values them, except that while bit 9 `sessions` is set
/// a position whose mark is not fresh is valued at a frozen mark or a settlement price,
/// its profit counted as zero (`withdrawal_valuation`). A withdrawal that would leave the
/// seat under initial margin is refused. A collateral withdrawal is booked out of the
/// custody meter, and refused with `CustodyShort` while custody and the cursor's unswept
/// credit hold less than the meter books.
pub fn withdraw_v4<'info>(
    ctx: Context<'info, WithdrawV4<'info>>,
    asset: AssetKind,
    amount: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "withdraw_v4")?;
    let owner = accounts.owner.key();
    let (token_index, _) = asset.resolve(&accounts.exchange);
    let covered = coverage(
        &accounts.exchange,
        &accounts.custody,
        &accounts.cursor,
        token_index,
    )?;
    withdraw_next(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        &accounts.root4,
        &accounts.sidecar,
        ctx.remaining_accounts,
        &owner,
        false,
        asset,
        amount,
    )?;
    book_outflow(&accounts.meter, amount, covered)
}

/// RULES 6, 9 and 11 on the next layout, for both withdrawals: every perp market valued
/// from its row in the risk pages that open `remaining`. Once the root record turns the
/// pool on, the seat's exit lists are read from `sidecar`, so a withdrawal that empties
/// a seat that lists no exit gives the seat back whether or not it names a pool page,
/// and the principal is written back after it (`WithdrawLoss::after_payout`);
/// pool pages named after the risk pages bring the seat's overflow positions, and
/// without them a seat that holds any is refused with `ChainIncomplete`. While bit 9
/// `sessions` is set, a position whose mark is not fresh is valued as
/// `withdrawal_valuation` says.
#[allow(clippy::too_many_arguments)]
fn withdraw_next<'info>(
    accounts: &WithdrawAccounts<'_, 'info>,
    root4: &AccountInfo<'info>,
    sidecar: &AccountInfo<'info>,
    remaining: &[AccountInfo<'info>],
    owner: &Pubkey,
    require_ata: bool,
    asset: AssetKind,
    amount: u64,
) -> Result<()> {
    let root = *load::<Root4Data>(root4, Scope::Global)?;
    let home_pages = root.home_pages;
    let (settlement_prices, remaining) = withdrawal_valuation(&root, remaining)?;
    let (pages, pool_pages) = split_remaining(remaining, home_pages);
    let loss = withdraw_loss(
        &root,
        pages,
        sidecar,
        accounts.exchange,
        accounts.ledger,
        accounts.view,
        owner,
    )?;
    let hold = valued_hold(loss.hold(), settlement_prices.as_deref());
    let risk_of = || perp_rows(root4, pages);
    let withdrawn = |seat_pool| {
        withdraw_core(
            accounts,
            risk_of,
            load_next_ledger_mut,
            owner,
            require_ata,
            asset,
            amount,
            seat_pool,
            &hold,
        )
    };
    if home_pages == 0 {
        return withdrawn(SeatPool::Off);
    }
    let seats = seats_of(accounts.ledger)?;
    if pool_pages.is_empty() {
        {
            let data = read_sidecar(sidecar, seats)?;
            withdrawn(SeatPool::Lists(sidecar_rows(&data)?))?;
        }
    } else {
        let mut pool = PoolAccounts::load_apart(sidecar, pool_pages, seats)?;
        let mut store = pool.store()?;
        withdrawn(SeatPool::Named(&mut store))?;
    }
    loss.after_payout(sidecar, accounts.ledger, accounts.exchange, asset, amount)
}

/// How a withdrawal values a cross position whose mark is not fresh
/// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5, "Withdrawals, as
/// built"), and the remaining accounts left once it has read its own. While bit 9
/// `sessions` is clear: None, and `remaining` as it is, so every position needs a fresh
/// mark. While it is set: a closed market's frozen mark, and the settlement price, by
/// market id, of each wound-down market whose extension the call names after every
/// other remaining account. Each extension is checked by the loader as the market's
/// own, and one not wound down gives 0, its market valued as any other.
pub(crate) fn withdrawal_valuation<'a, 'info>(
    root: &Root4Data,
    remaining: &'a [AccountInfo<'info>],
) -> Result<(Option<Vec<u64>>, &'a [AccountInfo<'info>])> {
    if root.require_open(SESSIONS).is_err() {
        return Ok((None, remaining));
    }
    let named = remaining
        .iter()
        .rev()
        .take_while(|account| carries_tag::<MarketExtData>(account))
        .count();
    let (rest, exts) = remaining.split_at(remaining.len() - named);
    let mut prices = Vec::new();
    for ext in exts {
        let (market_id, record) = load_market_ref::<MarketExtData>(ext)?;
        let id = usize::from(market_id);
        if prices.len() <= id {
            prices.resize(id + 1, 0);
        }
        prices[id] = record.wind_down.price;
    }
    Ok((Some(prices), rest))
}

/// `hold` with what `withdrawal_valuation` read: the valuation marks on, with
/// `settlement_prices`, when it read any; as it is otherwise.
pub(crate) fn valued_hold<'a>(hold: Hold<'a>, settlement_prices: Option<&'a [u64]>) -> Hold<'a> {
    Hold {
        valuation_marks: settlement_prices.is_some(),
        settlement_prices: settlement_prices.unwrap_or_default(),
        ..hold
    }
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
    /// CHECK: Read only once the pool is on, and then checked by the loader against its
    /// seeds, tag, size and readiness.
    #[account(seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral outflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// the unswept credit that covers the meter beside custody.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// `withdraw_by_key` on the next layout: the expiry is accepted and the key consumed,
/// then `withdraw_v4`'s rules, paying the owner's associated token account only.
pub fn withdraw_by_key_v4<'info>(
    ctx: Context<'info, WithdrawByKeyV4<'info>>,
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
    let (token_index, _) = asset.resolve(&accounts.exchange);
    let covered = coverage(
        &accounts.exchange,
        &accounts.custody,
        &accounts.cursor,
        token_index,
    )?;
    withdraw_next(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        &accounts.root4,
        &accounts.sidecar,
        ctx.remaining_accounts,
        &owner,
        true,
        asset,
        amount,
    )?;
    book_outflow(&accounts.meter, amount, covered)
}
