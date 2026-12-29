//! Exits sent with an order, and the range audit of a market's trigger heap
//! (docs/next-layout/01-seats-pool-and-conditional-orders.md, 12.2a and 12.7;
//! docs/next-layout/07-orders-seats-and-trader-calls.md, 3.2).
//!
//! An order's exits are judged before it runs, so nothing they need can be refused once it
//! has, and given to what it did once it has: one with lots to close is armed in the
//! market's heap at once, and one waiting on an order that rests is armed by the fill that
//! gives it lots. Every order names the market's heap as its last remaining account while
//! the root record publishes one, whether or not it carries exits, since any fill may arm
//! a maker's exits; `liquidate_v4` names none.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::program::set_return_data;
use core::cell::{Ref, RefMut};
use noirwire_orderbook_engine::{
    self as engine_api, AttachPlan, EngineError, ExitSpec, HeapReader, HeapRegion, NewOrder,
    OverflowStore, Seat, Trader, TriggerHeap,
};

use super::trading::result;
use super::v4_triggers::{ready_heap, require_heap_room, ExitSpecInput, HeapData, HEAP_SEED};
use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{ready_sized_data, Scope};
use crate::market::MarketAccounts;
use crate::pool::read_page;
use crate::state::{
    Exchange, OrderResult, RollupAccount, ViewData, EXCHANGE_SEED, HEADER_LEN, RESULTS,
    RESULT_PLACE, RESULT_SET_TRIGGER, STATUS_REFUSED,
};
use crate::view::{push_result, refused};

/// The exits an order carries, judged on their bytes alone before any account is read
/// (`engine_api::check_attached_specs`): none for an empty list. A reduce-only order that
/// carries any is `InvalidOrderFlags` (file 07 R1), a list of more than `EXITS_PER_CALL`
/// is `ExitLimit`, and a list whose specs contradict themselves is `ExitInvalid`. Each is
/// a transaction error: it depends on nothing but the call's own bytes.
pub(crate) fn order_exits(exits: Vec<ExitSpecInput>, reduce_only: bool) -> Result<Vec<ExitSpec>> {
    if exits.is_empty() {
        return Ok(Vec::new());
    }
    require!(!reduce_only, OrderbookError::InvalidOrderFlags);
    let specs: Vec<ExitSpec> = exits.into_iter().map(ExitSpecInput::to_engine).collect();
    engine_api::check_attached_specs(&specs).map_err(engine)?;
    Ok(specs)
}

/// A call's remaining accounts apart from the market's heap, and the heap's data.
type SplitHeap<'a, 'info> = (
    &'a [AccountInfo<'info>],
    Option<RefMut<'a, &'info mut [u8]>>,
);

/// Splits the market's heap off a call's remaining accounts and borrows its data for the
/// call: it is the last of them while the root record publishes a heap for the market
/// (`published`), and there is none otherwise. A call on such a market that does not name
/// the market's ready heap there fails with `MarketMismatch`.
pub(crate) fn split_published_heap<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    published: bool,
    market_id: u8,
) -> Result<SplitHeap<'a, 'info>> {
    if !published {
        return Ok((remaining, None));
    }
    let (heap, rest) = remaining
        .split_last()
        .ok_or(OrderbookError::MarketMismatch)?;
    let data = ready_heap(heap, market_id).map_err(|_| OrderbookError::MarketMismatch)?;
    Ok((rest, Some(data)))
}

/// An order's exits once `exits_before` has judged them, for `exits_after`.
pub(crate) struct OrderExits {
    specs: Vec<ExitSpec>,
    plan: AttachPlan,
}

/// What `exits_before` decided.
pub(crate) enum ExitsBefore {
    /// The order carries none.
    None,
    /// The seat's position, records, page or the heap refused them: the refusal is the
    /// call's one result in the view, and the order does not run.
    Refused,
    /// The order runs, and the exits are given to what it did.
    Planned(OrderExits),
}

