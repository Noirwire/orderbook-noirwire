//! The next layout's take profits and stop losses
//! (docs/next-layout/01-seats-pool-and-conditional-orders.md, sections 6, 7, 10 and 12).
//!
//! Each perp market has one trigger heap, which the admin creates and grows and the
//! exchange pays for. A trader sets an exit with the accounts of an order plus the heap;
//! the record takes a slot of kind exit on the seat's home page and one heap entry, and
//! no byte of the seat changes. Anyone may run the pass that fires the exits the mark has
//! crossed: it chooses only how many, and each fired order is the owner's own reduce-only
//! order of the lots the exit closes, never more than the live position, at the record's
//! worst price clipped into the bands, with the record's secret.

use anchor_lang::prelude::*;
use anchor_lang::Discriminator;
use bytemuck::{Pod, Zeroable};
use core::cell::RefMut;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{
    self as engine_api, has_market, EngineError, ExitPass, ExitSpec, Fills, FireRules, Journal,
    JournalEntry, Trader, TriggerHeap, HEAP_BYTES_PER_CAP, HEAP_HEADER_SIZE, MAX_FIRES_PER_PASS,
    PLACE_JOURNAL_EXTRA_ENTRIES,
};
use solana_instructions_sysvar as instructions_sysvar;

use super::trading::{key_call_of, publish_open_interest, record_fills, result};
use super::triggers::firing_env;
use crate::ephemeral::{self, PermissionAccounts};
use crate::errors::{engine, OrderbookError};
use crate::instruction::SyncPriceV4;
use crate::layout::require_gate;
use crate::loader::{
    finalize_sized, load, load_mut, load_next_ledger_mut, ready_sized_data_mut, LedgerAccount,
    Scope,
};
use crate::market::MarketAccounts;
use crate::pool::{every_seat_pool, named_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, OrderResult, RollupAccount, Statistics, TapeData, BOOK_SEED, EXCHANGE_SEED,
    GROWTH_STEP, LEDGER_SEED, MARKET_SEED, PERMISSION_SEED, PRICE_SEED, RESULT_CANCEL_TRIGGER,
    RESULT_SET_TRIGGER, STATUS_REFUSED, TAPE_SEED, TRIGGER_RETRY_SECONDS,
};
use crate::v4::{
    create_sized_account, page_of, refresh_row, Root4Data, Stats4Data, ATTACHED_EXITS, CORE4,
    ROOT4_SEED, STATS4_SEED,
};
use crate::view::{push_result, refused, seated_index};

pub const HEAP_SEED: &[u8] = b"heap";
/// Entries a heap is created with: as many as one growth step holds after its header.
pub const HEAP_CREATE_ENTRIES: u32 = 195;
/// Entries one `grow_heap_v4` adds: as many as one growth step holds.
pub const HEAP_GROW_ENTRIES: u32 = 196;
/// The most entries a heap grows to.
pub const HEAP_MAX_ENTRIES: u32 = 8_192;
/// Bytes after a heap's last array that no entry uses.
pub const HEAP_TAIL: usize = 36;

/// A trigger heap's engine header after the account header. The entries and the five id
/// arrays follow; the engine reads the whole account, header included.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct HeapData {
    pub header: [u8; 48],
}

impl RollupAccount for HeapData {
    const TAG: [u8; 8] = *b"nwheap__";
    const SEED: &'static [u8] = HEAP_SEED;
}

const _: () = assert!(HeapData::LEN == HEAP_HEADER_SIZE);
const _: () = assert!(
    HEAP_HEADER_SIZE + HEAP_CREATE_ENTRIES as usize * HEAP_BYTES_PER_CAP + HEAP_TAIL
        == GROWTH_STEP as usize
);
const _: () = assert!(HEAP_TAIL < HEAP_BYTES_PER_CAP);
const _: () = assert!(HEAP_GROW_ENTRIES as usize * HEAP_BYTES_PER_CAP <= GROWTH_STEP as usize);

/// A heap's length with `entries` entries.
pub fn heap_len(entries: u32) -> Option<usize> {
    TriggerHeap::byte_len(entries).ok()?.checked_add(HEAP_TAIL)
}

/// Market `market_id`'s ready heap, for writing.
fn ready_heap<'a, 'info>(
    account: &'a AccountInfo<'info>,
    market_id: u8,
) -> Result<RefMut<'a, &'info mut [u8]>> {
    ready_sized_data_mut(
        account,
        Scope::Market(market_id),
        HeapData::TAG,
        HeapData::SEED,
    )
}

