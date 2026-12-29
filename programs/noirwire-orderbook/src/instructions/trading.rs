use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use core::cell::RefMut;
use noirwire_orderbook_engine::{
    self as engine_api, AccountsOutcome, AccountsRequest, Asset, EngineError, Env, Fill, Fills,
    Journal, JournalEntry, LiquidationOutcome, LiquidationRequest, LiquidationStatus, MarketKind,
    MarketMut, MinimumNotional, NewOrder, OrderType, OverflowStore, RangeOutcome, RangeRequest,
    Seat, SeatSnapshot, SeatWork, Side, Trader, Trading, TriggerHeap, LIQUIDATION_JOURNAL_ENTRIES,
};

use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{
    load_ledger, load_ledger_mut, load_mut, load_triggers_mut, load_view_mut, open_book,
    LedgerAccount, Scope,
};
use crate::market::{env, MarketAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, OrderResult, Statistics, StatsData, TapeData, TapeFill, ViewData,
    ACCOUNTS_MARKET_SHIFT, ACCOUNTS_NAMED_BIT, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED,
    MAX_EXPIRY_AHEAD, PRICE_SEED, RANGE_MARKET_UNITS, RANGE_PASS_UNITS, RANGE_SKIP_UNITS,
    RANGE_VALUE_UNITS, RESULT_CANCEL, RESULT_CANCEL_ALL, RESULT_LIQUIDATE,
    RESULT_LIQUIDATE_ACCOUNTS, RESULT_LIQUIDATE_RANGE, RESULT_SYNC, RESULT_TRANSFER, STATS_SEED,
    STATUS_DONE, STATUS_LIQUIDATOR_SLOTS_FULL, STATUS_NOTHING_TO_LIQUIDATE, STATUS_REFUSED,
    TAPE_FILLS, TAPE_SEED, TRIGGER_SEED,
};
use crate::view::{
    is_seated, note_trigger_status, placed, push_result, refresh_seat, refused, seated_index,
    unseat, use_order_key,
};

/// RULES 3.0: the clock, once the expiry it is measured against is accepted.
/// This runs before anything else an order-key instruction does, including the
/// key swap, so a refused instruction leaves the key live.
pub(crate) fn now_before(expires_at: i64) -> Result<i64> {
    let now = Clock::get()?.unix_timestamp;
    require!(now <= expires_at, OrderbookError::Expired);
    let ahead = expires_at
        .checked_sub(now)
        .ok_or(OrderbookError::MathOverflow)?;
    require!(ahead <= MAX_EXPIRY_AHEAD, OrderbookError::ExpiryTooFar);
    Ok(now)
}

/// RULES 3.0: what every order-key instruction does first. The expiry is
/// accepted, then the view the key acts on is loaded and the key consumed.
/// Returns the clock, the view for the result, and the owner the engine sees. What
/// acts on a seat then asks `seated_index` of the ledger it loads, which refuses a view
/// that holds none with `NotSeated` before the engine runs; `sync_view` alone repairs one.
pub(crate) fn key_call<'a>(
    accounts: &'a OrderKeyCall<'_>,
    expires_at: i64,
    replacement: &Pubkey,
) -> Result<(i64, RefMut<'a, ViewData>, [u8; 32])> {
    key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        replacement,
    )
}

/// `key_call` for the order key `order_key` acting on the view account `view`.
pub(crate) fn key_call_of<'a>(
    view: &'a AccountInfo<'_>,
    order_key: &Pubkey,
    expires_at: i64,
    replacement: &Pubkey,
) -> Result<(i64, RefMut<'a, ViewData>, [u8; 32])> {
    let now = now_before(expires_at)?;
    let mut view = load_view_mut(view)?;
    use_order_key(&mut view, order_key, replacement)?;
    let owner = view.owner;
    Ok((now, view, owner))
}

/// RULES 8: what a liquidator asks for, tried blind against seat `target`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct LiquidationInput {
    pub target: u32,
    pub size: u64,
    /// The worst liquidation price the liquidator accepts: the highest when
    /// buying a long target's position, the lowest when selling into a short one's.
    pub worst_price: u64,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct OrderInput {
    /// 0 bid, 1 ask.
    pub side: u8,
    /// 0 limit, 1 post only, 2 immediate or cancel, 3 market.
    pub order_type: u8,
    pub price: u64,
    pub size: u64,
    pub secret: [u8; 16],
    pub reduce_only: bool,
    /// RULES 4: when a resting remainder stops being valid, unix seconds; zero for never.
    pub expiry: i64,
}

impl OrderInput {
    pub(crate) fn to_engine(self) -> Result<NewOrder> {
        let side = match self.side {
            0 => Side::Bid,
            1 => Side::Ask,
            _ => return Err(OrderbookError::InvalidOrderFlags.into()),
        };
        let order_type = match self.order_type {
            0 => OrderType::Limit,
            1 => OrderType::PostOnly,
            2 => OrderType::ImmediateOrCancel,
            3 => OrderType::Market,
            _ => return Err(OrderbookError::InvalidOrderFlags.into()),
        };
        Ok(NewOrder {
            side,
            order_type,
            price: self.price,
            size: self.size,
            secret: self.secret,
            reduce_only: self.reduce_only,
            expiry: self.expiry,
        })
    }
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct TransferInput {
    pub to_collateral: bool,
    pub spot_token: u8,
    pub amount: u64,
}

/// The accounts of every instruction an order key signs, the same for each,
/// so that no public account's signature list tells one kind from another
/// (DESIGN 1). The remaining accounts are the perp markets other than
/// `market`, as `risk.rs` describes.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct OrderKeyCall<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [TAPE_SEED, &[market_id]], bump)]
    pub tape: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [STATS_SEED], bump)]
    pub stats: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id,
    /// by the two instructions that read it. Writable in all of them, so none stands apart.
    #[account(mut, seeds = [TRIGGER_SEED, &[market_id]], bump)]
    pub triggers: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct ExtendCompute {}

