//! The move of the exchange from the current layout to the next
//! (docs/next-layout/06-cutover-gates-and-instruction-index.md, 9.6), in steps the admin
//! runs one transaction at a time.
//!
//! `freeze_v4` stamps the frozen layout on a paused exchange of the current layout, and
//! from then on every instruction but the move's own steps refuses, so no trader and no
//! keeper can change a seat, a book, a price or custody until the move ends. The steps
//! create every account the next layout reads that the current one does not have, each
//! paid by the exchange, and each records in the move's record what it found. Each step
//! may be sent again: it creates what is missing, grows what is short by one step,
//! rewrites what it owns and checks the rest, and never creates an account twice. The
//! ledger, every market, book, price and trigger book are carried by being left as they
//! are; the next layout reads them as the current layout wrote them.
//!
//! `activate_layout_v4` stamps the next layout once the record shows every step done
//! since the freeze and the sums agree: it is the one step that cannot be undone, since
//! the next layout's calls change seats from then on. Until it runs,
//! `abort_migration_v4` gives the exchange back to the current layout, still paused, with
//! nothing the current layout reads changed.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{
    clear_triggers, heap_entries_needed, homed_seats, init_risk_page, market_bit, meter_at_switch,
    require_no_trigger, require_stats_carried, risk_page_header, risk_row, set_principal,
    BookHeader, Census, Counters, Cursor, EngineError, FundingClock, FundingIndices, MarketParams,
    Meter, Migration, OpenInterest, Pool, Price, RiskRow, Switch, TriggerHeap,
    COUNT_SEATS_PER_CALL, KIND_PERP, MARKETS, RISK_PAGES, STEP_CURSOR, STEP_METER, STEP_ROOT4,
    STEP_SIDECAR, STEP_STATS4,
};

use crate::custody::checked_custody;
use crate::ephemeral::{self, PermissionAccounts};
use crate::errors::{engine, trigger, OrderbookError};
use crate::instructions::v4_funding::{
    check_ext_settings, MarketExtData, MarketExtSettings, MARKET_EXT_SEED,
};
use crate::instructions::v4_inbox::{
    cursor_at_inbox, inbox_code, CursorData, CURSOR_SEED, INBOX_SEED,
};
use crate::instructions::v4_reconcile::METER_SEED;
use crate::instructions::v4_triggers::{
    heap_capacity_of, heap_len, publish_heap_capacity, published_steps, HeapData,
    HEAP_CREATE_ENTRIES, HEAP_GROW_ENTRIES, HEAP_MAX_ENTRIES, HEAP_SEED,
};
use crate::layout::require_gate;
use crate::loader::{
    finalize, finalize_sized, finalize_whole, is_unready, load, load_frozen_ledger, load_ledger,
    load_mut, load_triggers_mut, open_book, ready_data, ready_sized_data_mut, Scope,
};
use crate::pool::{
    page_capacity, page_scope, pool_page_len, read_page, read_sidecar, ready_page,
    require_page_number, seats_of, sidecar_len, sidecar_rows_mut, write_page_number, PoolPageData,
    SidecarData, CREATE_SLOTS, GROW_SLOTS, HOME_PAGES_ON, MAX_PAGE_SLOTS, POOL_SEED, POOL_TAIL,
    SIDECAR_SEED,
};
use crate::state::{
    BookData, Exchange, Header, MarketData, PriceData, RollupAccount, StatsData, TriggerData,
    BOOK_SEED, EXCHANGE_SEED, GROWTH_STEP, HEADER_LEN, LAYOUT_M4, LAYOUT_V3, LAYOUT_V4,
    LEDGER_SEED, MARKET_SEED, MAX_MARKETS, PERMISSION_SEED, STATS_SEED, TRIGGER_SEED,
};
use crate::v4::{
    create_account, create_sized_account, page_stamp_of, put_row, refresh_row, RiskPageData,
    Root4Data, Stats4Data, RISK_SEED, ROOT4_SEED, STATS4_SEED,
};

/// The seed of the move's record.
pub const MIGRATION_SEED: &[u8] = b"migration";
/// The seed of the census, which only the program reads.
pub const CENSUS_SEED: &[u8] = b"census";

impl RollupAccount for Migration {
    const TAG: [u8; 8] = *b"nwmigrat";
    const SEED: &'static [u8] = MIGRATION_SEED;
}

impl RollupAccount for Census {
    const TAG: [u8; 8] = *b"nwcensus";
    const SEED: &'static [u8] = CENSUS_SEED;
}

const _: () = assert!(Migration::LEN == HEADER_LEN + noirwire_orderbook_engine::MIGRATION_LEN);
const _: () = assert!(Migration::LEN == 184);
const _: () = assert!(Census::LEN == HEADER_LEN + noirwire_orderbook_engine::CENSUS_LEN);
const _: () = assert!(MAX_MARKETS == MARKETS);

fn record_mut<'a>(account: &'a AccountInfo<'_>) -> Result<core::cell::RefMut<'a, Migration>> {
    load_mut::<Migration>(account, Scope::Global)
}

fn record_of(account: &AccountInfo) -> Result<Migration> {
    Ok(*load::<Migration>(account, Scope::Global)?)
}

/// Creates `account`, a kind of one constant length, empty and ready, when it holds no
/// account yet; leaves an account that exists to its loader.
fn ensure<'info, T: RollupAccount>(
    exchange: &Account<'info, Exchange>,
    account: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    scope: Scope<'_>,
    bump: u8,
) -> Result<()> {
    if !account.data_is_empty() {
        return Ok(());
    }
    create_account::<T>(exchange, account, vault, scope, bump)?;
    finalize::<T>(account, scope, |_| Ok(()))
}

/// The accounts of `freeze_v4`.
#[derive(Accounts)]
pub struct FreezeV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here on the first freeze, inside the rollup; checked by the loader
    /// against its seeds, tag, size and readiness after.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Created here, sealed, on the first freeze, inside the rollup; checked by the
    /// loader against its seeds, tag, size and readiness after.
    #[account(mut, seeds = [CENSUS_SEED], bump)]
    pub census: UncheckedAccount<'info>,
    /// CHECK: The census's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, census.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub census_permission: UncheckedAccount<'info>,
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

