//! The next layout's accounts: the root record, the risk pages and the statistics, and
//! the one place the program reads and writes a page's rows.
//!
//! A risk page is the engine's `risk_page` bytes behind the program's 16-byte account
//! header; the engine lays out, reads and writes the rows and checks nothing of the
//! account around them, so every page is checked here, for owner, address, tag, length and
//! readiness, before its bytes reach the engine. The root record holds, of the fields
//! the layout names for it, the market masks and the feature gates; every other byte is
//! zero.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use core::cell::Ref;
use noirwire_orderbook_engine::{
    read_risk_rows, risk_location, risk_pages_of, risk_row, write_risk_row, EngineError, RiskRow,
    RiskTable as PageRows, HOME_PAGES, MARKET_IDS, RISK_PAGES, RISK_PAGE_SIZE,
};

use crate::ephemeral;
use crate::errors::{engine, OrderbookError};
use crate::loader::{load, ready_data, ready_data_mut, stated_market_id, Scope};
use crate::state::{
    counted_fill, BookData, Exchange, MarketData, PriceData, RollupAccount, Statistics, ViewData,
    HEADER_LEN,
};

pub const ROOT4_SEED: &[u8] = b"root4";
pub const RISK_SEED: &[u8] = b"risk";
pub const STATS4_SEED: &[u8] = b"stats4";

/// The byte of an account's header that names the schema of the layout it was made under.
const SCHEMA_AT: usize = 11;
const SCHEMA: u8 = 1;

/// The four header bytes after the schema byte, which no view uses otherwise: a view the
/// next layout opens on its owner's signed message keeps there that message's expiry, in
/// seconds, little endian.
const SIGNED_OPEN_EXPIRY_AT: usize = 12;

/// The root record of the next layout: which markets exist and which of them are perps.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Root4Data {
    /// Bit `m` is set when market `m` exists.
    pub created_mask: u64,
    /// Bit `m` is set when market `m` is a perp.
    pub perp_mask: u64,
    pub gates: u32,
    /// Byte 36: the pool pages the seats' overflow positions live on, zero until the
    /// sidecar is complete and every page is ready (`pool::HOME_PAGES_ON`). While it is
    /// zero no seat holds an overflow position and no call names a pool account; once it
    /// is not, every call that reads seats other than the caller's names the sidecar and
    /// every page.
    pub home_pages: u8,
    pub reserved: [u8; 91],
    /// Byte 128: each pool page's supply as of the last `publish_pool_supply_v4`, page `p`
    /// at index `p - 1`, all zero until the first. The one field anyone but the admin
    /// writes.
    pub pool_supply: [PageSupply; HOME_PAGES],
    pub reserved_tail: [u8; 64],
}

/// One pool page's supply, public in the root record: its capacity and the free slots
/// above its reserve, which every claim but a liquidation takeover's may take. It says
/// nothing about any seat.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct PageSupply {
    pub capacity: u32,
    pub open: u32,
}

impl RollupAccount for Root4Data {
    const TAG: [u8; 8] = *b"nwroot4_";
    const SEED: &'static [u8] = ROOT4_SEED;
}

const _: () = assert!(Root4Data::LEN == 256);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, home_pages) == 36);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, pool_supply) == 128);

/// Bit 0 of `Root4Data::gates`, the core switch: while it is clear the next layout admits
/// nothing that opens risk, and every exit still runs.
pub const CORE4: u32 = 1;
/// Bit 1, `new_claims`: a call may claim a pool slot for a record. It needs `CORE4`.
pub const NEW_CLAIMS: u32 = 1 << 1;
/// Bit 2, `attached_exits`: a take profit or stop loss may be set. It needs `NEW_CLAIMS`.
pub const ATTACHED_EXITS: u32 = 1 << 2;
/// Every bit of `Root4Data::gates` this build defines.
pub const FEATURES: u32 = CORE4 | NEW_CLAIMS | ATTACHED_EXITS;

/// `bit` with every bit it depends on, directly or through another.
pub const fn with_prerequisites(bit: u32) -> u32 {
    match bit {
        NEW_CLAIMS => NEW_CLAIMS | CORE4,
        ATTACHED_EXITS => ATTACHED_EXITS | NEW_CLAIMS | CORE4,
        other => other,
    }
}

impl Root4Data {
    /// Refuses with `FeatureGateClosed` unless the core switch is on.
    pub fn require_core(&self) -> Result<()> {
        self.require_open(CORE4)
    }

    /// Refuses with `FeatureGateClosed` unless `bit` is set and every bit it depends on is
    /// set now, so clearing a prerequisite closes its dependents without touching them.
    pub fn require_open(&self, bit: u32) -> Result<()> {
        let needed = with_prerequisites(bit);
        require!(
            self.gates & needed == needed,
            OrderbookError::FeatureGateClosed
        );
        Ok(())
    }
}

