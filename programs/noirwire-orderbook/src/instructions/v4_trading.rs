//! The next layout's trading instructions.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{has_market, EngineError, MinimumNotional, Trader, Trading};

use crate::errors::engine;
use crate::instructions::trading::{key_call_of, matched, OrderInput, Placement};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::market::{env, exit_env, MarketAccounts};
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, TapeData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::v4::{page_of, refresh_row, Root4Data, Stats4Data, CORE4, ROOT4_SEED, STATS4_SEED};
use crate::view::seated_index;

/// The accounts of `place_order_v4`, `liquidate_v4` and `liquidate_range_v4`, the same for
/// each, so that no public account's signature list tells an order from a liquidation
/// (DESIGN 1). The remaining accounts are risk pages: exactly the pages of every market the
/// call values and of the market itself, by rising page number (`v4::named_pages`); the
/// page the market's row is in is writable. Once the root record turns the pool on, the
/// sidecar and all eight pool pages follow them, writable, by rising page number
/// (`pool::every_seat_pool`): the call may touch any seat, so it reads every seat whole.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct PlaceOrderV4<'info> {
    pub order_key: Signer<'info>,
    /// CHECK: Its owner is read from its data and its address checked against that owner by the loader.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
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
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [TAPE_SEED, &[market_id]], bump)]
    pub tape: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
}

/// `place_order` on the next layout, through the same matching. An order that opens risk
/// is refused with `FeatureGateClosed` while the core switch is off and with
/// `ExchangePaused` while the exchange is paused. A reduce-only order is neither: it only
/// lowers the seat's position (it never rests, is clipped to the position and is refused
/// where it would grow or flip it, as on the current layout), and clearing a gate never
/// blocks a reduce (docs/next-layout/02-money-margin-and-liquidation.md, M18). While
/// either stop holds, and on a reduce-only market, each fill may only shrink its maker: it
/// is capped where the maker is flat, a resting order whose maker it would grow is skipped
/// and stays on the book, and what is left once matching ends is cancelled
/// (`Trading::Stopped`, docs/next-layout/07-orders-seats-and-trader-calls.md, R1). A perp
/// market's order is valued against every perp market the root record names, each from
/// its risk row in a page the transaction passes, and the traded market from its own
/// accounts. The traded market's row is then rewritten from its accounts, in the same
/// instruction. An order below the market's `min_notional` is refused with
/// `NotionalTooSmall`, a market order valued at the mark and any other at its own price;
/// a reduce-only order that closes the seat's whole position passes at any size.
pub fn place_order_v4(
    ctx: Context<PlaceOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order: OrderInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "place_order_v4")?;
    let (created_mask, perp_mask, trading, home_pages) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        if !order.reduce_only {
            root.require_core()?;
        }
        let stopped = accounts.exchange.paused || root.gates & CORE4 == 0;
        let trading = if stopped {
            Trading::Stopped
        } else {
            Trading::Open
        };
        (root.created_mask, root.perp_mask, trading, root.home_pages)
    };
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let new_order = order.to_engine()?;

    let mut ledger_account = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let trader = Trader {
        seat: seated_index(&view, &ledger_account.seats)?,
        owner: &owner,
    };
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut tape = load_mut::<TapeData>(&accounts.tape, Scope::Market(market_id))?;
    let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;

    let mut risk = RiskTable::next_layout();
    risk.set(market_id, loaded.risk())?;
    if !has_market(created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    let needed = if loaded.is_perp() { perp_mask } else { 0 };
    let (pages, pool_accounts) = split_remaining(ctx.remaining_accounts, home_pages);
    risk.add_pages(pages, created_mask, needed, Some(market_id))?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger_account.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    {
        let env = if new_order.reduce_only {
            exit_env(&accounts.exchange, now, &risk.markets)
        } else {
            env(&accounts.exchange, now, &risk.markets)
        };
        let trading = loaded.trading(trading);
        let mut placement = Placement {
            env: &env,
            trader,
            order: &new_order,
            minimum: MinimumNotional::ClosingExempt,
            trading,
            client_order_id,
            market_id,
            ledger: &mut ledger_account,
            loaded: &mut loaded,
            tape: &mut tape,
            stats: &mut *stats,
            view: &mut view,
            overflow: overflow.as_mut(),
        };
        matched(&mut placement)?;
    }
    refresh_row(page_of(pages, market_id)?, market_id, now, |row| {
        loaded.mirror(row)
    })
}