/// Admin only, on the current layout, while the exchange is paused (`MigrationNotPaused`)
/// and no shortfall sweep of the current layout is under way (`MigrationLedgerBusy`), for
/// a ledger of any size the program allows (a heap grows to two entries a seat of the
/// largest, `HEAP_MAX_ENTRIES`): creates the move's record and the sealed census on the
/// first freeze, clears what every step found before, records the ledger's seats and the
/// exchange's perp markets, starts the census at its first seat and stamps the frozen
/// layout. From here every instruction but the move's steps refuses with
/// `LayoutNotActive`, `set_paused` included, so the exchange stays paused until the
/// switch or the abort.
pub fn freeze_v4(mut ctx: Context<FreezeV4>) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "freeze_v4")?;
    require!(accounts.exchange.paused, OrderbookError::MigrationNotPaused);
    let seats = accounts.exchange.seat_capacity;
    {
        let ledger = load_ledger(&accounts.exchange, &accounts.ledger)?;
        require!(
            ledger.header.reconcile_cursor == 0,
            OrderbookError::MigrationLedgerBusy
        );
        require!(
            u32::try_from(ledger.seats.len()).ok() == Some(seats),
            OrderbookError::MigrationMarketMismatch
        );
    }
    ensure::<Migration>(
        &accounts.exchange,
        &accounts.migration,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.migration,
    )?;
    if accounts.census.data_is_empty() {
        let bump = ctx.bumps.census;
        create_account::<Census>(
            &accounts.exchange,
            &accounts.census,
            &accounts.vault,
            Scope::Global,
            bump,
        )?;
        ephemeral::seal::<Census>(
            &accounts.exchange,
            &accounts.census,
            &PermissionAccounts {
                permission: &accounts.census_permission,
                permission_program: &accounts.permission_program,
                vault: &accounts.vault,
                magic_program: &accounts.magic_program,
            },
            Scope::Global,
            bump,
        )?;
        finalize::<Census>(&accounts.census, Scope::Global, |_| Ok(()))?;
    }
    *load_mut::<Census>(&accounts.census, Scope::Global)? = Census::new(seats);
    {
        let mut record = record_mut(&accounts.migration)?;
        *record = record
            .freeze(seats, accounts.exchange.perp_markets)
            .map_err(engine)?;
    }
    accounts.exchange.layout = LAYOUT_M4;
    Ok(())
}

/// The accounts of `abort_migration_v4`.
#[derive(Accounts)]
pub struct AbortMigrationV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
}

/// Admin only, while frozen: gives the exchange back to the current layout, still paused.
/// Nothing the current layout reads was written by any step but the clearing step, which
/// dropped take profits and stop losses as their owners cancelling them would, so it runs
/// as before the freeze once the admin unpauses it. It reads no account of the move, so it
/// runs whatever the record holds; the record and the accounts the steps created stay,
/// paid for and unread, and the next freeze clears the record and its steps check the
/// accounts again.
pub fn abort_migration_v4(mut ctx: Context<AbortMigrationV4>) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "abort_migration_v4")?;
    accounts.exchange.layout = LAYOUT_V3;
    Ok(())
}

/// The accounts of `close_moved_account_v4`.
#[derive(Accounts)]
pub struct CloseMovedAccountV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: An account the move's steps created, checked in the handler by its kind's tag
    /// and its address from its kind's seeds and its stored bump.
    #[account(mut)]
    pub account: UncheckedAccount<'info>,
    /// CHECK: The account's permission, at the one address the permission program derives
    /// for it: named writable and closed for a sealed kind, read-only and not read otherwise,
    /// since the rollup refuses a missing account named writable.
    #[account(
        seeds = [PERMISSION_SEED, account.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub permission: UncheckedAccount<'info>,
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

/// Admin only, on the current layout, so after an abort: closes one account the move's
/// steps created, with its permission when it is sealed, and gives its rent back to the
/// exchange. `kind` names it, and `id` its page or market where it has one: 0 the record,
/// 1 the census, 2 the root record, 3 Stats4, 4 risk page `id`, 5 the meter, 6 the deposit
/// cursor, 7 the sidecar, 8 pool page `id`, 9 market `id`'s heap, 10 market `id`'s
/// extension; any other `kind` is `InvalidSettings`. The account must carry its kind's tag
/// at the address its kind's seeds and its stored bump derive (`WrongDerivation`). The
/// current layout reads none of them, and a later freeze creates each again.
pub fn close_moved_account_v4(ctx: Context<CloseMovedAccountV4>, kind: u8, id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_moved_account_v4")?;
    let market = Scope::Market(id);
    match kind {
        0 => close_moved::<Migration>(accounts, Scope::Global, false),
        1 => close_moved::<Census>(accounts, Scope::Global, true),
        2 => close_moved::<Root4Data>(accounts, Scope::Global, false),
        3 => close_moved::<Stats4Data>(accounts, Scope::Global, false),
        4 => close_moved::<RiskPageData>(accounts, market, false),
        5 => close_moved::<Meter>(accounts, Scope::Global, false),
        6 => close_moved::<CursorData>(accounts, Scope::Global, false),
        7 => close_moved::<SidecarData>(accounts, Scope::Global, true),
        8 => close_moved::<PoolPageData>(accounts, page_scope(u32::from(id)), true),
        9 => close_moved::<HeapData>(accounts, market, true),
        10 => close_moved::<MarketExtData>(accounts, market, false),
        _ => err!(OrderbookError::InvalidSettings),
    }
}

/// Closes `accounts.account` as an account of kind `T` in `scope`, its permission first when
/// it is `sealed`.
fn close_moved<T: RollupAccount>(
    accounts: &CloseMovedAccountV4,
    scope: Scope,
    sealed: bool,
) -> Result<()> {
    let header = {
        let data = accounts.account.try_borrow_data()?;
        let bytes = data
            .get(..HEADER_LEN)
            .ok_or(OrderbookError::AccountMissing)?;
        *bytemuck::from_bytes::<Header>(bytes)
    };
    let bump = [header.bump];
    let derived = Pubkey::create_program_address(&scope.seeds::<T>(&bump), &crate::ID);
    require!(
        header.tag == T::TAG && derived == Ok(accounts.account.key()),
        OrderbookError::WrongDerivation
    );
    if sealed {
        ephemeral::close_permission::<T>(
            &accounts.exchange,
            &accounts.account,
            &PermissionAccounts {
                permission: &accounts.permission,
                permission_program: &accounts.permission_program,
                vault: &accounts.vault,
                magic_program: &accounts.magic_program,
            },
            scope,
            header.bump,
        )?;
    }
    ephemeral::close(&accounts.exchange, &accounts.account, &accounts.vault)
}

/// The accounts of `clear_triggers_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ClearTriggersV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: The market's trigger book of the current layout at its address: checked by
    /// the loader against its seeds, tag, size and readiness, or holding no account.
    #[account(mut, seeds = [TRIGGER_SEED, &[market_id]], bump)]
    pub triggers: UncheckedAccount<'info>,
}

