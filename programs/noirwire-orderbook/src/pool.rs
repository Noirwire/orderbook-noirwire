//! The next layout's pool accounts (docs/next-layout/01-seats-pool-and-conditional-orders.md,
//! sections 3, 4 and 8): the sidecar, one 128-byte row per seat after a 96-byte prefix, and
//! the pool pages, each the engine's pool after the account header, which hold the
//! positions a seat keeps beyond its four slots. Seat `s` keeps them on its home page,
//! `1 + s % 8`.
//!
//! The engine reads and writes the rows and the slots and checks nothing of the accounts
//! around them, so every account is checked here, for owner, address, tag, readiness,
//! writability and length, before its bytes reach the engine. Both kinds are sealed: only
//! the program reads them, and a trader sees an overflow position through the view.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use core::cell::{Ref, RefMut};
use noirwire_orderbook_engine::{
    BodyUndo, EngineError, OverflowStore, PoolHeader, HOME_PAGES, OVERFLOW_UNDO_ENTRIES,
    POOL_SLOT_SIZE, SIDECAR_ROW_LEN,
};

use crate::errors::{engine, OrderbookError};
use crate::loader::{ready_sized_data, ready_sized_data_mut, Scope};
use crate::state::{ledger_seats, RollupAccount, GROWTH_STEP, HEADER_LEN};
use crate::v4::RiskPageData;

pub const SIDECAR_SEED: &[u8] = b"sidecar";
pub const POOL_SEED: &[u8] = b"pool";

/// The sidecar's prefix after the account header. The rows follow, from offset 96.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SidecarData {
    /// Seats the account holds a row for: every seat of the ledger.
    pub capacity: u32,
    /// Rows set up: all of them once the account is ready.
    pub rows_ready: u32,
    pub reserved: [u8; 72],
}

impl RollupAccount for SidecarData {
    const TAG: [u8; 8] = *b"nwside__";
    const SEED: &'static [u8] = SIDECAR_SEED;
}

const _: () = assert!(SidecarData::LEN == 96);

/// A pool page's engine header after the account header. The slots follow.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct PoolPageData {
    pub pool: PoolHeader,
}

impl RollupAccount for PoolPageData {
    const TAG: [u8; 8] = *b"nwpool__";
    const SEED: &'static [u8] = POOL_SEED;
}

const _: () = assert!(PoolPageData::LEN == 64);

/// `Root4Data::home_pages` once the pool is on: every page from 1 to 8 is ready.
pub const HOME_PAGES_ON: u8 = HOME_PAGES as u8;
/// Bytes after a page's last slot that no slot uses: a page created at one growth step
/// holds its two headers, `CREATE_SLOTS` slots and these, and each growth adds whole slots.
pub const POOL_TAIL: usize = 64;
/// The most slots `add_pool_page_v4` creates a page with: one growth step.
pub const CREATE_SLOTS: u16 = 79;
/// The most slots one `grow_pool_page_v4` adds: one growth step.
pub const GROW_SLOTS: u16 = 80;
/// The most slots a page grows to.
pub const MAX_PAGE_SLOTS: u32 = 32_768;
/// Header bytes 12 to 15 of a pool page: its page number, little endian.
const PAGE_NUMBER_AT: usize = 12;

const _: () = assert!(
    PoolPageData::LEN + CREATE_SLOTS as usize * POOL_SLOT_SIZE + POOL_TAIL == GROWTH_STEP as usize
);
const _: () = assert!(GROW_SLOTS as usize * POOL_SLOT_SIZE == GROWTH_STEP as usize);

/// The sidecar's length for a ledger of `seats` seats.
pub fn sidecar_len(seats: usize) -> Option<usize> {
    seats
        .checked_mul(SIDECAR_ROW_LEN)?
        .checked_add(SidecarData::LEN)
}

/// A pool page's length with `slots` slots.
pub fn pool_page_len(slots: u32) -> Option<usize> {
    usize::try_from(slots)
        .ok()?
        .checked_mul(POOL_SLOT_SIZE)?
        .checked_add(PoolPageData::LEN + POOL_TAIL)
}

