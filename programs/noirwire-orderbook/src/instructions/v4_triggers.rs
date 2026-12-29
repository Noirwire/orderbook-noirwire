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
    self as engine_api, has_market, EngineError, ExitSpec, Fills, FireRules, Journal, JournalEntry,
    OverflowStore, Trader, TriggerHeap, EXITS_PER_POSITION, HEAP_BYTES_PER_CAP, HEAP_HEADER_SIZE,
    MARKET_IDS, MAX_FIRES_PER_PASS,
};
use solana_instructions_sysvar as instructions_sysvar;

use super::trading::{key_call_of, publish_open_interest, record_fills, result};
use super::triggers::firing_env;
use super::v4_funding::{move_house, HouseCount};
use super::v4_loss::profit_wait_of;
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
    BookData, Exchange, OrderResult, RollupAccount, Statistics, TapeData, BOOK_SEED, EXCHANGE_SEED,
    GROWTH_STEP, LEDGER_SEED, MARKET_SEED, MAX_SEATS, PERMISSION_SEED, PRICE_SEED,
    RESULT_CANCEL_EXITS, RESULT_CANCEL_TRIGGER, RESULT_LIST_EXITS, RESULT_REPLACE_TRIGGER,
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
/// The growth steps of the largest heap: the fewest that hold `EXITS_PER_POSITION` entries
/// for every seat of the largest ledger (`MAX_SEATS`), so no ledger is too large to move or
/// to protect.
pub const HEAP_MAX_STEPS: u16 = 352;
/// The most entries a heap grows to, 68,991.
pub const HEAP_MAX_ENTRIES: u32 = heap_capacity_of(HEAP_MAX_STEPS);
/// Bytes after a heap's last array that no entry uses.
pub const HEAP_TAIL: usize = 36;
/// The steps the root record can publish: eight bits a market and a ninth in
/// `Root4Data::heap_steps_high`.
const PUBLISHED_STEPS_MAX: u16 = 511;

const _: () = assert!(
    HEAP_MAX_ENTRIES as usize >= MAX_SEATS * EXITS_PER_POSITION as usize
        && (heap_capacity_of(HEAP_MAX_STEPS - 1) as usize)
            < MAX_SEATS * EXITS_PER_POSITION as usize
);
const _: () = assert!(HEAP_MAX_STEPS <= PUBLISHED_STEPS_MAX);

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

/// The capacity of a heap of `steps` growth steps, as the root record publishes it
/// (`published_steps`): none for zero.
pub const fn heap_capacity_of(steps: u16) -> u32 {
    match steps.checked_sub(1) {
        None => 0,
        Some(grown) => HEAP_CREATE_ENTRIES + HEAP_GROW_ENTRIES * grown as u32,
    }
}

/// The growth steps market `market`'s heap is published at: `Root4Data::heap_steps`, with
/// bit `market` of `heap_steps_high` as its ninth bit; zero while the market has no heap.
pub fn published_steps(root: &Root4Data, market: usize) -> u16 {
    let low = u16::from(root.heap_steps.get(market).copied().unwrap_or(0));
    let ninth = u32::try_from(market)
        .ok()
        .and_then(|bit| root.heap_steps_high.checked_shr(bit))
        .is_some_and(|bits| bits & 1 == 1);
    if ninth {
        low | (1 << 8)
    } else {
        low
    }
}

/// The growth steps of a heap of `capacity` entries: `None` for a capacity no heap of
/// this build has, which `heap_capacity_of` would not give back.
fn heap_steps_of(capacity: u32) -> Option<u16> {
    let grown = capacity.checked_sub(HEAP_CREATE_ENTRIES)?;
    let steps = u16::try_from(grown / HEAP_GROW_ENTRIES)
        .ok()?
        .checked_add(1)?;
    (steps <= HEAP_MAX_STEPS && heap_capacity_of(steps) == capacity).then_some(steps)
}