/// Admin only, while frozen: drops every take profit and stop loss of the current layout
/// that the next `CLEAR_SEATS_PER_CALL` seats hold on perp market `market_id` of the
/// freeze (`MigrationMarketMismatch` otherwise), live or dead, as their owners cancelling
/// them would: each record leaves its heap and is zeroed. Records hold no money, and no
/// seat is read or written. A market with no trigger book, or one never made ready, holds
/// none and is cleared in one call. The record keeps where the next call starts and marks
/// the market once every seat of the ledger is past; a call after that changes nothing.
/// Every call reads the same number of seats, so how far it got tells nobody how many
/// records it found.
pub fn clear_triggers_v4(ctx: Context<ClearTriggersV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "clear_triggers_v4")?;
    let mut record = record_of(&accounts.migration)?;
    let Some((from, to)) = record.clear_window(market_id).map_err(engine)? else {
        return Ok(());
    };
    let scope = Scope::Market(market_id);
    let holds_none =
        accounts.triggers.data_is_empty() || is_unready::<TriggerData>(&accounts.triggers, scope)?;
    let to = if holds_none {
        record.seats
    } else {
        let mut data = load_triggers_mut(&accounts.triggers, market_id)?;
        let mut book = open_book(&mut data)?;
        clear_triggers(&mut book, from, to).map_err(trigger)?;
        to
    };
    record.record_cleared(market_id, to).map_err(engine)?;
    *record_mut(&accounts.migration)? = record;
    Ok(())
}

/// One market of the current layout as its accounts hold it.
struct Existing {
    id: u8,
    params: MarketParams,
    price: Price,
    book: BookHeader,
}

/// Every market of the current layout, from `remaining`, which names each id below
/// `MAX_MARKETS` in rising order: an id with a market as its market, book and price feed,
/// each ready, and an id with none as its market's address alone, which must hold no
/// account. A list that leaves an id out is refused, so no market stays out of the root
/// record.
fn existing_markets(remaining: &[AccountInfo]) -> Result<Vec<Existing>> {
    let mut markets = Vec::new();
    let mut rest = remaining;
    for id in (0u8..).take(MAX_MARKETS) {
        let (first, after_first) = rest
            .split_first()
            .ok_or(OrderbookError::MarketDataMissing)?;
        if first.data_is_empty() {
            let (expected, _) = Pubkey::find_program_address(&[MARKET_SEED, &[id]], &crate::ID);
            require_keys_eq!(*first.key, expected, OrderbookError::WrongDerivation);
            rest = after_first;
            continue;
        }
        let [market, book, price, after @ ..] = rest else {
            return Err(OrderbookError::MalformedRemainingAccounts.into());
        };
        let scope = Scope::Market(id);
        markets.push(Existing {
            id,
            params: load::<MarketData>(market, scope)?.params,
            price: load::<PriceData>(price, scope)?.price,
            book: load::<BookData>(book, scope)?.book.header,
        });
        rest = after;
    }
    require!(rest.is_empty(), OrderbookError::MalformedRemainingAccounts);
    Ok(markets)
}

fn mask_of<'a>(ids: impl Iterator<Item = &'a u8>) -> Result<u64> {
    ids.map(|id| market_bit(*id).ok_or(OrderbookError::MigrationMarketMismatch))
        .try_fold(0u64, |mask, bit| Ok(mask | bit?))
}