/// The scope page `page` is derived in: `["pool", page as four little-endian bytes]`.
pub fn page_scope(page: u32) -> Scope<'static> {
    Scope::Page(page.to_le_bytes())
}

/// Writes a new page's number into its header, where the loader reads it to derive the
/// page's address.
pub fn write_page_number(account: &AccountInfo, page: u32) -> Result<()> {
    let mut data = account.try_borrow_mut_data()?;
    data.get_mut(PAGE_NUMBER_AT..PAGE_NUMBER_AT + 4)
        .ok_or(OrderbookError::AccountMissing)?
        .copy_from_slice(&page.to_le_bytes());
    Ok(())
}

/// The page number a pool page states, before the loader checks it against the address.
fn stated_page(account: &AccountInfo) -> Result<u32> {
    let data = account.try_borrow_data()?;
    let bytes: [u8; 4] = data
        .get(PAGE_NUMBER_AT..PAGE_NUMBER_AT + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(OrderbookError::AccountMissing)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Refuses with `PoolPageMismatch` a page number that is not one of 1 to 8.
pub fn require_page_number(page: u32) -> Result<()> {
    require!(
        (1..=HOME_PAGES as u32).contains(&page),
        OrderbookError::PoolPageMismatch
    );
    Ok(())
}

/// The capacity a page's engine header states.
pub(crate) fn page_capacity(data: &[u8]) -> Result<u32> {
    let bytes: [u8; 4] = data
        .get(HEADER_LEN..HEADER_LEN + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(OrderbookError::WrongSize)?;
    Ok(u32::from_le_bytes(bytes))
}

/// A ready pool page, for writing, with its page number. Security: the number is one of
/// 1 to 8 and is the one the page's address is derived from, so no page stands in for
/// another, and the account holds every slot its header counts, with less than one slot
/// of tail.
pub(crate) fn ready_page<'a, 'info>(
    account: &'a AccountInfo<'info>,
) -> Result<(u32, RefMut<'a, &'info mut [u8]>)> {
    let page = stated_page(account)?;
    require_page_number(page)?;
    let data = ready_sized_data_mut(
        account,
        page_scope(page),
        PoolPageData::TAG,
        PoolPageData::SEED,
    )?;
    require_every_slot(&data)?;
    Ok((page, data))
}

/// `ready_page`, for reading: the page's number and its engine header.
pub(crate) fn read_page(account: &AccountInfo) -> Result<(u32, PoolHeader)> {
    let page = stated_page(account)?;
    require_page_number(page)?;
    let data = ready_sized_data(
        account,
        page_scope(page),
        PoolPageData::TAG,
        PoolPageData::SEED,
    )?;
    require_every_slot(&data)?;
    let header: &PoolPageData = data
        .get(HEADER_LEN..PoolPageData::LEN)
        .and_then(|bytes| bytemuck::try_from_bytes(bytes).ok())
        .ok_or(OrderbookError::Unaligned)?;
    Ok((page, header.pool))
}

/// Refuses page bytes that do not hold every slot their header counts, or that hold a
/// slot's worth of tail or more beyond them.
fn require_every_slot(data: &[u8]) -> Result<()> {
    let least = pool_page_len(page_capacity(data)?)
        .and_then(|len| len.checked_sub(POOL_TAIL))
        .ok_or(OrderbookError::WrongSize)?;
    require!(
        data.len() >= least && data.len() - least < POOL_SLOT_SIZE,
        OrderbookError::WrongSize
    );
    Ok(())
}

/// The ready sidecar, for writing: it holds one row for every seat of a ledger of `seats`,
/// and its prefix states that many seats and that many rows set up.
pub(crate) fn ready_sidecar<'a, 'info>(
    account: &'a AccountInfo<'info>,
    seats: usize,
) -> Result<RefMut<'a, &'info mut [u8]>> {
    let data = ready_sized_data_mut(account, Scope::Global, SidecarData::TAG, SidecarData::SEED)?;
    require_sidecar_rows(&data, seats)?;
    Ok(data)
}

/// `ready_sidecar`, for reading: the sidecar may be named read only.
pub(crate) fn read_sidecar<'a>(
    account: &'a AccountInfo<'_>,
    seats: usize,
) -> Result<Ref<'a, &'a mut [u8]>> {
    let data = ready_sized_data(account, Scope::Global, SidecarData::TAG, SidecarData::SEED)?;
    require_sidecar_rows(&data, seats)?;
    Ok(data)
}

/// The seats' rows of sidecar bytes: everything after the prefix.
pub(crate) fn sidecar_rows(data: &[u8]) -> Result<&[u8]> {
    data.get(SidecarData::LEN..)
        .ok_or_else(|| OrderbookError::WrongSize.into())
}

/// `sidecar_rows`, to write.
pub(crate) fn sidecar_rows_mut(data: &mut [u8]) -> Result<&mut [u8]> {
    data.get_mut(SidecarData::LEN..)
        .ok_or_else(|| OrderbookError::WrongSize.into())
}

/// Refuses sidecar bytes that do not hold one row for every seat of a ledger of `seats`,
/// or whose prefix does not state that many seats and that many rows set up.
fn require_sidecar_rows(data: &[u8], seats: usize) -> Result<()> {
    require!(
        Some(data.len()) == sidecar_len(seats),
        OrderbookError::WrongSize
    );
    let prefix: &SidecarData = data
        .get(HEADER_LEN..SidecarData::LEN)
        .and_then(|bytes| bytemuck::try_from_bytes(bytes).ok())
        .ok_or(OrderbookError::Unaligned)?;
    let stated = u32::try_from(seats).map_err(|_| OrderbookError::WrongSize)?;
    require!(
        prefix.capacity == stated && prefix.rows_ready == stated,
        OrderbookError::WrongSize
    );
    Ok(())
}

/// The seats a ledger account holds, from its length.
pub(crate) fn seats_of(ledger: &AccountInfo) -> Result<usize> {
    ledger_seats(ledger.data_len()).ok_or(OrderbookError::WrongSize.into())
}

/// A call's remaining accounts split into its risk pages and its pool accounts. While the
/// pool is off (`home_pages` zero) every account is a risk page, as before the pool
/// existed; once it is on, the risk pages are the leading accounts that carry a risk
/// page's tag and the pool accounts follow them. Each part is then checked in full by its
/// own loader (`v4::named_pages` holds the risk pages to exactly the pages the call needs),
/// so a page left out is refused as missing and never read as a pool account.
pub fn split_remaining<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    home_pages: u8,
) -> (&'a [AccountInfo<'info>], &'a [AccountInfo<'info>]) {
    if home_pages == 0 {
        return (remaining, &[]);
    }
    let count = remaining
        .iter()
        .take_while(|account| carries_tag::<RiskPageData>(account))
        .count();
    remaining.split_at(count)
}