/// Refuses with `HeapShort` a heap of `capacity` entries that holds fewer than
/// `EXITS_PER_POSITION` entries a seat of a ledger of `seats` seats: a seat holds at most
/// one take profit and one stop loss on a market, so such a heap never refuses a pair.
pub fn require_heap_room(capacity: u32, seats: u32) -> Result<()> {
    let needed = u64::from(seats) * u64::from(EXITS_PER_POSITION);
    require!(u64::from(capacity) >= needed, OrderbookError::HeapShort);
    Ok(())
}

/// Refuses with `HeapShort` unless every perp market the root record names has a heap of
/// room for `seats` seats (`require_heap_room`), by the capacity it publishes.
pub fn require_heaps_hold(root: &Root4Data, seats: u32) -> Result<()> {
    (0..MARKET_IDS).try_for_each(|id| {
        let market = u8::try_from(id).map_err(|_| OrderbookError::MathOverflow)?;
        if !has_market(root.created_mask & root.perp_mask, market) {
            return Ok(());
        }
        require_heap_room(heap_capacity_of(published_steps(root, id)), seats)
    })
}

/// While attached exits are open, their prerequisites with them (`Root4Data::require_open`),
/// and market `market_id` has a heap, a slot of that market this call claims whose list
/// holds nothing claims its two places on its seat's home page when the page has the room
/// (`OverflowStore::open_places`); a page without it gives none and refuses nothing. An
/// order or a liquidation calls this once it holds the pool; without the pool there is
/// nothing to claim on.
pub fn open_places(
    root4: &AccountInfo,
    market_id: u8,
    overflow: Option<&mut OverflowStore<'_>>,
) -> Result<()> {
    let Some(store) = overflow else {
        return Ok(());
    };
    let root = load::<Root4Data>(root4, Scope::Global)?;
    let heaped = published_steps(&root, usize::from(market_id)) != 0;
    if root.require_open(ATTACHED_EXITS).is_ok() && heaped {
        store.open_places();
    }
    Ok(())
}

/// Records in the root record the capacity market `market_id`'s heap has just been
/// written with, in growth steps (`published_steps`): the low eight bits in
/// `Root4Data::heap_steps` and the ninth in `heap_steps_high`.
pub(crate) fn publish_heap_capacity(
    root4: &AccountInfo,
    market_id: u8,
    capacity: u32,
) -> Result<()> {
    let [low, ninth] = heap_steps_of(capacity)
        .ok_or(OrderbookError::InvalidGrowth)?
        .to_le_bytes();
    let bit = 1u64
        .checked_shl(u32::from(market_id))
        .ok_or(engine(EngineError::RiskRowMissing))?;
    let mut root = load_mut::<Root4Data>(root4, Scope::Global)?;
    *root
        .heap_steps
        .get_mut(usize::from(market_id))
        .ok_or(engine(EngineError::RiskRowMissing))? = low;
    if ninth == 0 {
        root.heap_steps_high &= !bit;
    } else {
        root.heap_steps_high |= bit;
    }
    Ok(())
}