/// The accounts of `add_heap_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct AddHeapV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
    /// CHECK: The heap's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, heap.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub heap_permission: UncheckedAccount<'info>,
    /// CHECK: The permission program, by its fixed address.
    #[account(address = PERMISSION_PROGRAM_ID)]
    pub permission_program: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: creates the trigger heap of perp market `market_id`
/// with `HEAP_CREATE_ENTRIES` entries, one growth step, empty and ready. The heap is
/// sealed, so only the program reads it. A market the root record does not name is
/// `RiskRowMissing`, a spot market `NotPerpMarket`, and a heap that exists
/// `AccountExists`.
pub fn add_heap_v4(ctx: Context<AddHeapV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "add_heap_v4")?;
    {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        if !has_market(root.created_mask, market_id) {
            return Err(engine(EngineError::RiskRowMissing));
        }
        if !has_market(root.perp_mask, market_id) {
            return Err(engine(EngineError::NotPerpMarket));
        }
    }
    let len = heap_len(HEAP_CREATE_ENTRIES).ok_or(OrderbookError::MathOverflow)?;
    let scope = Scope::Market(market_id);
    let bump = ctx.bumps.heap;
    create_sized_account::<HeapData>(
        &accounts.exchange,
        &accounts.heap,
        &accounts.vault,
        scope,
        bump,
        len,
    )?;
    ephemeral::seal::<HeapData>(
        &accounts.exchange,
        &accounts.heap,
        &PermissionAccounts {
            permission: &accounts.heap_permission,
            permission_program: &accounts.permission_program,
            vault: &accounts.vault,
            magic_program: &accounts.magic_program,
        },
        scope,
        bump,
    )?;
    finalize_sized::<HeapData>(&accounts.heap, scope, len, |data| {
        TriggerHeap::init(data, HEAP_CREATE_ENTRIES)
            .map(|_| ())
            .map_err(engine)
    })
}

/// The accounts of `grow_heap_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct GrowHeapV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag and readiness, and by the engine
    /// against its length.
    #[account(mut, seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: adds `HEAP_GROW_ENTRIES` entries to market
/// `market_id`'s ready heap, one growth step, and raises its capacity in the same
/// instruction. Every armed entry keeps its id and place. Past `HEAP_MAX_ENTRIES` it is
/// `InvalidGrowth`.
pub fn grow_heap_v4(ctx: Context<GrowHeapV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "grow_heap_v4")?;
    let (capacity, old_len) = {
        let mut data = ready_heap(&accounts.heap, market_id)?;
        let len = data.len();
        let heap = TriggerHeap::open(&mut data).map_err(engine)?;
        (heap.capacity(), len)
    };
    let grown = capacity
        .checked_add(HEAP_GROW_ENTRIES)
        .filter(|grown| *grown <= HEAP_MAX_ENTRIES)
        .ok_or(OrderbookError::InvalidGrowth)?;
    let len = heap_len(grown).ok_or(OrderbookError::MathOverflow)?;
    ephemeral::grow(
        &accounts.exchange,
        &accounts.heap,
        &accounts.vault,
        len,
        u32::try_from(len).map_err(|_| OrderbookError::MathOverflow)?,
    )?;
    let mut data = accounts.heap.try_borrow_mut_data()?;
    require!(data.len() == len, OrderbookError::InvalidGrowth);
    // Security: the engine reads a heap's new entries and arrays as empty only when they
    // are zero, so the grown bytes are zeroed here and not left to the rollup.
    data.get_mut(old_len..)
        .ok_or(OrderbookError::InvalidGrowth)?
        .fill(0);
    TriggerHeap::grow(&mut data, grown).map_err(engine)
}

/// One exit as a trader sends it (section 12.2), 48 bytes.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct ExitSpecInput {
    /// 1 take profit, 2 stop loss.
    pub kind: u8,
    /// Bit 0: the exit closes the whole position.
    pub flags: u8,
    pub share_bps: u16,
    pub size: u32,
    pub trigger: u64,
    /// The worst price the close may fill at; zero asks for the default.
    pub worst: u64,
    /// Unix seconds after which the exit is dead; zero never.
    pub expiry: i64,
    /// The receipt secret of the order the exit places when it fires.
    pub secret: [u8; 16],
}

