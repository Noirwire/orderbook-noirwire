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
pub use noirwire_orderbook_engine::PageStamp;
use noirwire_orderbook_engine::{
    each_risk_row, each_row_wait as each_risk_row_wait, has_market, read_risk_rows, risk_location,
    risk_pages_of, risk_row, saw_last_pause_change, write_risk_row, EngineError, HouseSeat,
    RiskRow, RiskTable as PageRows, RowWait, SizingSettings, GROUPS, HOME_PAGES,
    HOUSE_OWNER_PREFIX, MARKET_IDS, RISK_PAGES, RISK_PAGE_SIZE,
};

use crate::ephemeral;
use crate::errors::{engine, OrderbookError};
use crate::instructions::v4_funding::MarketExtData;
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
    pub reserved: [u8; 3],
    /// Byte 40: the seat that holds the shared budget, its index plus one, zero for none
    /// (`HouseSeat`). Written by `enable_shared_budget_v4` and `close_budget_v4` only.
    pub house_seat: u32,
    /// Byte 44: the first bytes of the owner the house seat's budget was given to.
    pub house_owner: [u8; HOUSE_OWNER_PREFIX],
    /// Byte 64: bit `m` is set when market `m` has an extension (`attach_market_ext_v4`),
    /// which every call that moves its funding or its mark then names.
    pub market_ext_mask: u64,
    /// Byte 72: the sizing settings (`docs/next-layout/08-loss-bounds.md`, 2.1): the
    /// keeper's planned latency in price steps, then at byte 74 each group's planned gap
    /// and at byte 80 its share of the insurance fund, in basis points. Written by
    /// `set_sizing_v4` only.
    pub keeper_steps: u8,
    pub reserved_sizing: u8,
    pub gap_bps: [u16; GROUPS],
    pub share_bps: [u16; GROUPS],
    pub reserved_mid: [u8; 2],
    /// Byte 88: seconds profit above principal waits after the last perp market settles,
    /// and at byte 92 seconds a mark must be stale before the admin may wind its market
    /// down (`docs/next-layout/08-loss-bounds.md`, 4.2 and 7). Written by
    /// `set_loss_settings_v4` only.
    pub profit_wait: u32,
    pub dead_after: u32,
    /// Byte 96: the key that may set a market's session besides the admin
    /// (`set_session_v4`); all zero for none. Set by `set_session_authority_v4`.
    pub session_authority: [u8; 32],
    /// Byte 128: each pool page's supply as of the last `publish_pool_supply_v4`
    /// (`PageSupply::published`), page `p` at index `p - 1`, all zero until the first. The
    /// one field anyone but the admin writes.
    pub pool_supply: [PageSupply; HOME_PAGES],
    /// Byte 192: market `m`'s trigger heap at index `m`, in growth steps, the low eight bits:
    /// zero while it has none, one for the step it is created with and one more a growth
    /// (`v4_triggers::heap_capacity_of`). Written by `add_heap_v4`, `grow_heap_v4` and
    /// `migrate_heap_v4` only, from the heap each has just written.
    pub heap_steps: [u8; MARKET_IDS],
    /// Byte 248: bit `m` is the ninth bit of market `m`'s growth steps, set for a heap of
    /// more than 255 steps (`v4_triggers::published_steps`). Written with `heap_steps`.
    pub heap_steps_high: u64,
}

/// A pool page runs low while fewer than this percent of its slots are free above its
/// reserve, the slots every claim but a liquidation takeover's may take: 70 percent used,
/// where the operator grows it.
pub const POOL_LOW_PERCENT: u64 = 30;

/// One pool page's supply, public in the root record: its capacity, then at byte 4 `low`,
/// 1 when it runs low (`POOL_LOW_PERCENT`), and three reserved bytes. No count of free
/// slots is public: one would move with every exit a seat sets or a reap releases.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct PageSupply {
    pub capacity: u32,
    pub low: u8,
    pub reserved: [u8; 3],
}

impl PageSupply {
    /// What a publish writes for a page of `capacity` slots with `open` free above its
    /// reserve, after `previous`: `low` once `open` is under `POOL_LOW_PERCENT` of
    /// `capacity`, and still once it was at a publish of the same capacity, so a page that
    /// ran low reads low until the admin grows it. A claim or a release of one slot moves
    /// no byte, but for the one claim that first takes the page under the line.
    pub fn published(previous: PageSupply, capacity: u32, open: u32) -> PageSupply {
        let under = u64::from(open) * 100 < POOL_LOW_PERCENT * u64::from(capacity);
        let stayed = previous.low == 1 && previous.capacity == capacity;
        PageSupply {
            capacity,
            low: u8::from(under || stayed),
            reserved: [0; 3],
        }
    }
}