/// Market `market_id`'s ready heap, for writing.
pub(crate) fn ready_heap<'a, 'info>(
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
    #[account(mut, seeds = [ROOT4_SEED], bump)]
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
/// with `HEAP_CREATE_ENTRIES` entries, one growth step, empty and ready, and publishes
/// that capacity in the root record. The heap is sealed, so only the program reads it. A
/// market the root record does not name is `RiskRowMissing`, a spot market
/// `NotPerpMarket`, and a heap that exists `AccountExists`.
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
    })?;
    publish_heap_capacity(&accounts.root4, market_id, HEAP_CREATE_ENTRIES)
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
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
/// instruction, and in the root record (`Root4Data::heap_steps`) from the capacity the
/// heap then holds. Every armed entry keeps its id and place. Past `HEAP_MAX_ENTRIES` it is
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
    TriggerHeap::grow(&mut data, grown).map_err(engine)?;
    let capacity = TriggerHeap::open(&mut data).map_err(engine)?.capacity();
    publish_heap_capacity(&accounts.root4, market_id, capacity)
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
    pub(crate) fn to_engine(self) -> ExitSpec {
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

/// The accounts of `set_trigger_v4`, `cancel_trigger_v4`, `replace_trigger_v4`,
/// `list_exits_v4` and `cancel_exits_v4`: those of `place_order_v4`, the market's extension
/// among them, then the market's heap. The remaining accounts are those of
/// `place_order_v4`: the risk pages, then the sidecar and all eight pool pages, writable, by
/// rising page number. So no public account's signature list tells an exit call from an
/// order, or one exit call from another.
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
    /// CHECK: The market's extension, named as `place_order_v4` names it, writable when the
    /// root record lists one, so the public accounts the call names are an order's. Neither
    /// read nor checked: a client that names another account sets only its own call apart.
    pub market_ext: UncheckedAccount<'info>,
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

/// Sets up to `EXITS_PER_CALL` exits, all or none, on the caller's position on perp market
/// `market_id`, inline or in the pool, through the engine's `set_exits`: the position's
/// first take profit and first stop loss take its places, and the others are best effort.
/// Runs while the
/// exchange is paused; refused with `FeatureGateClosed` unless attached exits, and so new
/// claims and the core switch, are open, and with `HeapShort` on a heap of fewer than two
/// entries a ledger seat (`require_heap_room`), as a market created after the bit was set
/// has until the admin grows it. A list of no spec or of more than eight, or a spec
/// that contradicts itself, fails with `ExitInvalid`; a missing pool fails with
/// `ChainIncomplete`. Every refusal that depends on the seat (`ExitInvalid`, `ExitLimit`,
/// `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`, `HeapBestEffortFull`, `HeapFull`) is
/// written to the view as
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
    require_heap_room(heap.capacity(), accounts.exchange.seat_capacity)?;
    let mark = loaded.risk().usable_mark(now);
    let market = loaded.as_engine();
    let parents = engine_api::Parents::of(&market, now);
    let set = engine_api::set_exits(
        &mut ledger_account.seats,
        &mut store,
        &mut heap,
        &*market.params,
        mark,
        now,
        trader,
        &specs,
        Some(&parents),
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

/// Replaces the caller's exit on perp market `market_id` named by `handle` with `spec`,
/// through the engine's `replace_exit`, with the accounts of `set_trigger_v4`: as a cancel
/// and a set in one call, all or nothing, the new exit keeping the old one's slot, place
/// and heap room, so it is never refused for room. Gated as `set_trigger_v4`. A spec that
/// contradicts itself fails with `ExitInvalid`; every refusal that depends on the seat is
/// one result in the view: `ExitNotFound` for a handle that names no live exit of the seat
/// on the market, `ExitInvalid` or `ExitLimit` for a spec `set_trigger_v4` would refuse on
/// the position, and nothing is written for it. On success the result's `order_seq` is the
/// new exit's handle; the old one names nothing any more.
#[allow(clippy::too_many_arguments)]
pub fn replace_trigger_v4(
    ctx: Context<ExitCallV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    handle: u64,
    spec: ExitSpecInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "replace_trigger_v4")?;
    let spec = spec.to_engine();
    spec.check_form().map_err(engine)?;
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
    require_heap_room(heap.capacity(), accounts.exchange.seat_capacity)?;
    let mark = loaded.risk().usable_mark(now);
    let market = loaded.as_engine();
    let parents = engine_api::Parents::of(&market, now);
    let replaced = match engine_api::handle_from_stored(handle) {
        Some(handle) => engine_api::replace_exit(
            &mut ledger_account.seats,
            &mut store,
            &mut heap,
            &*market.params,
            mark,
            now,
            trader,
            handle,
            &spec,
            Some(&parents),
        )
        .map_err(engine)?,
        None => Err(EngineError::ExitNotFound),
    };
    let outcome = match replaced {
        Ok(new) => OrderResult {
            order_seq: engine_api::stored_handle(new).map_err(engine)?,
            ..result(client_order_id, RESULT_REPLACE_TRIGGER)
        },
        Err(refusal) => refused(
            client_order_id,
            RESULT_REPLACE_TRIGGER,
            STATUS_REFUSED,
            refusal.code() as u16,
            0,
        ),
    };
    push_result(&mut view, outcome)
}

/// Writes the caller's live exits on perp market `market_id` into its own view, with the
/// accounts of `set_trigger_v4`: the snapshot's seat part as `sync_view_v4` writes it, and
/// in its order region, in place of orders, one 64-byte line an exit (`ExitView`, at most
/// eight), marked by `EXITS_LISTED` and their count in the two bytes after the snapshot's
/// layout. Every exit that still protects the position or waits for its order's fills is
/// listed, those set on their own and those an order carried, each with the handle that
/// cancels or replaces it; the receipt secret, the heap entry, the list link and the key
/// epoch never are. Reads the ledger, the sidecar, the pool pages and the book and writes
/// none of them; the heap is checked as the market's and not read. Reads no feature bit
/// and runs while the exchange is paused, as `cancel_exits_v4`, so an owner reads its exits
/// under any stop. The view is the owner's alone to read, and holds the exits live when
/// the call ran.
pub fn list_exits_v4(
    ctx: Context<ExitCallV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "list_exits_v4")?;
    let root = RootFacts::of(&*load::<Root4Data>(&accounts.root4, Scope::Global)?);
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let ledger_account = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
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
    let store = pool.store()?;
    drop(ready_heap(&accounts.heap, market_id)?);
    let market = loaded.as_engine();
    let parents = engine_api::Parents::of(&market, now);
    let views = engine_api::exit_views(
        &ledger_account.seats,
        &store,
        market_id,
        trader,
        now,
        Some(&parents),
    )
    .map_err(engine)?;
    engine_api::snapshot_seat(
        &ledger_account.seats,
        &market,
        Some(&store),
        trader,
        &mut view.snapshot,
    )
    .map_err(engine)?;
    engine_api::lay_exit_views(&mut view.snapshot, &views);
    push_result(&mut view, result(client_order_id, RESULT_LIST_EXITS))
}