impl ExitSpecInput {
    fn to_engine(self) -> ExitSpec {
        ExitSpec {
            kind: self.kind,
            flags: self.flags,
            share_bps: self.share_bps,
            size: self.size,
            trigger: self.trigger,
            worst: self.worst,
            expiry: self.expiry,
            secret: self.secret,
        }
    }
}

/// The accounts of `set_trigger_v4`: those of `place_order_v4`, then the market's heap.
/// The remaining accounts are those of `place_order_v4`: the risk pages, then the sidecar
/// and all eight pool pages, writable, by rising page number.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct ExitCallV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, readiness and market id, and by
    /// the engine against its length.
    #[account(mut, seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
}

/// What an exit call reads of the root record: the created and perp markets and the pool.
#[derive(Clone, Copy)]
struct RootFacts {
    created_mask: u64,
    perp_mask: u64,
    home_pages: u8,
}

impl RootFacts {
    fn of(root: &Root4Data) -> Self {
        RootFacts {
            created_mask: root.created_mask,
            perp_mask: root.perp_mask,
            home_pages: root.home_pages,
        }
    }
}

/// The remaining accounts of an exit call, checked as `place_order_v4` checks its own:
/// the risk pages of every perp market and of the market itself, by rising page number,
/// with the risk they hold, then the sidecar and all eight pool pages.
struct ExitCallAccounts<'a, 'info> {
    risk: RiskTable,
    pages: &'a [AccountInfo<'info>],
    pool: PoolAccounts<'a, 'info>,
}

/// Loads an exit call's remaining accounts (`ExitCallAccounts`). A market that does not
/// exist fails with `RiskRowMissing`, a call without the pool with `ChainIncomplete`, so
/// a set, a cancel and a pass fail alike on a wrong list.
fn exit_call_accounts<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    root: RootFacts,
    loaded: &MarketAccounts,
    market_id: u8,
    seats: usize,
) -> Result<ExitCallAccounts<'a, 'info>> {
    if !has_market(root.created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    let mut risk = RiskTable::next_layout();
    risk.set(market_id, loaded.risk())?;
    let needed = if loaded.is_perp() { root.perp_mask } else { 0 };
    let (pages, pool_accounts) = split_remaining(remaining, root.home_pages);
    risk.add_pages(pages, root.created_mask, needed, Some(market_id))?;
    let pool = every_seat_pool(root.home_pages, pool_accounts, seats)?
        .ok_or(engine(EngineError::ChainIncomplete))?;
    Ok(ExitCallAccounts { risk, pages, pool })
}

/// Sets one exit, or a take profit and a stop loss together, all or none, on the caller's
/// position on perp market `market_id`, inline or in the pool, through the engine's
/// `set_exits`. Runs while the
/// exchange is paused; refused with `FeatureGateClosed` unless attached exits, and so new
/// claims and the core switch, are open. A list of no spec or of more than two, or a spec
/// that contradicts itself, fails with `ExitInvalid`; a missing pool fails with
/// `ChainIncomplete`. Every refusal that depends on the seat (`ExitInvalid`, `ExitLimit`,
/// `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`, `HeapFull`) is written to the view as
/// one outcome; `ExitInvalid` and `ExitLimit` change nothing else, and a refusal for room
/// keeps only the release of the seat's own stale exits on the market that came before
/// it. On success the view gets one result a spec, in
/// the order of `specs`, each with the record's stored handle, `slot | generation << 32`,
/// as its `order_seq`.
#[allow(clippy::too_many_arguments)]
pub fn set_trigger_v4(
    ctx: Context<ExitCallV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    specs: Vec<ExitSpecInput>,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_trigger_v4")?;
    let specs: Vec<ExitSpec> = specs.into_iter().map(ExitSpecInput::to_engine).collect();
    engine_api::check_specs(&specs).map_err(engine)?;
    let root = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        root.require_open(ATTACHED_EXITS)?;
        RootFacts::of(&root)
    };
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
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
    let mut pool = exit_call_accounts(
        ctx.remaining_accounts,
        root,
        &loaded,
        market_id,
        ledger_account.seats.len(),
    )?
    .pool;
    let mut store = pool.store()?;
    let mut heap_data = ready_heap(&accounts.heap, market_id)?;
    let mut heap = TriggerHeap::open(&mut heap_data).map_err(engine)?;
    let mark = loaded.risk().usable_mark(now);
    let market = loaded.as_engine();
    let set = engine_api::set_exits(
        &mut ledger_account.seats,
        &mut store,
        &mut heap,
        market.params,
        mark,
        now,
        trader,
        &specs,
    )
    .map_err(engine)?;
    match set {
        Ok(handles) => handles.into_iter().flatten().try_for_each(|handle| {
            let outcome = OrderResult {
                order_seq: engine_api::stored_handle(handle).map_err(engine)?,
                ..result(client_order_id, RESULT_SET_TRIGGER)
            };
            push_result(&mut view, outcome)
        }),
        Err(refusal) => push_result(
            &mut view,
            refused(
                client_order_id,
                RESULT_SET_TRIGGER,
                STATUS_REFUSED,
                refusal.code() as u16,
                0,
            ),
        ),
    }
}