/// Whether the admin may change the gates from `stored` to `gates`: only defined bits, at
/// most one newly set bit, and that bit with every prerequisite set in `gates`. Clearing
/// is always allowed.
pub fn gates_allowed(stored: u32, gates: u32) -> bool {
    let added = gates & !stored;
    gates & !FEATURES == 0 && added.count_ones() <= 1 && with_prerequisites(added) & !gates == 0
}

/// One risk page: the engine's page bytes after the account header. Page `p` is derived
/// from `p` as its market id.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct RiskPageData {
    pub bytes: [u8; RISK_PAGE_SIZE - HEADER_LEN],
}

impl RollupAccount for RiskPageData {
    const TAG: [u8; 8] = *b"nwrisk__";
    const SEED: &'static [u8] = RISK_SEED;
}

const _: () = assert!(RiskPageData::LEN == RISK_PAGE_SIZE);

/// The next layout's public statistics: the current layout's counters with a column for
/// every market id of the next layout. Trading and liquidation on the next layout move
/// these and not the current layout's.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Stats4Data {
    pub orders: u64,
    pub fills: u64,
    /// Quote atoms traded, per market.
    pub volume: [u64; MARKET_IDS],
    /// Lots held long, per market. Zero on a spot market.
    pub open_interest: [u64; MARKET_IDS],
}

impl RollupAccount for Stats4Data {
    const TAG: [u8; 8] = *b"nwstats4";
    const SEED: &'static [u8] = STATS4_SEED;
}

const _: () = assert!(Stats4Data::LEN == 928);

impl Statistics for Stats4Data {
    fn count_order(&mut self) {
        self.orders = self.orders.saturating_add(1);
    }

    fn count_fill(&mut self, market: usize, price: u64, size: u64) -> Result<()> {
        counted_fill(&mut self.fills, &mut self.volume, market, price, size)
    }

    fn open_interest_of(&mut self, market: u8) -> Option<&mut u64> {
        self.open_interest.get_mut(usize::from(market))
    }
}

/// Creates an account of the next layout in the rollup, paid by the exchange, with the
/// schema its header names.
pub fn create_account<'info, T: RollupAccount>(
    exchange: &Account<'info, Exchange>,
    account: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    scope: Scope<'_>,
    bump: u8,
) -> Result<()> {
    create_sized_account::<T>(exchange, account, vault, scope, bump, T::LEN)
}

/// `create_account` for a kind whose full length `len` is not one constant: it is created
/// at one growth step at most and grown to `len` before it is finalised.
pub fn create_sized_account<'info, T: RollupAccount>(
    exchange: &Account<'info, Exchange>,
    account: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    scope: Scope<'_>,
    bump: u8,
    len: usize,
) -> Result<()> {
    ephemeral::create_with_len::<T>(exchange, account, vault, scope, bump, len)?;
    let mut data = account.try_borrow_mut_data()?;
    *data
        .get_mut(SCHEMA_AT)
        .ok_or(OrderbookError::AccountMissing)? = SCHEMA;
    Ok(())
}

/// Records on a view just opened on its owner's signed message when that message expires.
pub fn record_signed_open(view: &AccountInfo, owner: &Pubkey, expires_at: i64) -> Result<()> {
    load::<ViewData>(view, Scope::Owner(owner))?;
    let expiry = u32::try_from(expires_at).map_err(|_| OrderbookError::MathOverflow)?;
    let mut data = view.try_borrow_mut_data()?;
    data.get_mut(SIGNED_OPEN_EXPIRY_AT..SIGNED_OPEN_EXPIRY_AT + 4)
        .ok_or(OrderbookError::AccountMissing)?
        .copy_from_slice(&expiry.to_le_bytes());
    Ok(())
}

/// Refuses with `SignedOpenStillValid` while the signed message that opened `view` could
/// be sent again. Security: the message carries no counter, so a view closed before it
/// expires would be reopened by the same message with the order keys it named, which
/// the owner may have replaced since.
pub fn require_signed_open_spent(view: &AccountInfo, owner: &Pubkey) -> Result<()> {
    load::<ViewData>(view, Scope::Owner(owner))?;
    let expiry = {
        let data = view.try_borrow_data()?;
        let bytes = data
            .get(SIGNED_OPEN_EXPIRY_AT..SIGNED_OPEN_EXPIRY_AT + 4)
            .ok_or(OrderbookError::AccountMissing)?;
        let mut expiry = [0u8; 4];
        expiry.copy_from_slice(bytes);
        i64::from(u32::from_le_bytes(expiry))
    };
    if expiry != 0 {
        require!(
            Clock::get()?.unix_timestamp > expiry,
            OrderbookError::SignedOpenStillValid
        );
    }
    Ok(())
}

/// The table the engine fills, on the heap: its rows are about 3.5 KB, which a 4 KB
/// stack frame cannot also hold a copy of.
#[inline(never)]
fn empty_rows() -> Box<PageRows> {
    Box::new(PageRows::EMPTY)
}

/// A risk page checked by `named_pages`: its page number and its bytes.
pub type NamedPage<'a> = (u8, Ref<'a, &'a mut [u8]>);