/// Takes back every exit of the caller's position on market `market_id` at once, without
/// handles, through the engine's `cancel_exits`, with the accounts of `set_trigger_v4`:
/// those that protect it, those that wait for their order's fills and those that no
/// longer protect anything. The position and the seat's orders are left as they are.
/// Reads no feature bit and runs while the exchange is paused, as `cancel_trigger_v4`
/// does. The result's `cancelled` is how many went, zero for a position with none.
pub fn cancel_exits_v4(
    ctx: Context<ExitCallV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cancel_exits_v4")?;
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
    let cancelled = engine_api::cancel_exits(
        &mut ledger_account.seats,
        &mut store,
        &mut heap,
        market_id,
        trader,
    )
    .map_err(engine)?;
    let outcome = OrderResult {
        cancelled: u64::from(cancelled),
        ..result(client_order_id, RESULT_CANCEL_EXITS)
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
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    /// Read only: it says whether the order an exit rides on still rests.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
}

/// Anyone releases up to `max`, 1 to `REAP_MAX` (`InvalidSettings` otherwise), of seat
/// `seat`'s exits on market `market_id` that no longer protect a position: expired, set
/// under an earlier epoch, whose position ended, flipped or left its slot, or that rode on
/// an order that has left the book (`book`) with nothing left to cover. A record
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
    let book = load::<BookData>(&accounts.book, Scope::Market(market_id))?;
    let parents = engine_api::Parents::of_book(&book.book, now);
    engine_api::reap_exits(
        &mut ledger.seats,
        &mut store,
        &mut heap,
        seat,
        market_id,
        now,
        usize::from(max),
        Some(&parents),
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
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`. Pass it
    /// writable whenever the root record lists one: the call is refused with
    /// `MarketExtMissing` otherwise, though this declaration does not mark it `mut`.
    pub market_ext: UncheckedAccount<'info>,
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
/// tape and in the counters, which move for fills alone: a pass that fills nothing writes
/// no public byte of them, whatever it fired, released or retried. A failure to record is
/// returned, so the fills it belongs to are rolled back with it.
#[inline(never)]
fn fired_exits(firing: &mut ExitFiring<'_, '_, '_, '_, '_>) -> Result<()> {
    let market_id = firing.market_id;
    let now = firing.env.now;
    let mut entries =
        vec![JournalEntry::zeroed(); engine_api::fire_journal_entries(firing.env.max_steps)];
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
    Ok(())
}

/// Fires up to `max`, 1 to `MAX_FIRES_PER_PASS` (`InvalidSettings` otherwise), of perp
/// market `market_id`'s exits whose trigger the mark (`MarketRisk::usable_mark`) has
/// crossed, deepest first and retried ones in turn (`engine_api::fire_exits`). Anyone may
/// call: the caller chooses only `max` and when to call, never a seat, a size or a price,
/// and sends the pass beside no other instruction of this program but `sync_price_v4`
/// (`fire_alone`). A paused exchange or market, a mark that is not usable and nothing due
/// all succeed and change nothing: while paused nothing fires (`firing_env` carries the
/// pause), and with the core switch off, a reduce-only market or a closed session the
/// fired orders match under a stop (`Trading::Stopped`). An exit whose position ended,
/// flipped or was opened again since, whose seat moved to a new epoch, or that expired is
/// released with no order, and so are the other exits of a position a pass ends. A missing
/// pool fails with `ChainIncomplete`, a heap entry that disagrees with its record with
/// `HeapCorrupt`, and an order that fails for the call and not its record (a market's
/// data missing, bytes that contradict each other) with that error, which changes nothing.
/// The market's risk row is rewritten from its accounts in the same instruction. The tape
/// and the statistics move for fills alone, so no public byte tells a pass that fired,
/// released or retried an exit from one that found nothing due.
pub fn fire_triggers_v4(ctx: Context<FireTriggersV4>, market_id: u8, max: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "fire_triggers_v4")?;
    fire_alone(&accounts.instructions)?;
    require!(
        (1..=MAX_FIRES_PER_PASS).contains(&usize::from(max)),
        OrderbookError::InvalidSettings
    );
    let now = Clock::get()?.unix_timestamp;
    let (root, gates, stamp, wait) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (
            RootFacts::of(&root),
            root.gates,
            root.page_stamp(),
            profit_wait_of(&root),
        )
    };
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    crate::instructions::v4_funding::settle_market(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.book,
        market_id,
        &mut loaded,
        now,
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
    store.set_group_waits(risk.group_waits(root.perp_mask, now, wait)?);
    let mut heap_data = ready_heap(&accounts.heap, market_id)?;
    let mut heap = TriggerHeap::open(&mut heap_data).map_err(engine)?;
    let trading = loaded.trading(if gates & CORE4 == 0 {
        engine_api::Trading::Stopped
    } else {
        engine_api::Trading::Open
    });
    let trading = engine_api::session_trading(
        crate::instructions::v4_sessions::stored_session(pages, market_id)?,
        true,
        trading,
    )
    .map_err(engine)?;
    let env = firing_env(&accounts.exchange, now, &risk.markets);
    let house = HouseCount::before(&accounts.root4, &ledger.seats, Some(&store), market_id)?;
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
    let house_lots = house.moved(&ledger.seats, Some(&store))?;
    move_house(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        market_id,
        &mut loaded,
        now,
        house_lots,
    )?;
    refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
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