/// Cancels the caller's exit on market `market_id` named by `handle`, the `order_seq` its
/// set returned, through the engine's `cancel_exit`, with the accounts of `set_trigger_v4`.
/// Reads no feature bit and runs while the exchange is paused, so a closed gate never
/// strands an exit. A handle that names no exit of the seat on the market (never set,
/// released since, another seat's or market's) is the outcome `ExitNotFound` in the view;
/// a missing pool fails with `ChainIncomplete`. On success the result's `cancelled` is 1.
pub fn cancel_trigger_v4(
    ctx: Context<ExitCallV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    handle: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_trigger_v4")?;
    let root = RootFacts::of(&*load::<Root4Data>(&accounts.root4, Scope::Global)?);
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let mut ledger_account = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let trader = Trader {
        seat: seated_index(&view, &ledger_account.seats)?,
        owner: &owner,
    };
    let loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut pool = exit_call_accounts(
        ctx.remaining_accounts,
        root,
        &loaded,
        market_id,
        ledger_account.seats.len(),
    )?
    .pool;
    let mut store = pool.store()?;
    let mut heap_data = ready_heap(&accounts.heap, market_id)?;
    let mut heap = TriggerHeap::open(&mut heap_data).map_err(engine)?;
    let cancelled = match engine_api::handle_from_stored(handle) {
        Some(handle) => engine_api::cancel_exit(
            &mut ledger_account.seats,
            &mut store,
            &mut heap,
            market_id,
            trader,
            handle,
        )
        .map_err(engine)?,
        None => Err(EngineError::ExitNotFound),
    };
    let outcome = match cancelled {
        Ok(()) => OrderResult {
            cancelled: 1,
            ..result(client_order_id, RESULT_CANCEL_TRIGGER)
        },
        Err(refusal) => refused(
            client_order_id,
            RESULT_CANCEL_TRIGGER,
            STATUS_REFUSED,
            refusal.code() as u16,
            0,
        ),
    };
    push_result(&mut view, outcome)
}

/// The most records one `reap_exits_v4` releases.
pub const REAP_MAX: u8 = 32;

/// The accounts of `reap_exits_v4`. The remaining accounts are the sidecar and the seat's
/// home page, both writable. The ledger is writable because a reap that releases the last
/// exit of an overflow position no longer in use gives the position's pool slot back and
/// lowers the seat's count of pool positions.
#[derive(Accounts)]
#[instruction(seat: u32, market_id: u8)]
pub struct ReapExitsV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, readiness and market id, and by
    /// the engine against its length.
    #[account(mut, seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
}

/// Anyone releases up to `max`, 1 to `REAP_MAX` (`InvalidSettings` otherwise), of seat
/// `seat`'s exits on market `market_id` that no longer protect a position: expired, set
/// under an earlier epoch, or whose position ended, flipped or left its slot. A record
/// that still protects one is left as it is, and nothing is reported. An overflow position
/// whose last exit goes gives its pool slot back once it is no longer in use. Reads no feature bit
/// and runs while the exchange is paused. The remaining accounts are the sidecar and the
/// seat's home page (`pool::named_pool`); without them the call fails with
/// `ChainIncomplete` before any record is read, so alike for a seat with exits and one
/// without.
pub fn reap_exits_v4(ctx: Context<ReapExitsV4>, seat: u32, market_id: u8, max: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reap_exits_v4")?;
    require!(
        (1..=REAP_MAX).contains(&max),
        OrderbookError::InvalidSettings
    );
    let now = Clock::get()?.unix_timestamp;
    let home_pages = load::<Root4Data>(&accounts.root4, Scope::Global)?.home_pages;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut pool = match home_pages {
        0 => None,
        _ => named_pool(ctx.remaining_accounts, ledger.seats.len(), false)?,
    }
    .ok_or(engine(EngineError::ChainIncomplete))?;
    pool.require_page(engine_api::home_page(seat).map_err(engine)?)?;
    let mut store = pool.store()?;
    let mut heap_data = ready_heap(&accounts.heap, market_id)?;
    let mut heap = TriggerHeap::open(&mut heap_data).map_err(engine)?;
    engine_api::reap_exits(
        &mut ledger.seats,
        &mut store,
        &mut heap,
        seat,
        market_id,
        now,
        usize::from(max),
    )
    .map_err(engine)?;
    Ok(())
}