/// The risk pages `pages`, each checked as an account of this program at its own address,
/// which must be exactly the pages that hold the markets of `markets`, by rising page
/// number. A page named twice is `DuplicateMarket`; a page left out, a page none of
/// `markets` is on and pages out of order are `RiskPageMismatch`. So no page can stand in
/// for another, and the pages a call names follow from the markets alone.
#[inline(never)]
pub fn named_pages<'a>(pages: &'a [AccountInfo], markets: u64) -> Result<Vec<NamedPage<'a>>> {
    let mut held = Vec::with_capacity(pages.len());
    let mut seen = 0u8;
    for account in pages {
        let page = stated_market_id(account)?;
        let bit = (usize::from(page) < RISK_PAGES)
            .then(|| 1u8.checked_shl(u32::from(page)))
            .flatten()
            .ok_or(OrderbookError::RiskPageMismatch)?;
        require!(seen & bit == 0, OrderbookError::DuplicateMarket);
        require!(seen < bit, OrderbookError::RiskPageMismatch);
        seen |= bit;
        let data = ready_data(
            account,
            Scope::Market(page),
            RiskPageData::TAG,
            RiskPageData::SEED,
            RiskPageData::LEN,
        )?;
        held.push((page, data));
    }
    require!(
        seen == risk_pages_of(markets),
        OrderbookError::RiskPageMismatch
    );
    Ok(held)
}

/// The rows of the markets in `needed`, read from the risk pages in `pages`, which must be
/// exactly the pages of the markets in `named` (`named_pages`), and checked as pages of
/// the layout by the engine against `created_mask`. A call names the markets it reads and
/// the ones whose row it writes, so a page it reads no row from is one it writes.
#[inline(never)]
pub fn read_rows(
    pages: &[AccountInfo],
    created_mask: u64,
    needed: u64,
    named: u64,
) -> Result<Box<PageRows>> {
    let held = named_pages(pages, named | needed)?;
    let mut slots: [Option<&[u8]>; RISK_PAGES] = [None; RISK_PAGES];
    for (page, data) in &held {
        let bytes: &[u8] = data;
        slots[usize::from(*page)] = Some(bytes);
    }
    let mut rows = empty_rows();
    read_risk_rows(&slots, created_mask, needed, &mut rows).map_err(engine)?;
    Ok(rows)
}

/// The account among `pages` that holds `market_id`'s row.
pub fn page_of<'a, 'info>(
    pages: &'a [AccountInfo<'info>],
    market_id: u8,
) -> Result<&'a AccountInfo<'info>> {
    let (page, _) = risk_location(market_id).ok_or(engine(EngineError::RiskRowMissing))?;
    pages
        .iter()
        .find(|account| stated_market_id(account).is_ok_and(|stated| stated == page))
        .ok_or(engine(EngineError::RiskPageMismatch))
}

fn writable_page<'a, 'info>(
    account: &'a AccountInfo<'info>,
    market_id: u8,
) -> Result<core::cell::RefMut<'a, &'info mut [u8]>> {
    let (page, _) = risk_location(market_id).ok_or(engine(EngineError::RiskRowMissing))?;
    ready_data_mut(
        account,
        Scope::Market(page),
        RiskPageData::TAG,
        RiskPageData::SEED,
        RiskPageData::LEN,
    )
}

/// Writes `row` as `market_id`'s row in `page`, marking it present.
pub fn put_row(page: &AccountInfo, market_id: u8, row: &RiskRow, now: i64) -> Result<()> {
    let mut data = writable_page(page, market_id)?;
    write_risk_row(&mut data, market_id, row, now).map_err(engine)
}

/// Sets `market_id`'s stored row from the market's own accounts, which no caller may hold
/// borrowed, and leaves the page alone when that is the row it already holds. Every
/// instruction that changes a field a row mirrors ends with this.
pub fn mirror_market(
    page: &AccountInfo,
    market: &AccountInfo,
    book: &AccountInfo,
    price_feed: &AccountInfo,
    market_id: u8,
    now: i64,
) -> Result<()> {
    let scope = Scope::Market(market_id);
    let market = load::<MarketData>(market, scope)?;
    let book = load::<BookData>(book, scope)?;
    let feed = load::<PriceData>(price_feed, scope)?;
    refresh_row(page, market_id, now, |row| {
        row.mirrored(&market.params, &feed.price, &book.book.header)
            .map_err(engine)
    })
}

/// Replaces `market_id`'s stored row with `mirror` of it, and leaves the page alone when
/// that is the row it already holds.
pub fn refresh_row(
    page: &AccountInfo,
    market_id: u8,
    now: i64,
    mirror: impl FnOnce(RiskRow) -> Result<RiskRow>,
) -> Result<()> {
    let mut data = writable_page(page, market_id)?;
    let stored = risk_row(&data, market_id).map_err(engine)?;
    let refreshed = mirror(stored)?;
    if refreshed != stored {
        write_risk_row(&mut data, market_id, &refreshed, now).map_err(engine)?;
    }
    Ok(())
}