/// Does nothing. A transaction that asks for no compute gets 200,000 units
/// for each instruction of a program, so an order-key instruction sent with
/// this one may use 400,000 without naming the compute budget program, which
/// would set its transaction apart from every other order-key transaction.
pub fn extend_compute(_ctx: Context<ExtendCompute>) -> Result<()> {
    Ok(())
}

/// RULES 2 to 6 through the engine. A refusal that depends on the book is
/// written to the view as an outcome; every other refusal is an error that
/// changes nothing.
pub fn place_order(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order: OrderInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "place_order")?;
    let (now, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let new_order = order.to_engine()?;

    let mut ledger_account = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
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
    let mut stats = load_mut::<StatsData>(&accounts.stats, Scope::Global)?;

    let mut risk = RiskTable::new();
    risk.set(market_id, loaded.risk())?;
    risk.add_remaining(ctx.remaining_accounts)?;
    if loaded.is_perp() {
        risk.require_all(accounts.exchange.perp_markets)?;
    }
    let env = env(&accounts.exchange, now, &risk.markets);
    let mut placement = Placement {
        env: &env,
        trader,
        order: &new_order,
        minimum: MinimumNotional::EveryOrderAtItsPrice,
        trading: Trading::Open,
        client_order_id,
        market_id,
        ledger: &mut ledger_account,
        loaded: &mut loaded,
        tape: &mut tape,
        stats: &mut *stats,
        view: &mut view,
        overflow: None,
        metered: false,
        heap: None,
    };
    matched(&mut placement)
}

/// Everything the match needs, handed over by reference so the frame that
/// holds the fills is its own: the runtime allows 4 KB per frame.
pub(crate) struct Placement<'a, 'b, 'l, 'o, 'h> {
    pub env: &'a Env<'a>,
    pub trader: Trader<'a>,
    pub order: &'a NewOrder,
    pub minimum: MinimumNotional,
    pub trading: Trading,
    pub client_order_id: u64,
    pub market_id: u8,
    pub ledger: &'a mut LedgerAccount<'l>,
    pub loaded: &'a mut MarketAccounts<'b>,
    pub tape: &'a mut TapeData,
    pub stats: &'a mut dyn Statistics,
    pub view: &'a mut ViewData,
    /// The pool, on the next layout once it is on: every seat the match touches is read
    /// with its overflow positions, and a fifth market takes a slot.
    pub overflow: Option<&'a mut OverflowStore<'o>>,
    /// Whether the match spends the unit budget of `env.max_steps` steps
    /// (`engine_api::place_order_within`).
    pub metered: bool,
    /// The market's heap, on the next layout once the root record publishes one: a fill
    /// arms its maker's exits there.
    pub heap: Option<&'a mut TriggerHeap<'h>>,
}

#[inline(never)]
pub(crate) fn matched(placement: &mut Placement<'_, '_, '_, '_, '_>) -> Result<()> {
    let is_perp = placement.loaded.is_perp();
    let market_id = placement.market_id;
    let mut entries = vec![
        JournalEntry::zeroed();
        engine_api::place_journal_entries(
            placement.env.max_steps,
            placement.trading,
            placement.order.reduce_only,
        )
        .ok_or(OrderbookError::MathOverflow)?
    ];
    let mut journal = Journal::new(&mut entries);
    let mut fills = Fills::new();
    let mut market = placement.loaded.as_engine();
    let ledger = &mut *placement.ledger;
    let outcome = {
        engine_api::place_order_within(
            &mut ledger.engine(),
            &mut market,
            &mut journal,
            placement.overflow.as_deref_mut(),
            placement.env,
            placement.trader,
            placement.order,
            placement.minimum,
            placement.trading,
            placement.metered,
            placement.heap.as_deref_mut(),
            &mut fills,
        )
        .map_err(engine)?
    };
    record_fills(
        placement.tape,
        placement.stats,
        market_id,
        fills.as_slice(),
        placement.env.now,
    )?;
    if is_perp {
        publish_open_interest(placement.stats, market_id, market.book.open_interest)?;
    }
    placement.stats.count_order();
    snapshot(
        &ledger.seats,
        &market,
        placement.overflow.as_deref(),
        placement.trader,
        &mut placement.view.snapshot,
    )?;
    push_result(placement.view, placed(placement.client_order_id, &outcome))
}

/// The trader's seat and orders on `market` into `out`, and the seat's position there when
/// it keeps it in the pool.
fn snapshot(
    seats: &[Seat],
    market: &MarketMut<'_>,
    overflow: Option<&OverflowStore<'_>>,
    trader: Trader<'_>,
    out: &mut SeatSnapshot,
) -> Result<()> {
    engine_api::snapshot_seat(seats, market, overflow, trader, out).map_err(engine)
}