impl RollupAccount for Root4Data {
    const TAG: [u8; 8] = *b"nwroot4_";
    const SEED: &'static [u8] = ROOT4_SEED;
}

const _: () = assert!(Root4Data::LEN == 256);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, home_pages) == 36);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, market_ext_mask) == 64);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, keeper_steps) == 72);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, gap_bps) == 74);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, share_bps) == 80);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, reserved_mid) == 86);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, profit_wait) == 88);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, dead_after) == 92);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, session_authority) == 96);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, pool_supply) == 128);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, heap_steps) == 192);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(Root4Data, heap_steps_high) == 248);

/// Bit 0 of `Root4Data::gates`, the core switch: while it is clear the next layout admits
/// nothing that opens risk, and every exit still runs.
pub const CORE4: u32 = 1;
/// Bit 1, `new_claims`: a call may claim a pool slot for a record. It needs `CORE4`.
pub const NEW_CLAIMS: u32 = 1 << 1;
/// Bit 2, `attached_exits`: a take profit or stop loss may be set. It needs `NEW_CLAIMS`.
pub const ATTACHED_EXITS: u32 = 1 << 2;
/// Bit 4, `isolated_margin`: a market may be put in isolated margin and money moved into
/// a bucket other than to repay its debt. It needs `CORE4`: a bucket lives in an inline
/// slot and claims nothing from the pool. While it is clear every market is cross, and a
/// bucket that exists can still be emptied, repaid and returned to cross.
pub const ISOLATED_MARGIN: u32 = 1 << 4;
/// Bit 8, `inbox_credit`: `inbox_credit_v4` may credit seats from the deposit inbox. It
/// needs `CORE4`. Winding the route down never reads it.
pub const INBOX_CREDIT: u32 = 1 << 8;
/// Bit 6, `vault`: the vault may be created and may take deposit requests. It needs
/// `NEW_CLAIMS`. Clearing it never stops a cancel, a withdrawal request, a close or a claim.
pub const VAULT: u32 = 1 << 6;
/// Bit 7, `shared_budget`: a seat with a shared budget may place shared-budget orders. It
/// needs `NEW_CLAIMS`. Clearing it never stops a cancel or a fill of one already resting.
pub const SHARED_BUDGET: u32 = 1 << 7;
/// Bit 3, `new_funding`: a perp market with an extension is charged by the funding clock
/// (`v4_funding`); while it is clear every market keeps the current rule and each
/// extension's clock is idle. It needs no other bit.
pub const NEW_FUNDING: u32 = 1 << 3;
/// Bit 9, `sessions`: a stock or metal market may be closed (`set_session_v4`). It needs
/// no other bit. Opening is never gated, so clearing it never strands a closed market.
pub const SESSIONS: u32 = 1 << 9;
/// Bit 10, `sizing`: a perp market's settings are checked against the sizing settings
/// when it is created, its limits change or its extension moves it to another group
/// (`docs/next-layout/08-loss-bounds.md`, 2.4). It needs no other bit, and is set only
/// while the stored sizing settings are within their bounds.
pub const SIZING: u32 = 1 << 10;
/// Bit 11, `group_caps`: a liquidation's insurance spend is capped by its group's room,
/// a fresh settling mark may be liquidated on, and a dislocated market holds only the
/// withdrawals of its own group (`docs/next-layout/08-loss-bounds.md`, 3 and 6). It
/// needs `SIZING`, whose shares it reads.
pub const GROUP_CAPS: u32 = 1 << 11;
/// Bit 12, `profit_wait`: the profit wait replaces the withdrawal hold, and every payment
/// keeps the seat's principal (08, 4). It needs `GROUP_CAPS`, and is set only once the
/// pool is on, since the principal lives in the sidecar.
pub const PROFIT_WAIT: u32 = 1 << 12;
/// Bit 13, `house_first`: the house seat takes a bankrupt position over before any
/// liquidator (08, 5). It needs no other bit.
pub const HOUSE_FIRST: u32 = 1 << 13;
/// Bit 14, `wind_down`: the admin may wind a market with a dead feed down (08, 7). It
/// needs no other bit.
pub const WIND_DOWN: u32 = 1 << 14;
/// Bit 15, `group_wait`: a seat's profit waits only while a group it is bound to waits (a
/// trade binds it to every group waiting then), and every seat's waits while any market
/// records a loss or has an incident open, or inside the wait after a record (08, 4.2).
/// It needs `PROFIT_WAIT`, whose wait it scopes; while it is clear the wait is
/// exchange-wide. Risk pages are stamped only while it is open (`PageStamp`).
pub const GROUP_WAIT: u32 = 1 << 15;
/// Every bit of `Root4Data::gates` this build defines.
pub const FEATURES: u32 = CORE4
    | NEW_CLAIMS
    | ATTACHED_EXITS
    | ISOLATED_MARGIN
    | INBOX_CREDIT
    | VAULT
    | SHARED_BUDGET
    | NEW_FUNDING
    | SESSIONS
    | SIZING
    | GROUP_CAPS
    | PROFIT_WAIT
    | HOUSE_FIRST
    | WIND_DOWN
    | GROUP_WAIT;

