//! The next layout's trading instructions.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    has_market, order_may_claim, order_needs_isolated_margin, session_trading, EngineError, Env,
    MinimumNotional, Trader, Trading, TriggerHeap,
};

use crate::errors::engine;
use crate::instructions::trading::{key_call_of, matched, OrderInput, Placement};
use crate::instructions::v4_attached_exits::{
    exits_after, exits_before, order_exits, split_published_heap, ExitsBefore, ExitsCall,
};
use crate::instructions::v4_funding::{move_house, settle_market, HouseCount};
use crate::instructions::v4_loss::profit_wait_of;
use crate::instructions::v4_sessions::stored_session;
use crate::instructions::v4_triggers::{published_steps, ExitSpecInput};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::market::{env, exit_env, MarketAccounts};
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, TapeData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::v4::{
    page_of, refresh_row, Root4Data, Stats4Data, ATTACHED_EXITS, CORE4, ISOLATED_MARGIN,
    NEW_CLAIMS, ROOT4_SEED, STATS4_SEED,
};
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
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`. Pass it
    /// writable whenever the root record lists one: the call is refused with
    /// `MarketExtMissing` otherwise, though this declaration does not mark it `mut`.
    pub market_ext: UncheckedAccount<'info>,
}

/// `place_order` on the next layout, through the same matching. An order that opens risk
/// is refused with `FeatureGateClosed` while the core switch is off and with
/// `ExchangePaused` while the exchange is paused. A reduce-only order is neither: it only
/// lowers the seat's position (it never rests, is clipped to the position and is refused
/// where it would grow or flip it, as on the current layout), and clearing a gate never
/// blocks a reduce (docs/next-layout/02-money-margin-and-liquidation.md, M18). While
/// either stop holds, and on a reduce-only market, each fill may only shrink its maker: it
/// is capped where the maker is flat, a resting order whose maker it would grow is skipped
/// and stays on the book, unless the order's budget ends on it among the first ten it
/// skipped, which go as a fired close's would, and what is left once matching ends is
/// cancelled (`Trading::Stopped`, docs/next-layout/07-orders-seats-and-trader-calls.md, R1
/// and 3.6). A perp
/// market's order is valued against every perp market the root record names, each from
/// its risk row in a page the transaction passes, and the traded market from its own
/// accounts. The traded market's row is then rewritten from its accounts, in the same
/// instruction. An order below the market's `min_notional` is refused with
/// `NotionalTooSmall`, a market order valued at the mark and any other at its own price;
/// a reduce-only order that closes the seat's whole position passes at any size. An order
/// that would claim a position slot on a perp market, one that is not reduce-only from a
/// seat holding no slot of the market, is refused with `FeatureGateClosed` while gate bit
/// 1, `new_claims`, is off (docs/next-layout/06-cutover-gates-and-instruction-index.md, 3.2).
/// An order that opens or adds to a position may carry up to eight exits, `exits`, while
/// gate bit 2, `attached_exits`, is on; its exits are judged before it runs and given to
/// what it did, each sized to the lots it opens (`v4_attached_exits`). Every order on a
/// market with a published heap names that heap last, after the pool accounts, whether or
/// not it carries exits, since its fills arm the exits of the makers it fills.
pub fn place_order_v4(
    ctx: Context<PlaceOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order: OrderInput,
    exits: Vec<ExitSpecInput>,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "place_order_v4")?;
    let specs = order_exits(exits, order.reduce_only)?;
    let (created_mask, perp_mask, trading, home_pages, extended, heaped, stamp, wait) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        if !order.reduce_only {
            root.require_core()?;
        }
        if !specs.is_empty() {
            root.require_open(ATTACHED_EXITS)?;
        }
        let stopped = accounts.exchange.paused || root.gates & CORE4 == 0;
        let trading = if stopped {
            Trading::Stopped
        } else {
            Trading::Open
        };
        let extended = has_market(root.market_ext_mask, market_id);
        (
            root.created_mask,
            root.perp_mask,
            trading,
            root.home_pages,
            extended,
            published_steps(&root, usize::from(market_id)) != 0,
            root.page_stamp(),
            profit_wait_of(&root),
        )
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
    let (remaining, mut heap_data) =
        split_published_heap(ctx.remaining_accounts, heaped, market_id)?;
    let mut heap = heap_data
        .as_mut()
        .map(|data| TriggerHeap::open(data).map_err(engine))
        .transpose()?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut tape = load_mut::<TapeData>(&accounts.tape, Scope::Market(market_id))?;
    let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;

    let mut risk = RiskTable::next_layout();
    if !has_market(created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    let needed = if loaded.is_perp() { perp_mask } else { 0 };
    let (pages, pool_accounts) = split_remaining(remaining, home_pages);
    risk.add_pages(pages, created_mask, needed, Some(market_id))?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger_account.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    if let Some(store) = overflow.as_mut() {
        store.set_group_waits(risk.group_waits(perp_mask, now, wait)?);
    }
    crate::instructions::v4_triggers::open_places(&accounts.root4, market_id, overflow.as_mut())?;
    if order_may_claim(
        &ledger_account.seats,
        overflow.as_ref(),
        trader.seat,
        loaded.as_engine().params,
        new_order.reduce_only,
    )
    .map_err(engine)?
    {
        load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(NEW_CLAIMS)?;
    }
    if order_needs_isolated_margin(
        &ledger_account.seats,
        overflow.as_ref(),
        trader.seat,
        loaded.as_engine().params,
        new_order.reduce_only,
    )
    .map_err(engine)?
    {
        load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(ISOLATED_MARGIN)?;
    }
    let exits_call = ExitsCall {
        seats: &mut ledger_account.seats,
        overflow: overflow.as_mut(),
        loaded: &mut loaded,
        view: &mut view,
        trader,
        now,
        client_order_id,
    };
    let attached = match exits_before(
        heap.as_mut(),
        specs,
        accounts.exchange.seat_capacity,
        &new_order,
        exits_call,
    )? {
        ExitsBefore::Refused => return Ok(()),
        ExitsBefore::None => None,
        ExitsBefore::Planned(exits) => Some(exits),
    };
    settle_market(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.book,
        market_id,
        &mut loaded,
        now,
    )?;
    risk.set(market_id, loaded.risk())?;
    {
        let max_steps = u32::from(accounts.exchange.place_steps(extended));
        let env = if new_order.reduce_only {
            exit_env(&accounts.exchange, now, &risk.markets)
        } else {
            env(&accounts.exchange, now, &risk.markets)
        };
        let env = Env { max_steps, ..env };
        let trading = session_trading(
            stored_session(pages, market_id)?,
            new_order.reduce_only,
            loaded.trading(trading),
        )
        .map_err(engine)?;
        let house = HouseCount::before(
            &accounts.root4,
            &ledger_account.seats,
            overflow.as_ref(),
            market_id,
        )?;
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
            metered: true,
            heap: heap.as_mut(),
        };
        matched(&mut placement)?;
        let house_lots = house.moved(&ledger_account.seats, overflow.as_ref())?;
        move_house(
            &accounts.root4,
            &accounts.market_ext,
            &accounts.exchange,
            market_id,
            &mut loaded,
            now,
            house_lots,
        )?;
    }
    if let Some(exits) = attached {
        let exits_call = ExitsCall {
            seats: &mut ledger_account.seats,
            overflow: overflow.as_mut(),
            loaded: &mut loaded,
            view: &mut view,
            trader,
            now,
            client_order_id,
        };
        exits_after(exits, heap.as_mut(), exits_call)?;
    }
    refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
        loaded.mirror(row)
    })
}

#[cfg(test)]
mod tests {
    const SOURCE: &str = include_str!("v4_trading.rs");

    fn place_order_v4() -> &'static str {
        let start = SOURCE.find("pub fn place_order_v4(").unwrap();
        let rest = &SOURCE[start..];
        &rest[..rest.find("\n}\n").unwrap()]
    }

    fn at(body: &str, call: &str) -> usize {
        body.find(call)
            .unwrap_or_else(|| panic!("place_order_v4 never calls {call}"))
    }

    #[test]
    fn place_order_v4_names_the_markets_heap_whenever_it_is_published() {
        let body = place_order_v4();
        assert!(body.contains("published_steps(&root, usize::from(market_id)) != 0"));
        assert!(
            at(body, "split_published_heap(") < at(body, "MarketAccounts::load("),
            "the heap is checked before the book is read"
        );
        assert!(
            body.contains("heap: heap.as_mut(),"),
            "the match arms the exits its fills give lots, whatever the order carries"
        );
    }

    #[test]
    fn an_order_its_exits_refuse_moves_no_clock_and_writes_no_public_account() {
        let body = place_order_v4();
        assert!(
            at(body, "exits_before(") < at(body, "settle_market("),
            "the exits are judged before the market's funding clock is settled"
        );
        let refused = &body[at(body, "ExitsBefore::Refused =>")..at(body, "ExitsBefore::None =>")];
        assert_eq!(
            refused.split_whitespace().collect::<String>(),
            "ExitsBefore::Refused=>returnOk(()),",
            "a refused order returns with its result in the trader's view alone"
        );
    }
}