/// The accounts and the call an order's exits are judged and given with.
pub(crate) struct ExitsCall<'c, 'm, 'v> {
    pub seats: &'c mut [Seat],
    pub overflow: Option<&'c mut OverflowStore<'v>>,
    pub loaded: &'c mut MarketAccounts<'m>,
    pub view: &'c mut ViewData,
    pub trader: Trader<'c>,
    pub now: i64,
    pub client_order_id: u64,
}

/// Judges the exits `specs` of the trader's `order` before it runs
/// (`engine_api::check_attached`), on the market's `heap`, which must hold two entries a
/// seat of a ledger of `seat_capacity` (`HeapShort` otherwise, a transaction error since
/// the root record that publishes the heap's capacity is public). A missing pool, or
/// exits on a market with no published heap, is `ChainIncomplete`. A refusal that depends on the seat (`ExitOnClosingOrder`,
/// `ExitInvalid`, `ExitLimit`, `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`,
/// `HeapBestEffortFull`, `HeapFull`) is written to the view as the call's one result, of
/// kind `RESULT_PLACE`, and the order does not run; the release of the seat's own stale
/// records on the market that came before it stays.
pub(crate) fn exits_before(
    heap: Option<&mut TriggerHeap<'_>>,
    specs: Vec<ExitSpec>,
    seat_capacity: u32,
    order: &NewOrder,
    call: ExitsCall<'_, '_, '_>,
) -> Result<ExitsBefore> {
    if specs.is_empty() {
        return Ok(ExitsBefore::None);
    }
    let heap = heap.ok_or(engine(EngineError::ChainIncomplete))?;
    let store = call.overflow.ok_or(engine(EngineError::ChainIncomplete))?;
    require_heap_room(heap.capacity(), seat_capacity)?;
    let mark = call.loaded.risk().usable_mark(call.now);
    let market = call.loaded.as_engine();
    let parents = engine_api::Parents::of(&market, call.now);
    let checked = engine_api::check_attached(
        call.seats,
        store,
        heap,
        &*market.params,
        mark,
        call.now,
        call.trader,
        order,
        &specs,
        Some(&parents),
    )
    .map_err(engine)?;
    match checked {
        Ok(plan) => Ok(ExitsBefore::Planned(OrderExits { specs, plan })),
        Err(refusal) => {
            let outcome = refused(
                call.client_order_id,
                RESULT_PLACE,
                STATUS_REFUSED,
                refusal.code() as u16,
                0,
            );
            push_result(call.view, outcome)?;
            Ok(ExitsBefore::Refused)
        }
    }
}

/// Gives the exits `exits_before` judged to what the order did (`engine_api::attach_exits`),
/// the order having run and written its result, the newest in the view: an order that
/// rests is named by that result's sequence. Then writes one result a spec, in the order
/// of the list, each of kind `RESULT_SET_TRIGGER` with its record's stored handle,
/// `slot | generation << 32`, as `order_seq`, which `cancel_trigger_v4` takes, or 0 for a
/// spec that got no record: the order opened nothing and does not rest, or the spec's
/// share of what it opened rounds to no lot. A spec refused for room once the order ran
/// (the order's own fills claimed on the page, or it would be best effort on an order
/// that rests having opened nothing) is a refused result with its code; the order and its
/// fills stand.
pub(crate) fn exits_after(
    exits: OrderExits,
    heap: Option<&mut TriggerHeap<'_>>,
    call: ExitsCall<'_, '_, '_>,
) -> Result<()> {
    let OrderExits { specs, plan } = exits;
    let heap = heap.ok_or(engine(EngineError::ChainIncomplete))?;
    let store = call.overflow.ok_or(engine(EngineError::ChainIncomplete))?;
    let resting = resting_seq(call.view)?;
    let mut market = call.loaded.as_engine();
    let attached = engine_api::attach_exits(
        call.seats,
        store,
        heap,
        &mut market,
        call.trader,
        &specs,
        &plan,
        resting,
    )
    .map_err(engine)?;
    attached.iter().take(specs.len()).try_for_each(|seen| {
        let outcome = match seen {
            Ok(handle) => OrderResult {
                order_seq: match handle {
                    Some(handle) => engine_api::stored_handle(*handle).map_err(engine)?,
                    None => 0,
                },
                ..result(call.client_order_id, RESULT_SET_TRIGGER)
            },
            Err(refusal) => refused(
                call.client_order_id,
                RESULT_SET_TRIGGER,
                STATUS_REFUSED,
                refusal.code() as u16,
                0,
            ),
        };
        push_result(call.view, outcome)
    })
}

