//! The next layout's pool pages (docs/next-layout/01-seats-pool-and-conditional-orders.md,
//! sections 4, 12.8 and 12.9): the admin creates each of the eight pages and grows it a
//! step at a time, and anyone copies the pages' supply where it can be read. The exchange
//! pays the rent, as for every account of the layout, and no trader ever pays for a slot.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{Pool, HOME_PAGES};

use crate::ephemeral::{self, PermissionAccounts};
use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
#[cfg(feature = "test-oracle")]
use crate::loader::unready_header;
use crate::loader::{finalize_sized, load, load_mut, Scope};
use crate::pool::{
    page_capacity, page_scope, pool_page_len, read_page, ready_page, require_page_number,
    write_page_number, PoolPageData, CREATE_SLOTS, GROW_SLOTS, MAX_PAGE_SLOTS, POOL_SEED,
    POOL_TAIL,
};
#[cfg(feature = "test-oracle")]
use crate::pool::{seats_of, sidecar_len, SidecarData, HOME_PAGES_ON, SIDECAR_SEED};
use crate::state::{Exchange, EXCHANGE_SEED, HEADER_LEN, PERMISSION_SEED};
#[cfg(feature = "test-oracle")]
use crate::state::{RollupAccount, GROWTH_STEP, LEDGER_SEED};
use crate::v4::{create_sized_account, PageSupply, Root4Data, ROOT4_SEED};

/// The accounts of `add_pool_page_v4`.
#[derive(Accounts)]
#[instruction(page: u32)]
pub struct AddPoolPageV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here, inside the rollup.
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

/// Admin only, on the next layout: creates pool page `page`, one of 1 to 8
/// (`PoolPageMismatch` otherwise), with `slots` slots, 1 to 79, which one growth step holds
/// (`InvalidGrowth` otherwise). The page is sealed, so only the program reads it, ready at
/// once, and takes positions of any kind with no reserve. A page that exists is
/// `AccountExists`.
pub fn add_pool_page_v4(ctx: Context<AddPoolPageV4>, page: u32, slots: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "add_pool_page_v4")?;
    require_page_number(page)?;
    require!(
        (1..=CREATE_SLOTS).contains(&slots),
        OrderbookError::InvalidGrowth
    );
    let capacity = u32::from(slots);
    let len = pool_page_len(capacity).ok_or(OrderbookError::MathOverflow)?;
    let scope = page_scope(page);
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
    })
}

/// The accounts of `grow_pool_page_v4`.
#[derive(Accounts)]
#[instruction(page: u32)]
pub struct GrowPoolPageV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, length and readiness.
    #[account(mut, seeds = [POOL_SEED, &page.to_le_bytes()], bump)]
    pub pool_page: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: adds `slots` slots, 1 to 80, one growth step
/// (`InvalidGrowth` otherwise, and past 32,768 slots), to ready pool page `page`, and
/// raises its capacity in the same instruction, so the new slots are free at once. Live
/// slots, the free list and every handle stay as they were.
pub fn grow_pool_page_v4(ctx: Context<GrowPoolPageV4>, page: u32, slots: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "grow_pool_page_v4")?;
    require!(
        (1..=GROW_SLOTS).contains(&slots),
        OrderbookError::InvalidGrowth
    );
    let capacity = held_slots(&accounts.pool_page, page)?;
    grow_page(
        &accounts.exchange,
        &accounts.pool_page,
        &accounts.vault,
        capacity,
        u32::from(slots),
    )
}

/// The slots ready pool page `page` holds.
pub(crate) fn held_slots(account: &AccountInfo, page: u32) -> Result<u32> {
    let (stated, data) = ready_page(account)?;
    require!(stated == page, OrderbookError::PoolPageMismatch);
    page_capacity(&data)
}

/// `grow_pool_page_v4`'s growth: `step` more slots, the new bytes zeroed, the capacity
/// raised in the same instruction.
pub(crate) fn grow_page<'info>(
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

/// The accounts of `publish_pool_supply_v4`. The remaining accounts are the eight pool
/// pages, each once, in any order, read only.
#[derive(Accounts)]
pub struct PublishPoolSupplyV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: its
    /// pool supply.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// Anyone, on the next layout, and while the exchange is paused: writes each pool page's