/// Whether `account`'s data opens with the tag of `T`; nothing else about it is checked.
pub(crate) fn carries_tag<T: RollupAccount>(account: &AccountInfo) -> bool {
    account
        .try_borrow_data()
        .is_ok_and(|data| data.get(..T::TAG.len()) == Some(&T::TAG[..]))
}

/// The pool accounts a call names: the sidecar, then pool pages, each once, in any order,
/// with the engine's scratch for the bodies the call overwrites.
pub struct PoolAccounts<'a, 'info> {
    sidecar: RefMut<'a, &'info mut [u8]>,
    pages: Vec<(u32, RefMut<'a, &'info mut [u8]>)>,
    undo: Vec<BodyUndo>,
}

impl<'a, 'info> PoolAccounts<'a, 'info> {
    /// `accounts` as the sidecar of a ledger of `seats` seats and pool pages. A page named
    /// twice is `PoolPageMismatch`; a missing sidecar is `ChainIncomplete`.
    pub fn load(accounts: &'a [AccountInfo<'info>], seats: usize) -> Result<Self> {
        let (sidecar, pages) = accounts
            .split_first()
            .ok_or(engine(EngineError::ChainIncomplete))?;
        Self::load_apart(sidecar, pages, seats)
    }

    /// `load`, with the sidecar named apart from the pages.
    pub fn load_apart(
        sidecar: &'a AccountInfo<'info>,
        pages: &'a [AccountInfo<'info>],
        seats: usize,
    ) -> Result<Self> {
        let sidecar = ready_sidecar(sidecar, seats)?;
        let mut named: Vec<(u32, RefMut<'a, &'info mut [u8]>)> = Vec::with_capacity(pages.len());
        for account in pages {
            let (page, data) = ready_page(account)?;
            require!(
                named.iter().all(|(seen, _)| *seen != page),
                OrderbookError::PoolPageMismatch
            );
            named.push((page, data));
        }
        Ok(PoolAccounts {
            sidecar,
            pages: named,
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
        })
    }

    /// Refuses with `PoolPageMismatch` unless the call names all eight pages.
    pub fn require_every_page(&self) -> Result<()> {
        require!(
            self.pages.len() == HOME_PAGES,
            OrderbookError::PoolPageMismatch
        );
        Ok(())
    }

    /// Refuses with `ChainIncomplete` unless the call names pool page `page`.
    pub fn require_page(&self, page: u32) -> Result<()> {
        if self.pages.iter().any(|(named, _)| *named == page) {
            Ok(())
        } else {
            Err(engine(EngineError::ChainIncomplete))
        }
    }

    /// The rows and the named pages as the engine takes them. A page left out is one the
    /// engine refuses to read or claim on (`ChainIncomplete`).
    pub fn store(&mut self) -> Result<OverflowStore<'_>> {
        let PoolAccounts {
            sidecar,
            pages,
            undo,
        } = self;
        let rows = sidecar_rows_mut(sidecar)?;
        let mut slots: [Option<&mut [u8]>; HOME_PAGES] = core::array::from_fn(|_| None);
        for (page, data) in pages.iter_mut() {
            let at = usize::try_from(*page)
                .ok()
                .and_then(|page| page.checked_sub(1))
                .ok_or(OrderbookError::PoolPageMismatch)?;
            *slots.get_mut(at).ok_or(OrderbookError::PoolPageMismatch)? = Some(
                data.get_mut(HEADER_LEN..)
                    .ok_or(OrderbookError::WrongSize)?,
            );
        }
        OverflowStore::new(rows, slots, undo).map_err(engine)
    }
}