/// `bit` with every bit it depends on, directly or through another.
pub const fn with_prerequisites(bit: u32) -> u32 {
    match bit {
        NEW_CLAIMS => NEW_CLAIMS | CORE4,
        ATTACHED_EXITS => ATTACHED_EXITS | NEW_CLAIMS | CORE4,
        ISOLATED_MARGIN => ISOLATED_MARGIN | CORE4,
        INBOX_CREDIT => INBOX_CREDIT | CORE4,
        VAULT => VAULT | NEW_CLAIMS | CORE4,
        SHARED_BUDGET => SHARED_BUDGET | NEW_CLAIMS | CORE4,
        GROUP_CAPS => GROUP_CAPS | SIZING,
        PROFIT_WAIT => PROFIT_WAIT | GROUP_CAPS | SIZING,
        GROUP_WAIT => GROUP_WAIT | PROFIT_WAIT | GROUP_CAPS | SIZING,
        other => other,
    }
}

impl Root4Data {
    /// The seat the funding clocks count as the house's.
    pub fn house(&self) -> HouseSeat {
        HouseSeat {
            seat_plus_one: self.house_seat,
            owner_prefix: self.house_owner,
        }
    }

    pub fn set_house(&mut self, house: HouseSeat) {
        self.house_seat = house.seat_plus_one;
        self.house_owner = house.owner_prefix;
    }

    /// The stored sizing settings.
    pub fn sizing(&self) -> SizingSettings {
        SizingSettings {
            keeper_steps: self.keeper_steps,
            gap_bps: self.gap_bps,
            share_bps: self.share_bps,
        }
    }

    pub fn set_sizing(&mut self, settings: &SizingSettings) {
        self.keeper_steps = settings.keeper_steps;
        self.gap_bps = settings.gap_bps;
        self.share_bps = settings.share_bps;
    }

    /// The sizing settings while bit 10 is set, which the sizing check then reads; none
    /// while it is clear.
    pub fn sizing_on(&self) -> Option<SizingSettings> {
        self.require_open(SIZING).is_ok().then(|| self.sizing())
    }