/// The accounts of `migrate_root_v4`. The remaining accounts name every market id below
/// `MAX_MARKETS`, as `existing_markets` reads them.
#[derive(Accounts)]
pub struct MigrateRootV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: The current layout's statistics, checked by the loader.
    #[account(seeds = [STATS_SEED], bump)]
    pub stats: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [RISK_SEED, &[0u8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, while frozen: creates the root record, the next layout's statistics and
/// risk page 0 where they are missing, and writes them from the current layout's
/// accounts. The root record names every market the remaining accounts hold (every perp
/// of the exchange among them, `MigrationMarketMismatch` otherwise) with every feature gate
/// closed; the statistics hold the current layout's counts and columns, each market's
/// open interest equal to its book's (`MigrationSumMismatch`); and each market's row is
/// mirrored from its market, book and price, keeping the asset class a row already holds.
pub fn migrate_root_v4(ctx: Context<MigrateRootV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_root_v4")?;
    migrate_root(&ctx, Clock::get()?.unix_timestamp)
}

/// `migrate_root_v4` with the rows stamped at `now`.
pub(crate) fn migrate_root(ctx: &Context<MigrateRootV4>, now: i64) -> Result<()> {
    let accounts = &ctx.accounts;
    let markets = existing_markets(ctx.remaining_accounts)?;
    let created = mask_of(markets.iter().map(|market| &market.id))?;
    let perps = mask_of(
        markets
            .iter()
            .filter(|market| market.params.kind == KIND_PERP)
            .map(|market| &market.id),
    )?;
    require!(
        perps == u64::from(accounts.exchange.perp_markets),
        OrderbookError::MigrationMarketMismatch
    );
    let old = *load::<StatsData>(&accounts.stats, Scope::Global)?;
    for market in &markets {
        let published = old
            .open_interest
            .get(usize::from(market.id))
            .copied()
            .unwrap_or(0);
        require!(
            published == market.book.open_interest,
            OrderbookError::MigrationSumMismatch
        );
    }
    ensure::<Root4Data>(
        &accounts.exchange,
        &accounts.root4,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.root4,
    )?;
    {
        let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
        root.created_mask = created;
        root.perp_mask = perps;
    }
    ensure::<Stats4Data>(
        &accounts.exchange,
        &accounts.stats4,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.stats4,
    )?;
    {
        let mut stats4 = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;
        *stats4 = Stats4Data::zeroed();
        stats4.orders = old.orders;
        stats4.fills = old.fills;
        for (to, from) in stats4.volume.iter_mut().zip(old.volume.iter()) {
            *to = *from;
        }
        for (to, from) in stats4
            .open_interest
            .iter_mut()
            .zip(old.open_interest.iter())
        {
            *to = *from;
        }
    }
    if accounts.risk_page.data_is_empty() {
        create_account::<RiskPageData>(
            &accounts.exchange,
            &accounts.risk_page,
            &accounts.vault,
            Scope::Market(0),
            ctx.bumps.risk_page,
        )?;
        finalize_whole::<RiskPageData>(&accounts.risk_page, Scope::Market(0), |bytes| {
            init_risk_page(bytes, 0).map_err(engine)
        })?;
    }
    let stamp = page_stamp_of(&accounts.root4)?;
    for market in &markets {
        let stored = {
            let data = ready_data(
                &accounts.risk_page,
                Scope::Market(0),
                RiskPageData::TAG,
                RiskPageData::SEED,
                RiskPageData::LEN,
            )?;
            match risk_row(&data, market.id) {
                Ok(row) => row,
                Err(EngineError::RiskRowMissing) => RiskRow::default(),
                Err(error) => return Err(engine(error)),
            }
        };
        let row = stored
            .mirrored(&market.params, &market.price, &market.book)
            .map_err(engine)?;
        put_row(&accounts.risk_page, market.id, &row, now, stamp)?;
    }
    let mut record = record_mut(&accounts.migration)?;
    record.markets = u8::try_from(created).map_err(|_| OrderbookError::MigrationMarketMismatch)?;
    record.risk_pages |= 1;
    record.steps |= STEP_ROOT4 | STEP_STATS4;
    Ok(())
}

/// The accounts of `migrate_risk_page_v4`.
#[derive(Accounts)]
#[instruction(page: u8)]
pub struct MigrateRiskPageV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [RISK_SEED, &[page]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, while frozen: creates risk page `page`, one of 1 to 6 (`RiskPageMismatch`
/// otherwise), with no row, where it is missing. The current layout has no market id from
/// 8 up, so a page that exists must hold no row (`MigrationMarketMismatch`).
pub fn migrate_risk_page_v4(ctx: Context<MigrateRiskPageV4>, page: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_risk_page_v4")?;
    require!(
        (1..RISK_PAGES).contains(&usize::from(page)),
        OrderbookError::RiskPageMismatch
    );
    let scope = Scope::Market(page);
    if accounts.risk_page.data_is_empty() {
        create_account::<RiskPageData>(
            &accounts.exchange,
            &accounts.risk_page,
            &accounts.vault,
            scope,
            ctx.bumps.risk_page,
        )?;
        finalize_whole::<RiskPageData>(&accounts.risk_page, scope, |bytes| {
            init_risk_page(bytes, page).map_err(engine)
        })?;
    }
    {
        let data = ready_data(
            &accounts.risk_page,
            scope,
            RiskPageData::TAG,
            RiskPageData::SEED,
            RiskPageData::LEN,
        )?;
        let header = risk_page_header(&data).map_err(engine)?;
        require!(header.present == 0, OrderbookError::MigrationMarketMismatch);
    }
    let bit = 1u8
        .checked_shl(u32::from(page))
        .ok_or(OrderbookError::RiskPageMismatch)?;
    record_mut(&accounts.migration)?.risk_pages |= bit;
    Ok(())
}

/// The accounts of `migrate_pool_page_v4`.
#[derive(Accounts)]
#[instruction(page: u32)]
pub struct MigratePoolPageV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [POOL_SEED, &page.to_le_bytes()], bump)]
    pub pool_page: UncheckedAccount<'info>,
    /// CHECK: The page's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, pool_page.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub page_permission: UncheckedAccount<'info>,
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

/// Admin only, while frozen: takes pool page `page`, one of 1 to 8 (`PoolPageMismatch`
/// otherwise), one growth step towards the slots the switch needs, one for each seat of
/// the frozen ledger the page is home to: it creates the page, sealed and ready, when it is
/// missing, and grows it otherwise. Once the page holds at least that, its reserve is set
/// to those slots, the ones only a liquidation takeover may claim, and the record takes the
/// page. A page that already holds more keeps them. The slots ordinary claims use are added
/// after the switch with `grow_pool_page_v4`.
pub fn migrate_pool_page_v4(ctx: Context<MigratePoolPageV4>, page: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_pool_page_v4")?;
    require_page_number(page)?;
    let seats = record_of(&accounts.migration)?.seats;
    let reserve = homed_seats(page, seats).map_err(engine)?;
    let slots = reserve.max(1);
    require!(slots <= MAX_PAGE_SLOTS, OrderbookError::InvalidGrowth);
    let scope = page_scope(page);
    if accounts.pool_page.data_is_empty() {
        let capacity = slots.min(u32::from(CREATE_SLOTS));
        let len = pool_page_len(capacity).ok_or(OrderbookError::MathOverflow)?;
        let bump = ctx.bumps.pool_page;
        create_sized_account::<PoolPageData>(
            &accounts.exchange,
            &accounts.pool_page,
            &accounts.vault,
            scope,
            bump,
            len,
        )?;
        write_page_number(&accounts.pool_page, page)?;
        ephemeral::seal::<PoolPageData>(
            &accounts.exchange,
            &accounts.pool_page,
            &PermissionAccounts {
                permission: &accounts.page_permission,
                permission_program: &accounts.permission_program,
                vault: &accounts.vault,
                magic_program: &accounts.magic_program,
            },
            scope,
            bump,
        )?;
        finalize_sized::<PoolPageData>(&accounts.pool_page, scope, len, |data| {
            let bytes = data
                .get_mut(HEADER_LEN..)
                .ok_or(OrderbookError::WrongSize)?;
            let mut pool = Pool::from_bytes(bytes).map_err(engine)?;
            pool.grow(capacity).map_err(engine)?;
            pool.set_limits(u32::MAX, u32::MAX);
            Ok(())
        })?;
    } else {
        let capacity = held_slots(&accounts.pool_page, page)?;
        if capacity < slots {
            let step = (slots - capacity).min(u32::from(GROW_SLOTS));
            grow_page(
                &accounts.exchange,
                &accounts.pool_page,
                &accounts.vault,
                capacity,
                step,
            )?;
        }
    }
    let capacity = held_slots(&accounts.pool_page, page)?;
    if capacity < slots {
        return Ok(());
    }
    {
        let (_, mut data) = ready_page(&accounts.pool_page)?;
        let bytes = data
            .get_mut(HEADER_LEN..)
            .ok_or(OrderbookError::WrongSize)?;
        Pool::from_bytes(bytes)
            .map_err(engine)?
            .set_reserve(reserve);
    }
    record_mut(&accounts.migration)?
        .record_page(page, capacity, reserve)
        .map_err(engine)
}

/// The slots ready pool page `page` holds.
fn held_slots(account: &AccountInfo, page: u32) -> Result<u32> {
    let (stated, data) = ready_page(account)?;
    require!(stated == page, OrderbookError::PoolPageMismatch);
    page_capacity(&data)
}

/// `grow_pool_page_v4`'s growth: `step` more slots, the new bytes zeroed, the capacity
/// raised in the same instruction.
fn grow_page<'info>(
    exchange: &Account<'info, Exchange>,
    page: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    capacity: u32,
    step: u32,
) -> Result<()> {
    let grown = capacity
        .checked_add(step)
        .filter(|grown| *grown <= MAX_PAGE_SLOTS)
        .ok_or(OrderbookError::InvalidGrowth)?;
    let len = pool_page_len(grown).ok_or(OrderbookError::MathOverflow)?;
    ephemeral::grow(
        exchange,
        page,
        vault,
        len,
        u32::try_from(len).map_err(|_| OrderbookError::MathOverflow)?,
    )?;
    let mut data = page.try_borrow_mut_data()?;
    require!(data.len() == len, OrderbookError::InvalidGrowth);
    let first_new = pool_page_len(capacity)
        .and_then(|old| old.checked_sub(POOL_TAIL))
        .ok_or(OrderbookError::MathOverflow)?;
    // Security: the pool reads a slot past its bump as never handed out only when it is
    // zero, so the new slots and the tail are zeroed here and not left to the rollup.
    data.get_mut(first_new..)
        .ok_or(OrderbookError::InvalidGrowth)?
        .fill(0);
    let bytes = data
        .get_mut(HEADER_LEN..)
        .ok_or(OrderbookError::WrongSize)?;
    Pool::from_bytes(bytes)
        .and_then(|mut pool| pool.grow(grown))
        .map_err(engine)
}

/// The accounts of `migrate_sidecar_v4`. The call that completes the sidecar names the
/// eight pool pages after them, each once, in any order.
#[derive(Accounts)]
pub struct MigrateSidecarV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: The ledger at its address, read for the seats it holds.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Created and grown here, inside the rollup; checked by the loader once full.
    #[account(mut, seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
    /// CHECK: The sidecar's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, sidecar.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub sidecar_permission: UncheckedAccount<'info>,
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

/// Admin only, while frozen, after the root record step: takes the sidecar one growth
/// step towards a row for every seat of the ledger, creating it sealed when it is missing;
/// every row it gains is zero, a seat with no overflow position. The call that finds it
/// full needs every pool page recorded with its reserve (`MigrationStepOrder`) and named
/// once in the remaining accounts, ready (`PoolPageMismatch`); it marks the sidecar ready
/// with a row for every seat and turns the pool on (`Root4Data::home_pages`). A sidecar a
/// smaller ledger left ready grows the same way and is rewritten for the seats now.
pub fn migrate_sidecar_v4(ctx: Context<MigrateSidecarV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_sidecar_v4")?;
    let record = record_of(&accounts.migration)?;
    record.require_steps(STEP_ROOT4).map_err(engine)?;
    let seats = seats_of(&accounts.ledger)?;
    let rows = u32::try_from(seats).map_err(|_| OrderbookError::MathOverflow)?;
    require!(
        rows == record.seats,
        OrderbookError::MigrationMarketMismatch
    );
    let full = sidecar_len(seats).ok_or(OrderbookError::MathOverflow)?;
    if accounts.sidecar.data_is_empty() {
        create_sized_account::<SidecarData>(
            &accounts.exchange,
            &accounts.sidecar,
            &accounts.vault,
            Scope::Global,
            ctx.bumps.sidecar,
            full,
        )?;
        ephemeral::seal::<SidecarData>(
            &accounts.exchange,
            &accounts.sidecar,
            &PermissionAccounts {
                permission: &accounts.sidecar_permission,
                permission_program: &accounts.permission_program,
                vault: &accounts.vault,
                magic_program: &accounts.magic_program,
            },
            Scope::Global,
            ctx.bumps.sidecar,
        )?;
    } else if accounts.sidecar.data_len() < full {
        let old = accounts.sidecar.data_len();
        let grown = old
            .checked_add(GROWTH_STEP as usize)
            .ok_or(OrderbookError::MathOverflow)?
            .min(full);
        ephemeral::grow(
            &accounts.exchange,
            &accounts.sidecar,
            &accounts.vault,
            full,
            u32::try_from(grown).map_err(|_| OrderbookError::MathOverflow)?,
        )?;
        // Security: a zero row is a seat with no overflow position, so the grown rows are
        // zeroed here and not left to the rollup.
        accounts
            .sidecar
            .try_borrow_mut_data()?
            .get_mut(old..)
            .ok_or(OrderbookError::InvalidGrowth)?
            .fill(0);
    }
    if accounts.sidecar.data_len() < full {
        return Ok(());
    }
    require!(
        record.pool_pages == noirwire_orderbook_engine::POOL_PAGES_ALL,
        OrderbookError::MigrationStepOrder
    );
    let mut named = 0u16;
    for account in ctx.remaining_accounts {
        let (page, _) = read_page(account)?;
        let bit = 1u16
            .checked_shl(page)
            .ok_or(OrderbookError::PoolPageMismatch)?;
        require!(named & bit == 0, OrderbookError::PoolPageMismatch);
        named |= bit;
    }
    require!(
        named == noirwire_orderbook_engine::POOL_PAGES_ALL,
        OrderbookError::PoolPageMismatch
    );
    let write_rows = |data: &mut [u8]| -> Result<()> {
        let prefix = data
            .get_mut(HEADER_LEN..SidecarData::LEN)
            .ok_or(OrderbookError::WrongSize)?;
        let sidecar: &mut SidecarData =
            bytemuck::try_from_bytes_mut(prefix).map_err(|_| OrderbookError::Unaligned)?;
        sidecar.capacity = rows;
        sidecar.rows_ready = rows;
        Ok(())
    };
    if is_unready::<SidecarData>(&accounts.sidecar, Scope::Global)? {
        finalize_sized::<SidecarData>(&accounts.sidecar, Scope::Global, full, write_rows)?;
    } else {
        let mut data = ready_sized_data_mut(
            &accounts.sidecar,
            Scope::Global,
            SidecarData::TAG,
            SidecarData::SEED,
        )?;
        write_rows(&mut data)?;
    }
    read_sidecar(&accounts.sidecar, seats)?;
    load_mut::<Root4Data>(&accounts.root4, Scope::Global)?.home_pages = HOME_PAGES_ON;
    let mut record = record_mut(&accounts.migration)?;
    record.sidecar_rows = rows;
    record.steps |= STEP_SIDECAR;
    Ok(())
}

/// The accounts of `migrate_heap_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct MigrateHeapV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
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

/// Admin only, while frozen, after the root record step: takes perp market `market_id`'s
/// trigger heap one growth step towards two entries for every seat of the ledger, creating
/// it sealed, empty and ready when it is missing, and publishes the capacity it holds in
/// the root record, as `add_heap_v4` and `grow_heap_v4` do. A market that is not a perp of
/// the freeze is `MigrationMarketMismatch`.
pub fn migrate_heap_v4(ctx: Context<MigrateHeapV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_heap_v4")?;
    let record = record_of(&accounts.migration)?;
    record.require_steps(STEP_ROOT4).map_err(engine)?;
    record.require_perp(market_id).map_err(engine)?;
    let needed = heap_entries_needed(record.seats);
    let scope = Scope::Market(market_id);
    if accounts.heap.data_is_empty() {
        let len = heap_len(HEAP_CREATE_ENTRIES).ok_or(OrderbookError::MathOverflow)?;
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
    } else {
        let (capacity, old_len) = heap_held(&accounts.heap, market_id)?;
        if u64::from(capacity) < needed {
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
            // Security: the engine reads a heap's new entries and arrays as empty only when
            // they are zero, so the grown bytes are zeroed here and not left to the rollup.
            data.get_mut(old_len..)
                .ok_or(OrderbookError::InvalidGrowth)?
                .fill(0);
            TriggerHeap::grow(&mut data, grown).map_err(engine)?;
        }
    }
    let (capacity, _) = heap_held(&accounts.heap, market_id)?;
    publish_heap_capacity(&accounts.root4, market_id, capacity)?;
    record_mut(&accounts.migration)?
        .record_heap(market_id, capacity)
        .map_err(engine)
}

/// The capacity and length of market `market_id`'s ready heap.
fn heap_held(account: &AccountInfo, market_id: u8) -> Result<(u32, usize)> {
    let mut data = ready_sized_data_mut(
        account,
        Scope::Market(market_id),
        HeapData::TAG,
        HeapData::SEED,
    )?;
    let len = data.len();
    let capacity = TriggerHeap::open(&mut data).map_err(engine)?.capacity();
    Ok((capacity, len))
}

/// The accounts of `migrate_market_ext_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct MigrateMarketExtV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [MARKET_EXT_SEED, &[market_id]], bump)]
    pub market_ext: UncheckedAccount<'info>,
    /// CHECK: Checked by `refresh_row` against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, while frozen, after the root record step: gives perp market `market_id` of
/// the freeze (`MigrationMarketMismatch` otherwise) its extension, created where it is
/// missing and written whole as `attach_market_ext_v4` writes it, with every feature gate
/// closed: `settings`, the book's funding index and the clock idle, so the market keeps the
/// current funding rule until `NEW_FUNDING` is set. The root record lists the extension
/// and the market's row takes the asset class. Settings the attach refuses
/// (`v4_funding::check_ext_settings`) are `FundingSettingsInvalid`.
pub fn migrate_market_ext_v4(
    ctx: Context<MigrateMarketExtV4>,
    market_id: u8,
    settings: MarketExtSettings,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_market_ext_v4")?;
    migrate_market_ext(&ctx, market_id, settings, Clock::get()?.unix_timestamp)
}

/// `migrate_market_ext_v4` with the row stamped at `now`.
pub(crate) fn migrate_market_ext(
    ctx: &Context<MigrateMarketExtV4>,
    market_id: u8,
    settings: MarketExtSettings,
    now: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    let record = record_of(&accounts.migration)?;
    record.require_steps(STEP_ROOT4).map_err(engine)?;
    let bit = record.require_perp(market_id).map_err(engine)?;
    let scope = Scope::Market(market_id);
    let funding_index = {
        let market = load::<MarketData>(&accounts.market, scope)?;
        require!(
            market.params.kind == KIND_PERP,
            OrderbookError::MigrationMarketMismatch
        );
        check_ext_settings(&settings, &market.params)?;
        load::<BookData>(&accounts.book, scope)?
            .book
            .header
            .funding_index
    };
    ensure::<MarketExtData>(
        &accounts.exchange,
        &accounts.market_ext,
        &accounts.vault,
        scope,
        ctx.bumps.market_ext,
    )?;
    *load_mut::<MarketExtData>(&accounts.market_ext, scope)? = MarketExtData {
        asset_class: settings.asset_class,
        base_micro_bp: settings.base_micro_bp,
        skew_max_micro_bp: settings.skew_max_micro_bp,
        mult_ppm: settings.mult_ppm,
        scale_atoms: settings.scale_atoms,
        funding_index,
        clock: FundingClock::zeroed(),
        ..MarketExtData::zeroed()
    };
    load_mut::<Root4Data>(&accounts.root4, Scope::Global)?.market_ext_mask |= u64::from(bit);
    let stamp = page_stamp_of(&accounts.root4)?;
    refresh_row(&accounts.risk_page, market_id, now, stamp, |row| {
        Ok(RiskRow {
            asset_class: settings.asset_class,
            ..row
        })
    })?;
    record_mut(&accounts.migration)?.exts |= bit;
    Ok(())
}

/// The accounts of `count_seats_v4`. The remaining accounts name, for each perp market of
/// the freeze in rising id, its book and its trigger book, writable; a market with no
/// trigger book is named by the trigger book's address alone, which must hold no account.
#[derive(Accounts)]
pub struct CountSeatsV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [CENSUS_SEED], bump)]
    pub census: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by its reader against its seeds, tag and a row a seat. Written: each counted seat's principal.
    #[account(mut, seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
}