/// The pool accounts of a call that reads seats other than the caller's, after its risk
/// pages: none while the pool is off, and once it is on the sidecar and all eight pages,
/// so whether the call succeeds never depends on where any seat keeps its positions.
pub fn every_seat_pool<'a, 'info>(
    home_pages: u8,
    accounts: &'a [AccountInfo<'info>],
    seats: usize,
) -> Result<Option<PoolAccounts<'a, 'info>>> {
    if home_pages == 0 {
        return Ok(None);
    }
    named_pool(accounts, seats, true)?
        .ok_or(engine(EngineError::ChainIncomplete))
        .map(Some)
}

/// The pool accounts a call names, if any: the sidecar of a ledger of `seats` seats and
/// pool pages, all eight when `every_page`. Without them a seat that holds an overflow
/// position is refused, or passed over by a call that says nothing about it, so leaving
/// them out never hides a position. The sidecar is ready only once the pool is on, so
/// none can be named before.
pub fn named_pool<'a, 'info>(
    accounts: &'a [AccountInfo<'info>],
    seats: usize,
    every_page: bool,
) -> Result<Option<PoolAccounts<'a, 'info>>> {
    if accounts.is_empty() {
        return Ok(None);
    }
    let pool = PoolAccounts::load(accounts, seats)?;
    if every_page {
        pool.require_every_page()?;
    }
    Ok(Some(pool))
}