/// The sequence of the order the call has just placed, while it rests, from the call's
/// own result, the newest in the view.
fn resting_seq(view: &ViewData) -> Result<Option<u64>> {
    let newest = view
        .results_written
        .checked_sub(1)
        .ok_or(engine(EngineError::InvariantBroken))?;
    let at = usize::try_from(newest % RESULTS as u64).map_err(|_| OrderbookError::MathOverflow)?;
    let placed = view
        .results
        .get(at)
        .filter(|placed| placed.kind == RESULT_PLACE)
        .ok_or(engine(EngineError::InvariantBroken))?;
    Ok((placed.rested != 0 && placed.order_seq != 0).then_some(placed.order_seq))
}

/// The accounts of `audit_heap_v4`. The remaining accounts are pool pages, read only, each
/// named once: the home pages of the seats whose records the range holds.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct AuditHeapV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, readiness and market id, and by
    /// the engine against its length. Read only.
    #[account(seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
}

/// Admin only, read only: checks positions `cursor..cursor + count` of region `region` of
/// market `market_id`'s heap, and each record they name on its seat's home page
/// (`engine_api::audit_heap_range`, 7.7 locally), and returns the position after the last
/// one checked, a little-endian u32, as return data; it is the region's length once the
/// region is done. A region outside 1 to 5, a count of 0 or above 256, or a cursor past the
/// region's length is `HeapAuditRange`; a mismatch is `HeapCorrupt`; a record whose home
/// page is not named is `ChainIncomplete`. It reads no feature bit, runs while the exchange
/// is paused and writes nothing, so the operator who finds a mismatch pauses the market
/// with `restrict_market_v4` (file 06 3.2, the `Exit` group). The sealed
/// heap hides the return data from the hosted rollup's private endpoint; an operator who
/// cannot read it steps `cursor` by `count` until the call answers `HeapAuditRange`.
pub fn audit_heap_v4(
    ctx: Context<AuditHeapV4>,
    market_id: u8,
    region: u8,
    cursor: u32,
    count: u16,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "audit_heap_v4")?;
    let region = HeapRegion::from_where(region).ok_or(engine(EngineError::HeapAuditRange))?;
    let pages = read_pages(ctx.remaining_accounts)?;
    let data = ready_sized_data(
        &accounts.heap,
        Scope::Market(market_id),
        HeapData::TAG,
        HeapData::SEED,
    )?;
    let heap = HeapReader::open(&data).map_err(engine)?;
    let audited =
        engine_api::audit_heap_range(&heap, region, cursor, count, market_id, |seat, handle| {
            let page = engine_api::home_page(seat)?;
            let (_, bytes) = pages
                .iter()
                .find(|(named, _)| *named == page)
                .ok_or(EngineError::ChainIncomplete)?;
            let pool = bytes.get(HEADER_LEN..).ok_or(EngineError::PoolCorrupt)?;
            engine_api::exit_body_of(pool, handle, seat)
        })
        .map_err(engine)?;
    set_return_data(&audited.next.to_le_bytes());
    Ok(())
}

/// A pool page named for reading, by its number.
type ReadPage<'a> = (u32, Ref<'a, &'a mut [u8]>);

/// The pool pages `accounts` name, each by its number, read only. A page named twice is
/// `PoolPageMismatch`, as `PoolAccounts::load` refuses it.
fn read_pages<'a>(accounts: &'a [AccountInfo<'_>]) -> Result<Vec<ReadPage<'a>>> {
    let mut pages: Vec<ReadPage<'a>> = Vec::with_capacity(accounts.len());
    for account in accounts {
        let (page, _) = read_page(account)?;
        require!(
            pages.iter().all(|(seen, _)| *seen != page),
            OrderbookError::PoolPageMismatch
        );
        pages.push((page, account.try_borrow_data()?));
    }
    Ok(pages)
}