/// The accounts of `fire_triggers_v4`. The remaining accounts are risk pages, exactly the
/// pages of every perp market and of the market itself, by rising page number, the
/// market's own writable, then the sidecar and all eight pool pages, writable.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct FireTriggersV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, readiness and market id, and by
    /// the engine against its length.
    #[account(mut, seeds = [HEAP_SEED, &[market_id]], bump)]
    pub heap: UncheckedAccount<'info>,
    /// CHECK: The instructions sysvar, by its address; read by `fire_alone`.
    #[account(address = solana_instructions_sysvar::ID)]
    pub instructions: UncheckedAccount<'info>,
}

/// Refuses with `FireNotAlone` a pass that is not the transaction's own instruction, or
/// whose transaction carries any instruction but `sync_price_v4` of this program and the
/// compute budget program's. A caller who could trade in the transaction of a pass, by
/// an order of this program or by another program calling it, could arrange the book a
/// fired close fills into. The running instruction must be this program's pass itself:
/// one reached through another program, or through another instruction of this one, is
/// refused.
pub(crate) fn fire_alone(sysvar: &AccountInfo) -> Result<()> {
    let current = usize::from(instructions_sysvar::load_current_index_checked(sysvar)?);
    let mut at = 0usize;
    loop {
        let instruction = match instructions_sysvar::load_instruction_at_checked(at, sysvar) {
            Ok(instruction) => instruction,
            Err(ProgramError::InvalidArgument) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let ours = instruction.program_id == crate::ID;
        let allowed = if at == current {
            ours && instruction
                .data
                .starts_with(crate::instruction::FireTriggersV4::DISCRIMINATOR)
        } else {
            (ours && instruction.data.starts_with(SyncPriceV4::DISCRIMINATOR))
                || instruction.program_id == solana_sdk_ids::compute_budget::ID
        };
        require!(allowed, OrderbookError::FireNotAlone);
        at = at.checked_add(1).ok_or(OrderbookError::MathOverflow)?;
    }
}

/// Everything one pass needs, handed over by reference so the frame that holds the
/// fills is its own: the runtime allows 4 KB per frame.
struct ExitFiring<'a, 'b, 'l, 'h, 'o> {
    env: &'a engine_api::Env<'a>,
    market_id: u8,
    max: usize,
    trading: engine_api::Trading,
    ledger: &'a mut LedgerAccount<'l>,
    loaded: &'a mut MarketAccounts<'b>,
    tape: &'a mut TapeData,
    stats: &'a mut Stats4Data,
    heap: &'a mut TriggerHeap<'h>,
    store: &'a mut engine_api::OverflowStore<'o>,
}

/// One pass of the engine's `fire_exits`, with the fills of each order recorded on the
/// tape and in the counters. A failure to record is returned, so the fills it belongs to
/// are rolled back with it.
#[inline(never)]
fn fired_exits(firing: &mut ExitFiring<'_, '_, '_, '_, '_>) -> Result<ExitPass> {
    let market_id = firing.market_id;
    let now = firing.env.now;
    let mut entries = vec![
        JournalEntry::zeroed();
        usize::try_from(firing.env.max_steps)
            .map_err(|_| OrderbookError::MathOverflow)?
            + PLACE_JOURNAL_EXTRA_ENTRIES
    ];
    let mut journal = Journal::new(&mut entries);
    let mut fills = Fills::new();
    let mut market = firing.loaded.as_engine();
    let tape = &mut *firing.tape;
    let stats = &mut *firing.stats;
    let mut failure: Option<Error> = None;
    let pass = engine_api::fire_exits(
        firing.heap,
        &mut firing.ledger.engine(),
        &mut market,
        &mut journal,
        firing.store,
        firing.env,
        firing.trading,
        &mut fills,
        &FireRules {
            max: firing.max,
            retry_delay: TRIGGER_RETRY_SECONDS,
        },
        |fills, _| {
            if failure.is_some() || fills.as_slice().is_empty() {
                return;
            }
            match record_fills(tape, stats, market_id, fills.as_slice(), now) {
                Ok(()) => stats.count_order(),
                Err(error) => failure = Some(error),
            }
        },
    )
    .map_err(engine)?;
    if let Some(error) = failure {
        return Err(error);
    }
    if pass.filled_lots > 0 {
        publish_open_interest(stats, market_id, market.book.open_interest)?;
    }
    Ok(pass)
}