/// A perp market's book and trigger book as `count_seats_v4` names them.
struct PerpAccounts<'a, 'info> {
    id: u8,
    funding_index: i64,
    open_interest: u64,
    triggers: Option<&'a AccountInfo<'info>>,
}

fn perp_accounts<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    perps: u8,
) -> Result<Vec<PerpAccounts<'a, 'info>>> {
    let ids = (0u8..)
        .take(MARKETS)
        .filter(|id| perps.checked_shr(u32::from(*id)).unwrap_or(0) & 1 != 0);
    let mut named = Vec::new();
    let mut rest = remaining;
    for id in ids {
        let [book, triggers, after @ ..] = rest else {
            return Err(OrderbookError::MigrationMarketMismatch.into());
        };
        let scope = Scope::Market(id);
        let header = load::<BookData>(book, scope)?.book.header;
        let triggers = if triggers.data_is_empty() {
            let (expected, _) = Pubkey::find_program_address(&[TRIGGER_SEED, &[id]], &crate::ID);
            require_keys_eq!(*triggers.key, expected, OrderbookError::WrongDerivation);
            None
        } else if is_unready::<TriggerData>(triggers, scope)? {
            None
        } else {
            Some(triggers)
        };
        named.push(PerpAccounts {
            id,
            funding_index: header.funding_index,
            open_interest: header.open_interest,
            triggers,
        });
        rest = after;
    }
    require!(rest.is_empty(), OrderbookError::MalformedRemainingAccounts);
    Ok(named)
}