/// capacity and whether it runs low (`PageSupply::published`) into the root record's
/// `pool_supply`, which anyone reads, so a sealed page can be watched where only the
/// program reads it. The remaining accounts must be the eight pages, each once
/// (`PoolPageMismatch` otherwise). Nothing else is written, and nothing about any seat.
pub fn publish_pool_supply_v4(ctx: Context<PublishPoolSupplyV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "publish_pool_supply_v4")?;
    require!(
        ctx.remaining_accounts.len() == HOME_PAGES,
        OrderbookError::PoolPageMismatch
    );
    let previous = load::<Root4Data>(&accounts.root4, Scope::Global)?.pool_supply;
    let mut supply = [PageSupply::zeroed(); HOME_PAGES];
    let mut named = 0u16;
    for account in ctx.remaining_accounts {
        let (page, header) = read_page(account)?;
        let bit = 1u16 << page;
        require!(named & bit == 0, OrderbookError::PoolPageMismatch);
        named |= bit;
        let at = page
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .ok_or(OrderbookError::PoolPageMismatch)?;
        let before = *previous.get(at).ok_or(OrderbookError::PoolPageMismatch)?;
        *supply.get_mut(at).ok_or(OrderbookError::PoolPageMismatch)? =
            PageSupply::published(before, header.capacity, header.open().map_err(engine)?);
    }
    load_mut::<Root4Data>(&accounts.root4, Scope::Global)?.pool_supply = supply;
    Ok(())
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
pub struct DevSidecarV4<'info> {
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
    /// CHECK: The ledger at its address, read for the seats it holds.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Created and grown here, inside the rollup.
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

/// The test seam for the sidecar, which the migration creates and extends with the ledger
/// (docs/next-layout/01-seats-pool-and-conditional-orders.md, 3.1); the migration does not
/// run here. Admin only, on the next layout. The first call creates the sidecar, sealed
/// and paid by the exchange, at one growth step; each later call grows it by one step. The
/// call that gives it a row for every seat of the ledger marks it ready and turns the pool
/// on (`Root4Data::home_pages`), which it refuses with `PoolPageMismatch` unless the
/// remaining accounts are the eight ready pool pages. A ready sidecar is `AlreadyReady`.
#[cfg(feature = "test-oracle")]
pub fn dev_sidecar_v4(ctx: Context<DevSidecarV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_sidecar_v4")?;
    let seats = seats_of(&accounts.ledger)?;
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
    } else {
        unready_header::<SidecarData>(&accounts.sidecar, Scope::Global)?;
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
    let mut named = 0u16;
    for account in ctx.remaining_accounts {
        let (page, _) = ready_page(account)?;
        let bit = 1u16 << page;
        require!(named & bit == 0, OrderbookError::PoolPageMismatch);
        named |= bit;
    }
    require!(
        named.count_ones() as usize == HOME_PAGES,
        OrderbookError::PoolPageMismatch
    );
    let rows = u32::try_from(seats).map_err(|_| OrderbookError::MathOverflow)?;
    finalize_sized::<SidecarData>(&accounts.sidecar, Scope::Global, full, |data| {
        let prefix = data
            .get_mut(HEADER_LEN..SidecarData::LEN)
            .ok_or(OrderbookError::WrongSize)?;
        let sidecar: &mut SidecarData =
            bytemuck::try_from_bytes_mut(prefix).map_err(|_| OrderbookError::Unaligned)?;
        sidecar.capacity = rows;
        sidecar.rows_ready = rows;
        Ok(())
    })?;
    load_mut::<Root4Data>(&accounts.root4, Scope::Global)?.home_pages = HOME_PAGES_ON;
    Ok(())
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
#[instruction(page: u32)]
pub struct DevPoolReserveV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, length and readiness.
    #[account(mut, seeds = [POOL_SEED, &page.to_le_bytes()], bump)]
    pub pool_page: UncheckedAccount<'info>,
}

/// The test seam for a page's reserve, which the root record's `pool_reserve` sets once
/// the migration writes it (docs/next-layout/01-seats-pool-and-conditional-orders.md, 4
/// and 9.6). Admin only, on the next layout: sets the reserve of ready pool page `page`,
/// the free slots that only a liquidation takeover's claim may take, and nothing else. A
/// reserve above the page's capacity is `InvalidSettings`.
#[cfg(feature = "test-oracle")]
pub fn dev_pool_reserve_v4(ctx: Context<DevPoolReserveV4>, page: u32, reserve: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_pool_reserve_v4")?;
    let (stated, mut data) = ready_page(&accounts.pool_page)?;
    require!(stated == page, OrderbookError::PoolPageMismatch);
    let bytes = data
        .get_mut(HEADER_LEN..)
        .ok_or(OrderbookError::WrongSize)?;
    let mut pool = Pool::from_bytes(bytes).map_err(engine)?;
    require!(
        reserve <= pool.header().capacity,
        OrderbookError::InvalidSettings
    );
    pool.set_reserve(reserve);
    Ok(())
}