/// Fires up to `max`, 1 to `MAX_FIRES_PER_PASS` (`InvalidSettings` otherwise), of perp
/// market `market_id`'s exits whose trigger the mark (`MarketRisk::usable_mark`) has
/// crossed, deepest first and retried ones in turn (`engine_api::fire_exits`). Anyone may
/// call: the caller chooses only `max` and when to call, never a seat, a size or a price,
/// and sends the pass beside no other instruction of this program but `sync_price_v4`
/// (`fire_alone`). A paused exchange or market, a mark that is not usable and nothing due
/// all succeed and change nothing. An exit whose position ended,
/// flipped or was opened again since, whose seat moved to a new epoch, or that expired is
/// released with no order, and so are the other exits of a position a pass ends. A missing
/// pool fails with `ChainIncomplete`, a heap entry that disagrees with its record with
/// `HeapCorrupt`, and an order that fails for the call and not its record (a market's
/// data missing, bytes that contradict each other) with that error, which changes nothing.
/// The market's risk row is rewritten from its accounts in the same instruction.
pub fn fire_triggers_v4(ctx: Context<FireTriggersV4>, market_id: u8, max: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "fire_triggers_v4")?;
    fire_alone(&accounts.instructions)?;
    require!(
        (1..=MAX_FIRES_PER_PASS).contains(&usize::from(max)),
        OrderbookError::InvalidSettings
    );
    let now = Clock::get()?.unix_timestamp;
    let (root, gates) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (RootFacts::of(&root), root.gates)
    };
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut tape = load_mut::<TapeData>(&accounts.tape, Scope::Market(market_id))?;
    let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;
    let ExitCallAccounts {
        risk,
        pages,
        mut pool,
    } = exit_call_accounts(
        ctx.remaining_accounts,
        root,
        &loaded,
        market_id,
        ledger.seats.len(),
    )?;
    let mut store = pool.store()?;
    let mut heap_data = ready_heap(&accounts.heap, market_id)?;
    let mut heap = TriggerHeap::open(&mut heap_data).map_err(engine)?;
    let stopped = accounts.exchange.paused || gates & CORE4 == 0;
    let trading = loaded.trading(if stopped {
        engine_api::Trading::Stopped
    } else {
        engine_api::Trading::Open
    });
    let env = firing_env(&accounts.exchange, now, &risk.markets);
    fired_exits(&mut ExitFiring {
        env: &env,
        market_id,
        max: usize::from(max),
        trading,
        ledger: &mut ledger,
        loaded: &mut loaded,
        tape: &mut tape,
        stats: &mut stats,
        heap: &mut heap,
        store: &mut store,
    })?;
    refresh_row(page_of(pages, market_id)?, market_id, now, |row| {
        loaded.mirror(row)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heap_is_created_at_one_growth_step_and_each_growth_adds_at_most_one() {
        let created = heap_len(HEAP_CREATE_ENTRIES).unwrap();
        assert_eq!(created, GROWTH_STEP as usize);
        let grown = heap_len(HEAP_CREATE_ENTRIES + HEAP_GROW_ENTRIES).unwrap();
        assert!(grown - created <= GROWTH_STEP as usize);
    }

    #[test]
    fn an_exit_spec_is_forty_eight_bytes_on_the_wire() {
        let spec = ExitSpecInput {
            kind: 2,
            flags: 1,
            share_bps: 0,
            size: 0,
            trigger: 1,
            worst: 0,
            expiry: 0,
            secret: [0; 16],
        };
        let mut bytes = Vec::new();
        spec.serialize(&mut bytes).unwrap();
        assert_eq!(bytes.len(), noirwire_orderbook_engine::EXIT_SPEC_LEN);
    }
}