/// Admin only, while frozen, once every perp market's trigger book is cleared and the root
/// record step has listed every market (`MigrationStepOrder`): the census reads the next
/// `count` seats of the ledger, 1 to `COUNT_SEATS_PER_CALL` (`MigrationCountRange`), from
/// where it stopped, summing into the sealed census. A seat the next layout would read
/// differently (among them one with a slot tagged with an id at which that step found no
/// market) is `MigrationSeatUnconvertible`, and a seat still holding a take profit or stop
/// loss of the current layout `MigrationTriggersLive`; the record's `counted` is the first
/// seat of the refused call, so a call of one seat from there names the seat. Each seat
/// read starts with its collateral, or zero when it owes, as its principal in the sidecar,
/// which the move completed before the census. The call that reads the
/// last seat ends the census: every perp market's long and short lots must equal its
/// book's open interest and what custody owes the seats must be at least zero
/// (`MigrationSumMismatch`); the record keeps that amount. A call after the end is
/// `MigrationStepOrder`.
pub fn count_seats_v4(ctx: Context<CountSeatsV4>, count: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "count_seats_v4")?;
    require!(
        (1..=COUNT_SEATS_PER_CALL).contains(&count),
        OrderbookError::MigrationCountRange
    );
    let mut record = record_of(&accounts.migration)?;
    record.require_cleared().map_err(engine)?;
    record.require_steps(STEP_ROOT4).map_err(engine)?;
    let mut census = *load::<Census>(&accounts.census, Scope::Global)?;
    require!(
        census.seats == record.seats && census.cursor == record.counted,
        OrderbookError::MigrationStepOrder
    );
    let perps = perp_accounts(ctx.remaining_accounts, record.perps)?;
    let mut funding: FundingIndices = [None; MARKETS];
    let mut open_interest: OpenInterest = [None; MARKETS];
    for perp in &perps {
        let at = usize::from(perp.id);
        *funding
            .get_mut(at)
            .ok_or(OrderbookError::MigrationMarketMismatch)? = Some(perp.funding_index);
        *open_interest
            .get_mut(at)
            .ok_or(OrderbookError::MigrationMarketMismatch)? = Some(perp.open_interest);
    }
    let from = census.cursor;
    let to = {
        let ledger = load_frozen_ledger(&accounts.exchange, &accounts.ledger)?;
        require!(
            u32::try_from(ledger.seats.len()).ok() == Some(record.seats),
            OrderbookError::MigrationMarketMismatch
        );
        let to = from.saturating_add(u32::from(count)).min(record.seats);
        let token = usize::from(accounts.exchange.collateral_token);
        let window = usize::try_from(from)
            .ok()
            .zip(usize::try_from(to).ok())
            .and_then(|(from, to)| ledger.seats.get(from..to))
            .ok_or(OrderbookError::MigrationStepOrder)?;
        require!(!window.is_empty(), OrderbookError::MigrationStepOrder);
        drop(read_sidecar(&accounts.sidecar, ledger.seats.len())?);
        let mut sidecar = accounts.sidecar.try_borrow_mut_data()?;
        let rows = sidecar_rows_mut(&mut sidecar)?;
        for (seat, at) in window.iter().zip(from..) {
            census
                .read(seat, record.markets, &funding, token)
                .map_err(engine)?;
            let principal = u64::try_from(seat.collateral).unwrap_or(0);
            set_principal(rows, at, principal).map_err(engine)?;
        }
        to
    };
    for perp in &perps {
        let Some(account) = perp.triggers else {
            continue;
        };
        let mut data = load_triggers_mut(account, perp.id)?;
        let book = open_book(&mut data)?;
        for seat in from..to {
            require_no_trigger(&book, seat).map_err(engine)?;
        }
    }
    if census.cursor == census.seats {
        record
            .finish_census(&mut census, &open_interest)
            .map_err(engine)?;
    } else {
        record.record_count(&census);
    }
    *load_mut::<Census>(&accounts.census, Scope::Global)? = census;
    *record_mut(&accounts.migration)? = record;
    Ok(())
}