/// Appends each fill to the public tape and moves the public counters.
pub(crate) fn record_fills(
    tape: &mut TapeData,
    stats: &mut dyn Statistics,
    market_id: u8,
    fills: &[Fill],
    now: i64,
) -> Result<()> {
    let market = usize::from(market_id);
    for fill in fills {
        let at = usize::try_from(tape.written % TAPE_FILLS as u64)
            .map_err(|_| OrderbookError::CounterOverflow)?;
        tape.fills[at] = TapeFill {
            fill_seq: fill.fill_seq,
            price: fill.price,
            size: fill.size,
            time: now,
            maker_receipt: fill.maker_receipt,
            taker_receipt: fill.taker_receipt,
            taker_side: match fill.taker_side {
                Side::Bid => 0,
                Side::Ask => 1,
            },
            _padding: [0; 7],
        };
        tape.written = tape
            .written
            .checked_add(1)
            .ok_or(OrderbookError::CounterOverflow)?;
        tape.last_price = fill.price;
        tape.last_fill_seq = fill.fill_seq;
        stats.count_fill(market, fill.price, fill.size)?;
    }
    Ok(())
}

/// RULES 6: the public open interest of a perp market is the figure its book
/// keeps, the total long size in lots.
pub(crate) fn publish_open_interest(
    stats: &mut dyn Statistics,
    market_id: u8,
    open_interest: u64,
) -> Result<()> {
    *stats
        .open_interest_of(market_id)
        .ok_or(OrderbookError::InvalidMarketParams)? = open_interest;
    Ok(())
}

pub(crate) fn result(client_order_id: u64, kind: u8) -> OrderResult {
    OrderResult {
        client_order_id,
        kind,
        status: STATUS_DONE,
        ..OrderResult::default()
    }
}

/// RULES 5: cancels one resting order by its sequence number. An order that is
/// not on the book, whoever it belonged to, is an outcome: whether a sequence
/// number is still resting is a fact about the book.
pub fn cancel_order(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order_seq: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_order")?;
    let (_, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    cancel_one(
        &mut ledger,
        &mut view,
        &owner,
        || {
            MarketAccounts::load(
                &accounts.market,
                &accounts.book,
                &accounts.price_feed,
                market_id,
            )
        },
        client_order_id,
        order_seq,
    )
}

/// What `cancel_order` and `cancel_order_v4` do once the key is used and the ledger is
/// loaded: refuses a view that holds no seat, then loads the market with `market`,
/// cancels the seat's order `order_seq`, snapshots the seat into the view and records
/// the result there.
pub(crate) fn cancel_one<'m>(
    ledger: &mut LedgerAccount,
    view: &mut ViewData,
    owner: &[u8; 32],
    market: impl FnOnce() -> Result<MarketAccounts<'m>>,
    client_order_id: u64,
    order_seq: u64,
) -> Result<()> {
    cancel_one_in(
        ledger,
        view,
        owner,
        market,
        None,
        client_order_id,
        order_seq,
    )
}

/// `cancel_one` with the pool when the call names it: an order on a market the seat keeps
/// in the pool updates that position, and gives its slot back when it was all it held.
pub(crate) fn cancel_one_in<'m>(
    ledger: &mut LedgerAccount,
    view: &mut ViewData,
    owner: &[u8; 32],
    market: impl FnOnce() -> Result<MarketAccounts<'m>>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    client_order_id: u64,
    order_seq: u64,
) -> Result<()> {
    let trader = Trader {
        seat: seated_index(view, &ledger.seats)?,
        owner,
    };
    let mut loaded = market()?;
    let mut market = loaded.as_engine();
    let cancelled = engine_api::cancel_order(
        &mut ledger.engine(),
        &mut market,
        overflow.as_deref_mut(),
        trader,
        order_seq,
    );
    let outcome = match cancelled {
        Ok(()) => OrderResult {
            order_seq,
            cancelled: 1,
            ..result(client_order_id, RESULT_CANCEL)
        },
        Err(EngineError::OrderNotFound) => OrderResult {
            order_seq,
            ..refused(
                client_order_id,
                RESULT_CANCEL,
                STATUS_REFUSED,
                EngineError::OrderNotFound.code() as u16,
                0,
            )
        },
        Err(error) => return Err(engine(error)),
    };
    snapshot(
        &ledger.seats,
        &market,
        overflow.as_deref(),
        trader,
        &mut view.snapshot,
    )?;
    push_result(view, outcome)
}

/// Cancels up to `max_cancels` of the trader's resting orders on one market.
pub fn cancel_all(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    max_cancels: u32,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_all")?;
    let (_, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    cancel_seat_orders(
        &mut ledger,
        &mut view,
        &owner,
        || {
            MarketAccounts::load(
                &accounts.market,
                &accounts.book,
                &accounts.price_feed,
                market_id,
            )
        },
        client_order_id,
        max_cancels,
    )
}

/// What `cancel_all` and `cancel_all_v4` do once the key is used and the ledger is
/// loaded: refuses a view that holds no seat, then loads the market with `market`,
/// cancels up to `max_cancels` of the seat's orders there, snapshots the seat into the
/// view and records the result there.
pub(crate) fn cancel_seat_orders<'m>(
    ledger: &mut LedgerAccount,
    view: &mut ViewData,
    owner: &[u8; 32],
    market: impl FnOnce() -> Result<MarketAccounts<'m>>,
    client_order_id: u64,
    max_cancels: u32,
) -> Result<()> {
    cancel_seat_orders_in(
        ledger,
        view,
        owner,
        market,
        None,
        client_order_id,
        max_cancels,
    )
}

