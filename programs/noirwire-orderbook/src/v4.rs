//! The next layout's accounts: the root record and the risk pages, and the one place the
//! program reads and writes a page's rows.
//!
//! A risk page is the engine's `risk_page` bytes behind the program's 16-byte account
//! header; the engine lays out, reads and writes the rows and checks nothing of the
//! account around them, so every page is checked here, for owner, address, tag, length and
//! readiness, before its bytes reach the engine. The root record holds, of the fields
//! the layout names for it, the market masks and the feature gates; every other byte is
//! zero.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use noirwire_orderbook_engine::{
    read_risk_rows, risk_location, risk_row, write_risk_row, EngineError, RiskRow,
    RiskTable as PageRows, RISK_PAGES, RISK_PAGE_SIZE,
};

use crate::ephemeral;
use crate::errors::{engine, OrderbookError};
use crate::loader::{load, ready_data, ready_data_mut, stated_market_id, Scope};
use crate::state::{BookData, Exchange, MarketData, PriceData, RollupAccount, HEADER_LEN};

pub const ROOT4_SEED: &[u8] = b"root4";
pub const RISK_SEED: &[u8] = b"risk";

/// The byte of an account's header that names the schema of the layout it was made under.
const SCHEMA_AT: usize = 11;
const SCHEMA: u8 = 1;

/// The root record of the next layout: which markets exist and which of them are perps.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Root4Data {
    /// Bit `m` is set when market `m` exists.
    pub created_mask: u64,
    /// Bit `m` is set when market `m` is a perp.
    pub perp_mask: u64,
    pub gates: u32,
    pub reserved: [u8; 220],
}

impl RollupAccount for Root4Data {
    const TAG: [u8; 8] = *b"nwroot4_";
    const SEED: &'static [u8] = ROOT4_SEED;
}

const _: () = assert!(Root4Data::LEN == 256);

/// Bit 0 of `Root4Data::gates`, the core switch: while it is clear the next layout admits
/// nothing that opens risk, and every exit still runs.
pub const CORE4: u32 = 1;
/// Every bit of `Root4Data::gates` this build defines.
pub const FEATURES: u32 = CORE4;

impl Root4Data {
    /// Refuses with `FeatureGateClosed` unless the core switch is on.
    pub fn require_core(&self) -> Result<()> {
        require!(self.gates & CORE4 != 0, OrderbookError::FeatureGateClosed);
        Ok(())
    }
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

/// Creates an account of the next layout in the rollup, paid by the exchange, with the
/// schema its header names.
pub fn create_account<'info, T: RollupAccount>(
    exchange: &Account<'info, Exchange>,
    account: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    scope: Scope<'_>,
    bump: u8,
) -> Result<()> {
    ephemeral::create::<T>(exchange, account, vault, scope, bump)?;
    let mut data = account.try_borrow_mut_data()?;
    *data
        .get_mut(SCHEMA_AT)
        .ok_or(OrderbookError::AccountMissing)? = SCHEMA;
    Ok(())
}

/// The table the engine fills, on the heap: its rows are about 3.5 KB, which a 4 KB
/// stack frame cannot also hold a copy of.
#[inline(never)]
fn empty_rows() -> Box<PageRows> {
    Box::new(PageRows::EMPTY)
}

/// The rows of the markets in `needed`, read from the risk pages in `pages`, each checked
/// as an account of this program at its own address, and as a page of the layout by the
/// engine against `created_mask`. A needed market whose page is missing, and a page
/// whose markets are not the created ones, are refused.
#[inline(never)]
pub fn read_rows(pages: &[AccountInfo], created_mask: u64, needed: u64) -> Result<Box<PageRows>> {
    let mut held = Vec::with_capacity(pages.len());
    let mut seen = 0u8;
    for account in pages {
        let page = stated_market_id(account)?;
        require!(
            usize::from(page) < RISK_PAGES,
            OrderbookError::RiskPageMismatch
        );
        require!(seen & (1 << page) == 0, OrderbookError::DuplicateMarket);
        seen |= 1 << page;
        let data = ready_data(
            account,
            Scope::Market(page),
            RiskPageData::TAG,
            RiskPageData::SEED,
            RiskPageData::LEN,
        )?;
        held.push((page, data));
    }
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