/// The accounts of `migrate_meter_v4`.
#[derive(Accounts)]
pub struct MigrateMeterV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Created here when missing, inside the rollup; checked by the loader after.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The deposit inbox at its address, as the rollup reads it from Solana: checked
    /// as the inbox of the collateral token, or holding no account.
    #[account(seeds = [INBOX_SEED], bump)]
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody, checked against the exchange's record of it.
    pub custody: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The collateral token's custody balance.
fn custody_balance(exchange: &Exchange, custody: &AccountInfo) -> Result<u64> {
    let token = exchange.token(exchange.collateral_token)?;
    Ok(checked_custody(token, &token.custody_authority()?, custody)?.amount)
}

/// The deposit cursor the next layout starts with, from the inbox as the rollup reads it
/// (`Cursor::starting_at`).
fn starting_cursor(exchange: &Exchange, inbox: &AccountInfo) -> Result<Cursor> {
    cursor_at_inbox(inbox, &exchange.token(exchange.collateral_token)?.mint)
}

/// Admin only, while frozen, once the census has ended (`MigrationStepOrder`): writes the
/// custody meter as the next layout starts it (docs/next-layout/02-money-margin-and-
/// liquidation.md, 7.4), booked, baseline and high water mark all what the census found, no
/// flow counted, no sweep pending, under `cap` (`MigrationCapBelowBooked`), which custody
/// must cover (`MigrationCustodyShort`); and the deposit cursor, closed, deciding from
/// record 1, so a record the inbox marked before the cursor existed is still credited or
/// passed, swept, refunded or not, or from the oldest record the ring holds when every
/// record that left it was refunded (`Cursor::starting_at`). No sweep or refund of the
/// inbox stops this step or the switch. Each is created where it is missing and written
/// whole.
pub fn migrate_meter_v4(ctx: Context<MigrateMeterV4>, cap: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "migrate_meter_v4")?;
    let record = record_of(&accounts.migration)?;
    require!(record.is_counted(), OrderbookError::MigrationStepOrder);
    let meter = meter_at_switch(record.booked, cap).map_err(engine)?;
    require!(
        custody_balance(&accounts.exchange, &accounts.custody)? >= record.booked,
        OrderbookError::MigrationCustodyShort
    );
    let cursor = starting_cursor(&accounts.exchange, &accounts.inbox)?;
    ensure::<Meter>(
        &accounts.exchange,
        &accounts.meter,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.meter,
    )?;
    *load_mut::<Meter>(&accounts.meter, Scope::Global)? = meter;
    if accounts.cursor.data_is_empty() {
        create_account::<CursorData>(
            &accounts.exchange,
            &accounts.cursor,
            &accounts.vault,
            Scope::Global,
            ctx.bumps.cursor,
        )?;
        finalize_whole::<CursorData>(&accounts.cursor, Scope::Global, |bytes| {
            cursor
                .write(bytes)
                .map_err(|refusal| inbox_code(refusal).into())
        })?;
    } else {
        let mut data = crate::loader::ready_data_mut(
            &accounts.cursor,
            Scope::Global,
            CursorData::TAG,
            CursorData::SEED,
            CursorData::LEN,
        )?;
        cursor
            .write(&mut data)
            .map_err(|refusal| -> Error { inbox_code(refusal).into() })?;
    }
    record_mut(&accounts.migration)?.steps |= STEP_METER | STEP_CURSOR;
    Ok(())
}