/// `cancel_seat_orders` with the pool when the call names it, as `cancel_one_in`.
pub(crate) fn cancel_seat_orders_in<'m>(
    ledger: &mut LedgerAccount,
    view: &mut ViewData,
    owner: &[u8; 32],
    market: impl FnOnce() -> Result<MarketAccounts<'m>>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    client_order_id: u64,
    max_cancels: u32,
) -> Result<()> {
    let trader = Trader {
        seat: seated_index(view, &ledger.seats)?,
        owner,
    };
    let mut loaded = market()?;
    let mut market = loaded.as_engine();
    let cancelled = engine_api::cancel_all(
        &mut ledger.engine(),
        &mut market,
        overflow.as_deref_mut(),
        trader,
        max_cancels,
    )
    .map_err(engine)?;
    snapshot(
        &ledger.seats,
        &market,
        overflow.as_deref(),
        trader,
        &mut view.snapshot,
    )?;
    push_result(
        view,
        OrderResult {
            cancelled: u64::from(cancelled),
            ..result(client_order_id, RESULT_CANCEL_ALL)
        },
    )
}

/// Copies the seat and the open orders on one market into the view, keeping the seat
/// the view records. A view that holds no seat, or whose seat was released and maybe
/// taken by another owner, is repaired instead: no index and a snapshot of nothing.
/// Security: nothing but this ever clears the index, and it succeeds either way, so a
/// client can always find out whether it holds a seat without moving any money.
/// On a perp market it also lays the status of the seat's two triggers there into the
/// reserve of the snapshot, as of this call.
pub fn sync_view(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "sync_view")?;
    let (now, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let ledger = load_ledger(&accounts.exchange, &accounts.ledger)?;
    let Some(mut loaded) = snapshot_view(
        &mut view,
        &ledger.seats,
        &owner,
        || {
            MarketAccounts::load(
                &accounts.market,
                &accounts.book,
                &accounts.price_feed,
                market_id,
            )
        },
        None,
    )?
    else {
        return push_result(&mut view, result(client_order_id, RESULT_SYNC));
    };
    let usable_mark = loaded.risk().usable_mark(now);
    let market = loaded.as_engine();
    if market.params.check().map_err(engine)? == MarketKind::Perp {
        let mut data = load_triggers_mut(&accounts.triggers, market_id)?;
        let seat = ledger
            .seats
            .get(view.seat as usize)
            .ok_or(OrderbookError::SeatOutOfRange)?;
        note_trigger_status(
            &mut view,
            market_id,
            &open_book(&mut data)?,
            seat,
            market.params,
            usable_mark,
            now,
        )?;
    }
    push_result(&mut view, result(client_order_id, RESULT_SYNC))
}

/// What `sync_view` and `sync_view_v4` do once the key is used and the ledger is loaded.
/// A view that holds no seat, or whose seat was released and maybe taken by another
/// owner, is repaired (no index, a snapshot of nothing) and no market is loaded. Otherwise
/// the market is loaded with `market` and the seat and its orders there are copied into
/// the view; the market is returned for what the layout adds to the snapshot.
pub(crate) fn snapshot_view<'m>(
    view: &mut ViewData,
    seats: &[Seat],
    owner: &[u8; 32],
    market: impl FnOnce() -> Result<MarketAccounts<'m>>,
    overflow: Option<&OverflowStore<'_>>,
) -> Result<Option<MarketAccounts<'m>>> {
    if !is_seated(view, seats) {
        unseat(view);
        return Ok(None);
    }
    let trader = Trader {
        seat: view.seat,
        owner,
    };
    let mut loaded = market()?;
    snapshot(
        seats,
        &loaded.as_engine(),
        overflow,
        trader,
        &mut view.snapshot,
    )?;
    Ok(Some(loaded))
}

/// RULES 8 through the engine. Every refusal is an outcome, because each one
/// would otherwise tell the caller something about the target's seat.
pub fn liquidate(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    request: LiquidationInput,
) -> Result<()> {
    let LiquidationInput {
        target,
        size,
        worst_price,
    } = request;
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "liquidate")?;
    let (now, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let trader = Trader {
        seat: seated_index(&view, &ledger.seats)?,
        owner: &owner,
    };
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut stats = load_mut::<StatsData>(&accounts.stats, Scope::Global)?;
    let mut risk = RiskTable::new();
    risk.set(market_id, loaded.risk())?;
    risk.add_remaining(ctx.remaining_accounts)?;
    risk.require_all(accounts.exchange.perp_markets)?;
    let env = env(&accounts.exchange, now, &risk.markets);
    liquidated_once(
        &mut Liquidation {
            env: &env,
            liquidator: trader,
            client_order_id,
            market_id,
            ledger: &mut ledger,
            loaded: &mut loaded,
            stats: &mut *stats,
            view: &mut view,
            overflow: None,
            rules: engine_api::LossRules::default(),
            tally: engine_api::LossTally::default(),
            seat_units: None,
        },
        &LiquidationRequest {
            target,
            size,
            worst_price,
        },
    )
}