    /// The page stamp every risk row write of a call takes: `On` while `GROUP_WAIT` is open
    /// with its prerequisites, else `Off`.
    pub fn page_stamp(&self) -> PageStamp {
        if self.require_open(GROUP_WAIT).is_ok() {
            PageStamp::On
        } else {
            PageStamp::Off
        }
    }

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

/// On the next layout the exchange resumes only while every funding clock saw its pause
/// (`saw_last_pause_change`), so no clock finds more changes since its last settle than
/// its record places exactly. `named` holds the root record, then, read only and in market
/// order, the extension of every market the record lists with one (`MarketExtMissing` when
/// one is left out). A running clock that no call settled since the pause is
/// `PauseNotSettled`: `update_funding_v4` for its market, sent first, settles it.
pub fn clocks_saw_pause(exchange: &Exchange, named: &[AccountInfo]) -> Result<()> {
    let (root4, mut exts) = named
        .split_first()
        .map(|(root4, exts)| (root4, exts.iter()))
        .ok_or(ErrorCode::AccountNotEnoughKeys)?;
    let mask = load::<Root4Data>(root4, Scope::Global)?.market_ext_mask;
    let pauses = exchange.pause_record();
    for market_id in (0..=u8::MAX).filter(|id| has_market(mask, *id)) {
        let ext = exts.next().ok_or(OrderbookError::MarketExtMissing)?;
        let ext = load::<MarketExtData>(ext, Scope::Market(market_id))?;
        require!(
            saw_last_pause_change(&ext.clock, &pauses),
            OrderbookError::PauseNotSettled
        );
    }
    Ok(())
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
    let mut rows = empty_rows();
    with_page_slots(pages, needed, named, |slots| {
        read_risk_rows(slots, created_mask, needed, &mut rows)
    })?;
    Ok(rows)
}

/// `read_rows` with no table on the heap: each row of a market in `needed` is handed to
/// `take` as it is read (`each_risk_row`). For a call that keeps only the rows it values,
/// within the default heap.
pub fn each_row(
    pages: &[AccountInfo],
    created_mask: u64,
    needed: u64,
    named: u64,
    take: impl FnMut(u8, RiskRow) -> noirwire_orderbook_engine::EngineResult<()>,
) -> Result<()> {
    with_page_slots(pages, needed, named, |slots| {
        each_risk_row(slots, created_mask, needed, take)
    })
}

/// `each_row` with every row handed with its page's `wide_at` (`RowWait`), which the
/// profit wait reads.
pub fn each_row_wait(
    pages: &[AccountInfo],
    created_mask: u64,
    needed: u64,
    named: u64,
    take: impl FnMut(u8, RowWait) -> noirwire_orderbook_engine::EngineResult<()>,
) -> Result<()> {
    with_page_slots(pages, needed, named, |slots| {
        each_risk_row_wait(slots, created_mask, needed, take)
    })
}

/// The pages of `needed` and `named` (`named_pages`) by page number, handed to `read`.
fn with_page_slots(
    pages: &[AccountInfo],
    needed: u64,
    named: u64,
    read: impl FnOnce(&[Option<&[u8]>]) -> noirwire_orderbook_engine::EngineResult<()>,
) -> Result<()> {
    let held = named_pages(pages, named | needed)?;
    let mut slots: [Option<&[u8]>; RISK_PAGES] = [None; RISK_PAGES];
    for (page, data) in &held {
        let bytes: &[u8] = data;
        slots[usize::from(*page)] = Some(bytes);
    }
    read(&slots).map_err(engine)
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

/// The page stamp of the root record `root4` (`Root4Data::page_stamp`), for a call that
/// holds no copy of it.
pub fn page_stamp_of(root4: &AccountInfo) -> Result<PageStamp> {
    Ok(load::<Root4Data>(root4, Scope::Global)?.page_stamp())
}

/// Writes `row` as `market_id`'s row in `page`, marking it present, and stamps the page
/// under `stamp` against the row it held, none when it held none (`PageStamp::apply`).
pub fn put_row(
    page: &AccountInfo,
    market_id: u8,
    row: &RiskRow,
    now: i64,
    stamp: PageStamp,
) -> Result<()> {
    let mut data = writable_page(page, market_id)?;
    let stored = match risk_row(&data, market_id) {
        Err(EngineError::RiskRowMissing) => RiskRow::default(),
        held => held.map_err(engine)?,
    };
    write_risk_row(&mut data, market_id, row, now).map_err(engine)?;
    stamp.apply(&mut data, &stored, row, now).map_err(engine)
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
    stamp: PageStamp,
) -> Result<()> {
    let scope = Scope::Market(market_id);
    let market = load::<MarketData>(market, scope)?;
    let book = load::<BookData>(book, scope)?;
    let feed = load::<PriceData>(price_feed, scope)?;
    refresh_row(page, market_id, now, stamp, |row| {
        row.mirrored(&market.params, &feed.price, &book.book.header)
            .map_err(engine)
    })
}

/// Replaces `market_id`'s stored row with `mirror` of it, and leaves the page alone when
/// that is the row it already holds. A write stamps the page under `stamp`, read from the
/// mirrored row before `RiskRow::stamped` moves its `settled_at` (`PageStamp::apply`).
pub fn refresh_row(
    page: &AccountInfo,
    market_id: u8,
    now: i64,
    stamp: PageStamp,
    mirror: impl FnOnce(RiskRow) -> Result<RiskRow>,
) -> Result<()> {
    let mut data = writable_page(page, market_id)?;
    let stored = risk_row(&data, market_id).map_err(engine)?;
    let refreshed = mirror(stored)?;
    if refreshed != stored {
        let stamped = refreshed.stamped(&stored, now);
        write_risk_row(&mut data, market_id, &stamped, now).map_err(engine)?;
        stamp
            .apply(&mut data, &stored, &refreshed, now)
            .map_err(engine)?;
    }
    Ok(())
}