/// The accounts of `activate_layout_v4`.
#[derive(Accounts)]
pub struct ActivateLayoutV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [MIGRATION_SEED], bump)]
    pub migration: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: The current layout's statistics, checked by the loader.
    #[account(seeds = [STATS_SEED], bump)]
    pub stats: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody, checked against the exchange's record of it.
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The deposit inbox at its address, as the rollup reads it from Solana: checked
    /// as the inbox of the collateral token, or holding no account.
    #[account(seeds = [INBOX_SEED], bump)]
    pub inbox: UncheckedAccount<'info>,
}

/// Admin only, while frozen: the switch, and the point of no return. Stamps the next
/// layout only when every check of `Migration::require_switch` passes against the
/// exchange, the root record, the meter and custody as they are now, the next layout's
/// statistics hold the current layout's (`MigrationSumMismatch`), and the deposit cursor
/// is still the one the meter step writes for the inbox as it stands (`MigrationInboxMoved`).
/// The exchange stays paused with every feature gate closed; from here only the
/// next layout's calls run, and a repair is forward only.
pub fn activate_layout_v4(mut ctx: Context<ActivateLayoutV4>) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "activate_layout_v4")?;
    let record = record_of(&accounts.migration)?;
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let meter = *load::<Meter>(&accounts.meter, Scope::Global)?;
    {
        let old = load::<StatsData>(&accounts.stats, Scope::Global)?;
        let new = load::<Stats4Data>(&accounts.stats4, Scope::Global)?;
        require_stats_carried(
            &Counters {
                orders: old.orders,
                fills: old.fills,
                volume: &old.volume,
                open_interest: &old.open_interest,
            },
            &Counters {
                orders: new.orders,
                fills: new.fills,
                volume: &new.volume,
                open_interest: &new.open_interest,
            },
        )
        .map_err(engine)?;
    }
    let mut published_heaps = [0u32; MARKETS];
    for (market, published) in published_heaps.iter_mut().enumerate() {
        *published = heap_capacity_of(published_steps(&root, market));
    }
    let custody = custody_balance(&accounts.exchange, &accounts.custody)?;
    record
        .require_switch(&Switch {
            paused: accounts.exchange.paused,
            seats: accounts.exchange.seat_capacity,
            perps: accounts.exchange.perp_markets,
            created_mask: root.created_mask,
            perp_mask: root.perp_mask,
            market_ext_mask: root.market_ext_mask,
            gates: root.gates,
            pool_on: root.home_pages == HOME_PAGES_ON,
            published_heaps,
            meter: &meter,
            custody,
        })
        .map_err(engine)?;
    let stored = {
        let data = ready_data(
            &accounts.cursor,
            Scope::Global,
            CursorData::TAG,
            CursorData::SEED,
            CursorData::LEN,
        )?;
        Cursor::read(&data).map_err(|refusal| -> Error { inbox_code(refusal).into() })?
    };
    require!(
        stored == starting_cursor(&accounts.exchange, &accounts.inbox)?,
        OrderbookError::MigrationInboxMoved
    );
    accounts.exchange.layout = LAYOUT_V4;
    Ok(())
}