/// Everything a liquidation needs once its accounts are loaded, whichever layout it runs
/// under, handed over by reference so the frame that holds the journal is its own.
pub(crate) struct Liquidation<'a, 'b, 'l, 'o> {
    pub env: &'a Env<'a>,
    pub liquidator: Trader<'a>,
    pub client_order_id: u64,
    pub market_id: u8,
    pub ledger: &'a mut LedgerAccount<'l>,
    pub loaded: &'a mut MarketAccounts<'b>,
    pub stats: &'a mut dyn Statistics,
    pub view: &'a mut ViewData,
    /// The pool, on the next layout once it is on: the target and the liquidator are read
    /// with their overflow positions, and either may take or give back a slot.
    pub overflow: Option<&'a mut OverflowStore<'o>>,
    /// The loss rules the next layout's gates turn on; none on the current layout.
    pub rules: engine_api::LossRules,
    /// What the call did under them, for its caller to record.
    pub tally: engine_api::LossTally,
    /// The compute a range may spend on its seats before it ends at the next: on the next
    /// layout `RANGE_SEAT_UNITS`, so a range fits one transaction however many seats it
    /// is asked for; none on the current layout, whose keeper sizes its ranges.
    pub seat_units: Option<u64>,
}

/// What a range pays for its next seat, `markets` the markets a valuation of it reads or
/// zero for one passed over (`RANGE_PASS_UNITS`, `RANGE_VALUE_UNITS`).
fn seat_cost(markets: usize) -> u64 {
    if markets == 0 {
        return RANGE_PASS_UNITS;
    }
    let markets = u64::try_from(markets).unwrap_or(u64::MAX);
    RANGE_MARKET_UNITS
        .saturating_mul(markets)
        .saturating_add(RANGE_VALUE_UNITS)
}

/// What an account-wide sweep pays for a step: `RANGE_SKIP_UNITS` for a seat it reads
/// nothing of, else what a range pays (`seat_cost`).
fn work_cost(work: SeatWork) -> u64 {
    match work {
        SeatWork::Skipped => RANGE_SKIP_UNITS,
        SeatWork::Passed => seat_cost(0),
        SeatWork::Valued(markets) => seat_cost(markets),
    }
}

/// RULES 8 through the engine against one target, and the liquidator's view records the
/// outcome. Every refusal that depends on the target is an outcome.
#[inline(never)]
pub(crate) fn liquidated_once(
    liquidation: &mut Liquidation<'_, '_, '_, '_>,
    request: &LiquidationRequest,
) -> Result<()> {
    let mut entries = vec![JournalEntry::zeroed(); LIQUIDATION_JOURNAL_ENTRIES];
    let mut journal = Journal::new(&mut entries);
    let mut market = liquidation.loaded.as_engine();
    let ledger = &mut *liquidation.ledger;
    let (outcome, tally) = engine_api::liquidate_with(
        &mut ledger.engine(),
        &mut market,
        &mut journal,
        liquidation.overflow.as_deref_mut(),
        liquidation.env,
        liquidation.liquidator,
        request,
        &liquidation.rules,
    )
    .map_err(engine)?;
    liquidation.tally = tally;
    if outcome.status == LiquidationStatus::Liquidated {
        // Security: a liquidation moves no public volume or fill counter, so
        // a prober cannot read its success from the stats. Open interest is
        // public and has to stay true, so the book's figure is published, and
        // it does move when the liquidator's own position offsets what it
        // takes over.
        publish_open_interest(
            liquidation.stats,
            liquidation.market_id,
            market.book.open_interest,
        )?;
    }
    snapshot(
        &ledger.seats,
        &market,
        liquidation.overflow.as_deref(),
        liquidation.liquidator,
        &mut liquidation.view.snapshot,
    )?;
    push_result(
        liquidation.view,
        liquidated(liquidation.client_order_id, &outcome)?,
    )
}

/// RULES 8 through the engine over a range of seats, and the liquidator's view records
/// the takeovers, summed. Every target the sweep passes over stays blind.
#[inline(never)]
pub(crate) fn swept_range(
    liquidation: &mut Liquidation<'_, '_, '_, '_>,
    request: &RangeRequest,
) -> Result<()> {
    let mut entries = vec![JournalEntry::zeroed(); LIQUIDATION_JOURNAL_ENTRIES];
    let mut journal = Journal::new(&mut entries);
    let mut market = liquidation.loaded.as_engine();
    let ledger = &mut *liquidation.ledger;
    let mut left = liquidation.seat_units;
    let (outcome, tally) = engine_api::liquidate_range_metered(
        &mut ledger.engine(),
        &mut market,
        &mut journal,
        liquidation.overflow.as_deref_mut(),
        liquidation.env,
        liquidation.liquidator,
        request,
        &liquidation.rules,
        &mut |markets| match left.as_mut() {
            None => true,
            Some(left) => left
                .checked_sub(seat_cost(markets))
                .map(|after| *left = after)
                .is_some(),
        },
    )
    .map_err(engine)?;
    liquidation.tally = tally;
    if outcome.taken > 0 {
        publish_open_interest(
            liquidation.stats,
            liquidation.market_id,
            market.book.open_interest,
        )?;
    }
    snapshot(
        &ledger.seats,
        &market,
        liquidation.overflow.as_deref(),
        liquidation.liquidator,
        &mut liquidation.view.snapshot,
    )?;
    push_result(
        liquidation.view,
        swept(liquidation.client_order_id, &outcome),
    )
}

/// What a liquidator asks of an account-wide sweep
/// (docs/next-layout/02-money-margin-and-liquidation.md, 10.8).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct AccountsInput {
    /// The first seat index to try.
    pub start: u32,
    /// How many seats from `start` to try.
    pub count: u16,
    /// For the seat at `start`, the first market still to try.
    pub from_market: u8,
    /// The most lots to take over from each target on the market the call acts on.
    pub size: u64,
    /// The worst liquidation price the liquidator accepts there, as in `LiquidationInput`.
    pub worst_price: u64,
    /// The sweep ends after this many takeovers.
    pub max_takeovers: u8,
}

impl AccountsInput {
    pub(crate) fn to_engine(self) -> AccountsRequest {
        AccountsRequest {
            range: RangeRequest {
                start: self.start,
                count: self.count,
                size: self.size,
                worst_price: self.worst_price,
                max_takeovers: self.max_takeovers,
            },
            from_market: self.from_market,
        }
    }
}

/// RULES 8 through the engine over a range of seats, each valued once for all its markets,
/// and the liquidator's view records the takeovers, summed, and where the next call goes
/// on. Every target the sweep passes over stays blind.
#[inline(never)]
pub(crate) fn swept_accounts(
    liquidation: &mut Liquidation<'_, '_, '_, '_>,
    request: &AccountsRequest,
) -> Result<()> {
    let mut entries = vec![JournalEntry::zeroed(); LIQUIDATION_JOURNAL_ENTRIES];
    let mut journal = Journal::new(&mut entries);
    let mut market = liquidation.loaded.as_engine();
    let ledger = &mut *liquidation.ledger;
    let mut left = liquidation.seat_units;
    let (outcome, tally) = engine_api::liquidate_accounts_metered(
        &mut ledger.engine(),
        &mut market,
        &mut journal,
        liquidation.overflow.as_deref_mut(),
        liquidation.env,
        liquidation.liquidator,
        request,
        &liquidation.rules,
        &mut |work| match left.as_mut() {
            None => true,
            Some(left) => left
                .checked_sub(work_cost(work))
                .map(|after| *left = after)
                .is_some(),
        },
    )
    .map_err(engine)?;
    liquidation.tally = tally;
    if outcome.range.taken > 0 {
        publish_open_interest(
            liquidation.stats,
            liquidation.market_id,
            market.book.open_interest,
        )?;
    }
    snapshot(
        &ledger.seats,
        &market,
        liquidation.overflow.as_deref(),
        liquidation.liquidator,
        &mut liquidation.view.snapshot,
    )?;
    push_result(
        liquidation.view,
        swept_account_wide(liquidation.client_order_id, &outcome),
    )
}

/// What the liquidator's view records for an account-wide sweep: a range's sums, with
/// `order_seq` packed as `RESULT_LIQUIDATE_ACCOUNTS` says.
fn swept_account_wide(client_order_id: u64, outcome: &AccountsOutcome) -> OrderResult {
    let named = if outcome.named { ACCOUNTS_NAMED_BIT } else { 0 };
    let market = u64::from(outcome.next_market) << ACCOUNTS_MARKET_SHIFT;
    OrderResult {
        order_seq: u64::from(outcome.range.next_start) | market | named,
        kind: RESULT_LIQUIDATE_ACCOUNTS,
        ..swept(client_order_id, &outcome.range)
    }
}

/// The result status of an engine liquidation status that is the liquidator's own state:
/// the engine's code, except that the liquidator's full slots are 9. The engine's 8
/// is a status the result already uses for every outcome that depends on the target.
fn result_status(status: LiquidationStatus) -> u8 {
    match status {
        LiquidationStatus::LiquidatorSlotsFull => STATUS_LIQUIDATOR_SLOTS_FULL,
        other => other.code(),
    }
}

/// What the liquidator's view records. `filled` is the lots taken over at
/// `filled_notional`, `cancelled` the target's orders removed, `fee` what
/// insurance and the fee seat paid together and `rested` what they could not
/// cover. Security: the
/// outcomes that say something about the target without anything having
/// happened (no such seat, no position, not below maintenance, and a worst
/// price that is only compared once the target is below maintenance) are all
/// written as the same result with every number zero.
fn liquidated(client_order_id: u64, outcome: &LiquidationOutcome) -> Result<OrderResult> {
    let status = match outcome.status {
        LiquidationStatus::Liquidated
        | LiquidationStatus::StalePrice
        | LiquidationStatus::LiquidatorMarginInsufficient
        | LiquidationStatus::LiquidatorSlotsFull => result_status(outcome.status),
        LiquidationStatus::TargetSeatNotOpen
        | LiquidationStatus::NoPosition
        | LiquidationStatus::NotLiquidatable
        | LiquidationStatus::WorstPriceExceeded => {
            return Ok(OrderResult {
                status: STATUS_NOTHING_TO_LIQUIDATE,
                ..result(client_order_id, RESULT_LIQUIDATE)
            })
        }
    };
    let notional = u128::from(outcome.price)
        .checked_mul(u128::from(outcome.liquidated))
        .and_then(|value| u64::try_from(value).ok())
        .ok_or(OrderbookError::MathOverflow)?;
    let covered = outcome
        .insurance_paid
        .checked_add(outcome.fee_seat_paid)
        .ok_or(OrderbookError::MathOverflow)?;
    Ok(OrderResult {
        filled: outcome.liquidated,
        filled_notional: notional,
        cancelled: u64::from(outcome.orders_cancelled),
        fee: covered,
        rested: outcome.uncovered,
        order_seq: outcome.penalty_to_insurance,
        status,
        ..result(client_order_id, RESULT_LIQUIDATE)
    })
}

/// RULES 8: what a liquidator asks of a sweep over a range of seats.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct RangeInput {
    /// The first seat index to try.
    pub start: u32,
    /// How many seats from `start` to try.
    pub count: u16,
    /// The most lots to take over from each target.
    pub size: u64,
    /// The worst liquidation price the liquidator accepts, as in `LiquidationInput`.
    pub worst_price: u64,
    /// The sweep ends after this many takeovers.
    pub max_takeovers: u8,
}

/// RULES 8 through the engine, over a range of seats: `liquidate` against each
/// target in turn. The accounts are `liquidate`'s. Every target the sweep passes
/// over stays blind: only the liquidator's own takeovers, summed, are written.
pub fn liquidate_range(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    request: RangeInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "liquidate_range")?;
    let (now, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let trader = Trader {
        seat: seated_index(&view, &ledger.seats)?,
        owner: &owner,
    };
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut stats = load_mut::<StatsData>(&accounts.stats, Scope::Global)?;
    let mut risk = RiskTable::new();
    risk.set(market_id, loaded.risk())?;
    risk.add_remaining(ctx.remaining_accounts)?;
    risk.require_all(accounts.exchange.perp_markets)?;
    let env = env(&accounts.exchange, now, &risk.markets);
    swept_range(
        &mut Liquidation {
            env: &env,
            liquidator: trader,
            client_order_id,
            market_id,
            ledger: &mut ledger,
            loaded: &mut loaded,
            stats: &mut *stats,
            view: &mut view,
            overflow: None,
            rules: engine_api::LossRules::default(),
            tally: engine_api::LossTally::default(),
            seat_units: None,
        },
        &request.to_engine(),
    )
}

impl RangeInput {
    pub(crate) fn to_engine(self) -> RangeRequest {
        RangeRequest {
            start: self.start,
            count: self.count,
            size: self.size,
            worst_price: self.worst_price,
            max_takeovers: self.max_takeovers,
        }
    }
}

/// What the liquidator's view records for a sweep. `filled` is the lots taken
/// over at `filled_notional`, `cancelled` the targets' orders removed, `fee` what
/// insurance and the fee seat paid together and `rested` what they could not
/// cover, summed over the takeovers. `code` is the number of takeovers, `order_seq`
/// the first seat the sweep did not finish with, where the next one starts, and `status` the engine's status when a
/// stale price or the liquidator's margin ended the sweep early, else zero.
fn swept(client_order_id: u64, outcome: &RangeOutcome) -> OrderResult {
    OrderResult {
        filled: outcome.lots,
        filled_notional: outcome.notional,
        cancelled: outcome.cancelled,
        fee: outcome.paid,
        rested: outcome.uncovered,
        order_seq: u64::from(outcome.next_start),
        status: outcome.stopped.map_or(STATUS_DONE, result_status),
        code: u16::from(outcome.taken),
        ..result(client_order_id, RESULT_LIQUIDATE_RANGE)
    }
}

/// Moves `amount` of the collateral token between the trader's perpetuals
/// collateral and their spot balance of a token kept in the same custody
/// account, with no token moving.
/// The debited side goes through the engine's withdrawal checks (margin,
/// freshness, recorded shortfall); the credited side is a deposit. The market
/// it names is any the caller chooses and counts in the risk table like the
/// remaining accounts; nothing on it changes.
pub fn transfer_between_balances(
    ctx: Context<OrderKeyCall>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    transfer: TransferInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "transfer_between_balances")?;
    let (now, mut view, owner) = key_call(accounts, expires_at, &replacement)?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let exchange = &accounts.exchange;
    move_between_balances(
        exchange,
        &mut ledger,
        &mut view,
        &owner,
        now,
        || {
            let mut risk = RiskTable::new();
            risk.set(
                market_id,
                MarketAccounts::load(
                    &accounts.market,
                    &accounts.book,
                    &accounts.price_feed,
                    market_id,
                )?
                .risk(),
            )?;
            risk.add_remaining(ctx.remaining_accounts)?;
            risk.require_all(exchange.perp_markets)?;
            Ok(risk)
        },
        None,
        client_order_id,
        transfer,
    )
}

/// What `transfer_between_balances` and `transfer_between_balances_v4` do once the key is
/// used and the ledger is loaded: a view that holds no seat and a token outside the
/// collateral's custody are refused, the risk of every perp market is read through
/// `risk_of`, then one balance is debited through the engine's withdrawal checks, the
/// other credited, and the result recorded in the view. The layout supplies `risk_of`;
/// nothing else differs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn move_between_balances(
    exchange: &Exchange,
    ledger: &mut LedgerAccount,
    view: &mut ViewData,
    owner: &[u8; 32],
    now: i64,
    risk_of: impl FnOnce() -> Result<RiskTable>,
    overflow: Option<&mut OverflowStore<'_>>,
    client_order_id: u64,
    transfer: TransferInput,
) -> Result<()> {
    let TransferInput {
        to_collateral,
        spot_token,
        amount,
    } = transfer;
    let seat = seated_index(view, &ledger.seats)?;
    let trader = Trader { seat, owner };
    exchange.require_collateral_custody(spot_token)?;
    let (from, to) = if to_collateral {
        (Asset::Spot(spot_token), Asset::Collateral)
    } else {
        (Asset::Collateral, Asset::Spot(spot_token))
    };
    let risk = risk_of()?;
    let env = env(exchange, now, &risk.markets);
    {
        let mut seats = ledger.engine();
        engine_api::withdraw(&mut seats, overflow, &env, trader, from, amount).map_err(engine)?;
        engine_api::deposit(&mut seats, seat, to, amount).map_err(engine)?;
    }
    refresh_seat(
        view,
        seat,
        ledger
            .seats
            .get(seat as usize)
            .ok_or(OrderbookError::SeatOutOfRange)?,
    );
    push_result(
        view,
        OrderResult {
            filled: amount,
            ..result(client_order_id, RESULT_TRANSFER)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(status: LiquidationStatus) -> LiquidationOutcome {
        LiquidationOutcome {
            status,
            liquidated: 0,
            price: 0,
            orders_cancelled: 0,
            penalty_to_insurance: 0,
            insurance_paid: 0,
            fee_seat_paid: 0,
            uncovered: 0,
        }
    }

    #[test]
    fn a_liquidator_with_no_free_slot_is_told_so_and_never_as_nothing_to_liquidate() {
        let slots_full = liquidated(7, &outcome(LiquidationStatus::LiquidatorSlotsFull)).unwrap();
        assert_eq!(slots_full.status, 9);
        assert_eq!(slots_full.kind, RESULT_LIQUIDATE);
        assert_eq!(slots_full.client_order_id, 7);
        assert_eq!(
            (slots_full.filled, slots_full.cancelled, slots_full.fee),
            (0, 0, 0)
        );
        assert_ne!(slots_full.status, STATUS_NOTHING_TO_LIQUIDATE);
        assert_eq!(LiquidationStatus::LiquidatorSlotsFull.code(), 8);
    }

    #[test]
    fn every_outcome_that_depends_on_the_target_still_reads_as_nothing_to_liquidate() {
        for status in [
            LiquidationStatus::TargetSeatNotOpen,
            LiquidationStatus::NoPosition,
            LiquidationStatus::NotLiquidatable,
            LiquidationStatus::WorstPriceExceeded,
        ] {
            let result = liquidated(1, &outcome(status)).unwrap();
            assert_eq!(result.status, STATUS_NOTHING_TO_LIQUIDATE, "{status:?}");
        }
        for (status, expected) in [
            (LiquidationStatus::StalePrice, 5),
            (LiquidationStatus::LiquidatorMarginInsufficient, 7),
        ] {
            assert_eq!(liquidated(1, &outcome(status)).unwrap().status, expected);
        }
    }

    #[test]
    fn a_sweep_that_stopped_for_the_liquidators_slots_reports_nine() {
        let swept_with = |stopped| {
            swept(
                3,
                &RangeOutcome {
                    taken: 2,
                    lots: 5,
                    notional: 50,
                    paid: 0,
                    uncovered: 0,
                    cancelled: 0,
                    stopped,
                    next_start: 40,
                },
            )
        };
        assert_eq!(swept_with(None).status, STATUS_DONE);
        assert_eq!(swept_with(Some(LiquidationStatus::StalePrice)).status, 5);
        assert_eq!(
            swept_with(Some(LiquidationStatus::LiquidatorMarginInsufficient)).status,
            7
        );
        let slots = swept_with(Some(LiquidationStatus::LiquidatorSlotsFull));
        assert_eq!(slots.status, STATUS_LIQUIDATOR_SLOTS_FULL);
        assert_eq!((slots.code, slots.order_seq), (2, 40));
    }

    #[test]
    fn an_account_wide_sweep_reports_its_seat_its_market_and_whether_it_named_one() {
        let swept_with = |next_market, named| {
            swept_account_wide(
                3,
                &AccountsOutcome {
                    range: RangeOutcome {
                        taken: 2,
                        lots: 5,
                        notional: 50,
                        paid: 4,
                        uncovered: 1,
                        cancelled: 6,
                        stopped: Some(LiquidationStatus::LiquidatorMarginInsufficient),
                        next_start: u32::MAX,
                    },
                    next_market,
                    named,
                },
            )
        };
        let plain = swept_with(0, false);
        assert_eq!(plain.kind, RESULT_LIQUIDATE_ACCOUNTS);
        assert_eq!(plain.order_seq, u64::from(u32::MAX));
        assert_eq!((plain.code, plain.status), (2, 7));
        assert_eq!((plain.filled, plain.filled_notional, plain.fee), (5, 50, 4));
        assert_eq!((plain.rested, plain.cancelled), (1, 6));
        let named = swept_with(55, true);
        assert_eq!(named.order_seq & 0xffff_ffff, u64::from(u32::MAX));
        assert_eq!(named.order_seq >> ACCOUNTS_MARKET_SHIFT & 0xff, 55);
        assert_eq!(named.order_seq & ACCOUNTS_NAMED_BIT, ACCOUNTS_NAMED_BIT);
        assert_eq!(named.order_seq >> 41, 0);
        assert_eq!(swept_with(55, false).order_seq & ACCOUNTS_NAMED_BIT, 0);
    }

    #[test]
    fn a_sweep_pays_for_each_seat_by_what_it_reads_of_it() {
        assert_eq!(work_cost(SeatWork::Skipped), RANGE_SKIP_UNITS);
        assert_eq!(work_cost(SeatWork::Passed), RANGE_PASS_UNITS);
        assert_eq!(
            work_cost(SeatWork::Valued(12)),
            RANGE_VALUE_UNITS + 12 * RANGE_MARKET_UNITS
        );
    }
}
