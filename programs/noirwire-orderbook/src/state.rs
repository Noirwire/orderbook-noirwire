use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use core::mem::{offset_of, size_of};
use noirwire_orderbook_engine::{
    Book, LedgerHeader, LiquidationStatus, MarketParams, PauseRecord, PlaceStatus, PriceFeed, Seat,
    SeatSnapshot, MARKETS, MAX_FILLS, SPOT_TOKENS,
};

use crate::errors::OrderbookError;

pub const EXCHANGE_SEED: &[u8] = b"exchange";
pub const CUSTODY_SEED: &[u8] = b"custody";
/// RULES 12: the ledger of 304-byte seats.
pub const LEDGER_SEED: &[u8] = b"ledger-v2";
pub const STATS_SEED: &[u8] = b"stats";
pub const BOOK_SEED: &[u8] = b"book";
pub const MARKET_SEED: &[u8] = b"market";
pub const TAPE_SEED: &[u8] = b"tape";
pub const PRICE_SEED: &[u8] = b"price";
pub const VIEW_SEED: &[u8] = b"view";
pub const TRIGGER_SEED: &[u8] = b"trigger";
pub const SCAN_SEED: &[u8] = b"layout-scan";

/// The seed the permission program derives a permission's address from,
/// followed by the address of the account it guards.
pub const PERMISSION_SEED: &[u8] = b"permission:";

/// The seats a ledger is created with, and the fewest a ledger may have.
pub const MIN_SEATS: usize = noirwire_orderbook_engine::MIN_SEATS;
/// The most bytes an account may have.
pub const MAX_ACCOUNT_LEN: usize = 10 * 1_024 * 1_024;
pub const SEAT_LEN: usize = size_of::<Seat>();
/// The most seats a ledger may hold: the largest whole number of seats that fit in the
/// most an account may have.
pub const MAX_SEATS: usize = (MAX_ACCOUNT_LEN - LEDGER_PREFIX) / SEAT_LEN;
/// RULES 8.6: the seats the keeper has one `reconcile_shortfall` call read, a batch
/// measured to fit one transaction's compute. The program takes any nonzero count.
pub const RECONCILE_SEATS_PER_CALL: u16 = 8_192;
/// The seats one `release_empty_seats` call looks at, at the most.
pub const RELEASE_SEATS_PER_CALL: u16 = 2_048;
/// The trigger slots one `sweep_triggers` call reads, at the most.
pub const SWEEP_TRIGGER_SLOTS_PER_CALL: u16 = 2_048;
/// Seconds before a trigger whose order filled part or none of its size is tried again.
pub const TRIGGER_RETRY_SECONDS: i64 = 10;
/// A view that holds no seat records this index.
pub const NO_SEAT: u32 = u32::MAX;
pub const TAPE_FILLS: usize = 512;
pub const RESULTS: usize = 16;
pub const ORDER_KEYS: usize = 4;
pub const TOKENS: usize = SPOT_TOKENS;
/// The current layout's market ids, 0 to 7; the next layout's bound is `MARKET_IDS`.
pub const MAX_MARKETS: usize = MARKETS;
pub const MAX_STEPS_LIMIT: u8 = MAX_FILLS as u8;
/// The most steps one call takes on the next layout, whatever `max_steps` allows. An order
/// gives up `STEPS_FOR_ANY_ORDER` of them, and `STEPS_FOR_EXTENSION` more on a market with
/// an extension, and a fill takes a step and a half (`WALKS_PER_STEP`), so an order fills
/// at most eight makers. The bound is fifteen because sixteen fills against makers at
/// twelve positions ran out of one transaction's compute once the loss bounds were built
/// (docs/next-layout/README.md, 5.1).
pub const NEXT_LAYOUT_MAX_STEPS: u8 = 15;
/// Steps a `place_order_v4` gives up, below `NEXT_LAYOUT_MAX_STEPS`, for work its
/// fill measurement did not carry, a step being about 78,000 compute units
/// (docs/next-layout/07-orders-seats-and-trader-calls.md, 3.6): a market with an extension,
/// whose clock settles and whose house seat is counted before and after the match.
pub const STEPS_FOR_EXTENSION: u8 = 1;
/// Every order, whatever its class, for the costliest class: attached exits, about 127,700
/// units for eight, or a reduce-only order, which reads its taker again at every fill and
/// restores what it walked past, about 64,000 units more than an order that opens. One
/// bound for every order, so where a call stops says nothing about its class.
pub const STEPS_FOR_ANY_ORDER: u8 = 2;
/// The compute one `liquidate_range_v4` spends on its seats at the most, by the measured
/// costs below; the range ends at the first seat past it, so a keeper asks for the whole
/// table and goes on from `next_start` (docs/next-layout/README.md, 5.1). What is left of
/// 1,400,000 carries the call's own work and its takeovers.
pub const RANGE_SEAT_UNITS: u64 = 900_000;
/// What passing over a seat costs a range: reading it, and its pool positions.
pub const RANGE_PASS_UNITS: u64 = 2_000;
/// What a seat an account-wide sweep reads nothing of costs it: one that is not open, a
/// reserved one or the liquidator's own.
pub const RANGE_SKIP_UNITS: u64 = 400;
const _: () = assert!(RANGE_SKIP_UNITS < RANGE_PASS_UNITS);
/// What valuing a seat costs a range, and what each market it holds adds: a seat at
/// twelve positions measures about 48,000.
pub const RANGE_VALUE_UNITS: u64 = 10_000;
pub const RANGE_MARKET_UNITS: u64 = 3_400;

/// The most an ephemeral account grows in one instruction.
pub const GROWTH_STEP: u32 = 10_240;

/// The seats `extend_ledger` adds in one call: the most that fit in one growth step,
/// so every call ends on a seat boundary and the ledger always loads between calls.
pub const EXTEND_SEATS_PER_CALL: u16 = (GROWTH_STEP as usize / SEAT_LEN) as u16;

/// RULES 3.0: the furthest ahead an order-key instruction may set its expiry.
pub const MAX_EXPIRY_AHEAD: i64 = 60;

/// RULES 12: bounds the admin's market settings must stay within.
/// The funding cap is per funding period (the engine's `FUNDING_PERIOD`, 8 hours).
pub const MAX_FUNDING_CAP_BPS: u16 = 100;
pub const MAX_BAND_BPS: u16 = 5_000;
pub const MAX_BPS: u16 = 10_000;
pub const MAX_PRICE_AGE: i64 = 86_400;
pub const MAX_FUNDING_INTERVAL: i64 = 7 * 86_400;

pub const HEADER_LEN: usize = size_of::<Header>();

/// The first 16 bytes of every account this program creates inside the rollup.
///
/// `ready` is zero from creation until the account has its full size and its
/// engine header is written; every loader refuses an account that is not ready.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Header {
    pub tag: [u8; 8],
    pub ready: u8,
    pub market_id: u8,
    pub bump: u8,
    pub _padding: [u8; 5],
}

pub const READY: u8 = 1;

/// One account kind the program keeps inside the rollup, mapped zero-copy.
pub trait RollupAccount: Pod {
    const TAG: [u8; 8];
    const SEED: &'static [u8];

    const LEN: usize = HEADER_LEN + size_of::<Self>();
}

/// What precedes the seats in the ledger account: the account header and the engine's
/// ledger header.
pub const LEDGER_PREFIX: usize = HEADER_LEN + size_of::<LedgerHeader>();

/// The length of a ledger account that holds `seats` seats.
pub const fn ledger_len(seats: usize) -> usize {
    LEDGER_PREFIX + seats * SEAT_LEN
}

/// The seats a ledger account of `len` bytes holds, when `len` is a length a ledger may
/// have: whole seats, from `MIN_SEATS` to `MAX_SEATS`.
pub const fn ledger_seats(len: usize) -> Option<usize> {
    let Some(body) = len.checked_sub(LEDGER_PREFIX) else {
        return None;
    };
    let seats = body / SEAT_LEN;
    if body % SEAT_LEN == 0 && seats >= MIN_SEATS && seats <= MAX_SEATS {
        Some(seats)
    } else {
        None
    }
}

/// The ledger's kind, address and engine header. The seats follow the header and the
/// account may hold any number of them (`ledger_len`), so the loaders of
/// `loader.rs` map the whole account; this type names the account for its tag, seed,
/// creation and the length it is created with.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LedgerData {
    pub header: LedgerHeader,
}

impl RollupAccount for LedgerData {
    const TAG: [u8; 8] = *b"nwledger";
    const SEED: &'static [u8] = LEDGER_SEED;
    const LEN: usize = ledger_len(MIN_SEATS);
}

/// The length of a trigger book account that holds `seats` seats: the account header,
/// then the engine's book.
pub fn trigger_account_len(seats: usize) -> Option<usize> {
    noirwire_orderbook_engine::book_len(seats)?.checked_add(HEADER_LEN)
}

/// The trigger book's kind and address. The engine's book follows the account header and
/// its length depends on the seats it holds (`trigger_account_len`), so the loaders of
/// `loader.rs` map the whole account; this type names the account for its tag, seed and
/// the length it is created with.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TriggerData {
    pub header: noirwire_orderbook_engine::TriggerHeader,
}

impl RollupAccount for TriggerData {
    const TAG: [u8; 8] = *b"nwtrig\0\0";
    const SEED: &'static [u8] = TRIGGER_SEED;
    const LEN: usize = HEADER_LEN + noirwire_orderbook_engine::HEADER_LEN;
}

/// The format of `ScanData` that `scan_seat_layout` writes.
pub const SCAN_VERSION: u32 = 1;

/// How far `scan_seat_layout` has read the ledger. Exactly `ScanData::LEN` bytes, ready
/// from the call that creates it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ScanData {
    /// `SCAN_VERSION`. Any other value is refused.
    pub version: u32,
    /// The seats before this index have been read and hold the bytes expected.
    pub cursor: u32,
    /// The ledger's seat capacity when the scan started.
    pub capacity: u32,
    pub _padding: u32,
}

impl RollupAccount for ScanData {
    const TAG: [u8; 8] = *b"nwscan\0\0";
    const SEED: &'static [u8] = SCAN_SEED;
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct BookData {
    pub book: Book,
}

impl RollupAccount for BookData {
    const TAG: [u8; 8] = *b"nwbook\0\0";
    const SEED: &'static [u8] = BOOK_SEED;
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct MarketData {
    pub params: MarketParams,
    pub base_symbol: [u8; 8],
    pub quote_symbol: [u8; 8],
    /// Resting orders per side this market uses of its book, at most `ORDERS_PER_SIDE`.
    pub capacity: u16,
    pub _reserved: [u8; 6],
}

impl RollupAccount for MarketData {
    const TAG: [u8; 8] = *b"nwmarket";
    const SEED: &'static [u8] = MARKET_SEED;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct TapeFill {
    pub fill_seq: u64,
    pub price: u64,
    pub size: u64,
    pub time: i64,
    pub maker_receipt: [u8; 8],
    pub taker_receipt: [u8; 8],
    pub taker_side: u8,
    pub _padding: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TapeData {
    pub last_price: u64,
    pub last_fill_seq: u64,
    /// Fills ever appended. The newest sits at `(written - 1) % TAPE_FILLS`.
    pub written: u64,
    pub fills: [TapeFill; TAPE_FILLS],
}

impl RollupAccount for TapeData {
    const TAG: [u8; 8] = *b"nwtape\0\0";
    const SEED: &'static [u8] = TAPE_SEED;
}

/// RULES 9: a market's price feed is the engine's: the mark, what the bound source
/// last said, the binding itself and the last incident.
pub type PriceData = PriceFeed;

impl RollupAccount for PriceData {
    const TAG: [u8; 8] = *b"nwprice\0";
    const SEED: &'static [u8] = PRICE_SEED;
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct StatsData {
    pub orders: u64,
    pub fills: u64,
    /// Quote atoms traded, per market.
    pub volume: [u64; MAX_MARKETS],
    /// Lots held long, per market. Zero on a spot market.
    pub open_interest: [u64; MAX_MARKETS],
}

impl RollupAccount for StatsData {
    const TAG: [u8; 8] = *b"nwstats\0";
    const SEED: &'static [u8] = STATS_SEED;
}

/// RULES: the order count, the fill count and the volume are statistics. They
/// stop at their largest value instead of failing the trade that moves them.
impl StatsData {
    pub fn count_order(&mut self) {
        self.orders = self.orders.saturating_add(1);
    }

    pub fn count_fill(&mut self, market: usize, price: u64, size: u64) -> Result<()> {
        counted_fill(&mut self.fills, &mut self.volume, market, price, size)
    }
}

/// One fill counted: its notional added to `market`'s column of `volume` and one to
/// `fills`, each stopping at its largest value. A market with no column is refused.
pub(crate) fn counted_fill(
    fills: &mut u64,
    volume: &mut [u64],
    market: usize,
    price: u64,
    size: u64,
) -> Result<()> {
    let volume = volume
        .get_mut(market)
        .ok_or(OrderbookError::InvalidMarketParams)?;
    let notional = u128::from(price).saturating_mul(u128::from(size));
    *volume = volume.saturating_add(u64::try_from(notional).unwrap_or(u64::MAX));
    *fills = fills.saturating_add(1);
    Ok(())
}

/// The public counters a trade moves, in whichever layout's statistics account holds them.
pub(crate) trait Statistics {
    fn count_order(&mut self);
    fn count_fill(&mut self, market: usize, price: u64, size: u64) -> Result<()>;
    /// `market`'s open interest column; `None` for a market with no column.
    fn open_interest_of(&mut self, market: u8) -> Option<&mut u64>;
}

impl Statistics for StatsData {
    fn count_order(&mut self) {
        StatsData::count_order(self);
    }

    fn count_fill(&mut self, market: usize, price: u64, size: u64) -> Result<()> {
        StatsData::count_fill(self, market, price, size)
    }

    fn open_interest_of(&mut self, market: u8) -> Option<&mut u64> {
        self.open_interest.get_mut(usize::from(market))
    }
}

pub const RESULT_PLACE: u8 = 1;
pub const RESULT_CANCEL: u8 = 2;
pub const RESULT_CANCEL_ALL: u8 = 3;
pub const RESULT_SYNC: u8 = 4;
pub const RESULT_LIQUIDATE: u8 = 5;
pub const RESULT_TRANSFER: u8 = 6;
pub const RESULT_LIQUIDATE_RANGE: u8 = 9;
pub const RESULT_SET_TRIGGER: u8 = 10;
pub const RESULT_CANCEL_TRIGGER: u8 = 11;
/// An account-wide sweep (docs/next-layout/02-money-margin-and-liquidation.md, 10.8). Its
/// `order_seq` holds the seat the next call starts at in its low 32 bits, the market that
/// seat goes on from in bits 32 to 39 (`ACCOUNTS_MARKET_SHIFT`), and in bit 40
/// (`ACCOUNTS_NAMED_BIT`) whether the next call must act on that market.
pub const RESULT_LIQUIDATE_ACCOUNTS: u8 = 12;
pub const ACCOUNTS_MARKET_SHIFT: u32 = 32;
pub const ACCOUNTS_NAMED_BIT: u64 = 1 << 40;
/// `list_exits_v4`: the view's snapshot holds the position's live exits.
pub const RESULT_LIST_EXITS: u8 = 13;
/// `replace_trigger_v4`: `order_seq` is the new exit's handle.
pub const RESULT_REPLACE_TRIGGER: u8 = 14;
/// `cancel_exits_v4`: `cancelled` is how many exits went.
pub const RESULT_CANCEL_EXITS: u8 = 15;

/// The numbers say what happened. Cancels and syncs end here.
pub const STATUS_DONE: u8 = 0;
/// A placed order's status is the engine's `PlaceStatus` code, one to one.
pub const STATUS_FILLED: u8 = 1;
pub const STATUS_RESTED: u8 = 2;
pub const STATUS_REMAINDER_CANCELLED: u8 = 3;
pub const STATUS_REMAINDER_CANCELLED_STEP_LIMIT: u8 = 4;
pub const STATUS_REMAINDER_CANCELLED_BOOK_FULL: u8 = 5;
pub const STATUS_REFUSED_POST_ONLY_WOULD_MATCH: u8 = 6;
pub const STATUS_REMAINDER_CANCELLED_FILL_CHECK: u8 = 7;
pub const STATUS_REMAINDER_CANCELLED_WALK_LIMIT: u8 = 9;
/// A liquidation that happened, a stale feed and a liquidator short of margin
/// keep the engine's `LiquidationStatus` code.
pub const STATUS_LIQUIDATED: u8 = 1;
/// Security: every outcome that depends on the target's seat and changed
/// nothing is recorded as this one value, so a liquidator cannot probe whether
/// a seat exists, holds a position, or is below maintenance margin.
pub const STATUS_NOTHING_TO_LIQUIDATE: u8 = 8;
/// RULES 6: the liquidator's own seat holds positions or orders on `SEAT_SLOTS` other
/// markets, so it cannot take this one over. Its own state, not the target's, so it is
/// reported as itself and never collapsed into `STATUS_NOTHING_TO_LIQUIDATE`.
pub const STATUS_LIQUIDATOR_SLOTS_FULL: u8 = 9;
/// The engine refused a cancel; `code` carries its error code.
pub const STATUS_REFUSED: u8 = 100;

const _: () = assert!(STATUS_FILLED == PlaceStatus::Filled.code());
const _: () = assert!(STATUS_RESTED == PlaceStatus::Rested.code());
const _: () = assert!(STATUS_REMAINDER_CANCELLED == PlaceStatus::RemainderCancelled.code());
const _: () = assert!(
    STATUS_REMAINDER_CANCELLED_STEP_LIMIT == PlaceStatus::RemainderCancelledStepLimit.code()
);
const _: () =
    assert!(STATUS_REMAINDER_CANCELLED_BOOK_FULL == PlaceStatus::RemainderCancelledBookFull.code());
const _: () =
    assert!(STATUS_REFUSED_POST_ONLY_WOULD_MATCH == PlaceStatus::RefusedPostOnlyWouldMatch.code());
const _: () = assert!(
    STATUS_REMAINDER_CANCELLED_FILL_CHECK == PlaceStatus::RemainderCancelledFillCheck.code()
);
const _: () = assert!(
    STATUS_REMAINDER_CANCELLED_WALK_LIMIT == PlaceStatus::RemainderCancelledWalkLimit.code()
);
const _: () = assert!(STATUS_LIQUIDATED == LiquidationStatus::Liquidated.code());
const _: () = assert!(STATUS_LIQUIDATOR_SLOTS_FULL != STATUS_NOTHING_TO_LIQUIDATE);
const _: () =
    assert!(STATUS_LIQUIDATOR_SLOTS_FULL != LiquidationStatus::LiquidatorSlotsFull.code());

/// What one instruction signed by an order key did, as the trader reads it.
/// For a placed order `order_seq` is the resting remainder's sequence number
/// and means nothing when `rested` is zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct OrderResult {
    pub client_order_id: u64,
    pub order_seq: u64,
    pub filled: u64,
    pub filled_notional: u64,
    pub rested: u64,
    pub cancelled: u64,
    pub fee: u64,
    pub kind: u8,
    pub status: u8,
    pub code: u16,
    pub _padding: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ViewData {
    pub owner: [u8; 32],
    pub order_keys: [[u8; 32]; ORDER_KEYS],
    /// RULES 12: the seat this view's owner holds, or `NO_SEAT`. The sweep that releases
    /// empty seats cannot write views, so an index recorded here may name a seat that
    /// was released and taken by another owner; `view::is_seated` is the test.
    pub seat: u32,
    pub owner_nonce: u32,
    /// Results ever written. The newest sits at `(written - 1) % RESULTS`.
    /// 64 bits, so no seat can ever write enough results to run it out.
    pub results_written: u64,
    pub results: [OrderResult; RESULTS],
    pub snapshot: SeatSnapshot,
    /// Nonzero once the view has taken a seat, and never cleared. A view carried over
    /// from the layout where this held the seat's opening version is nonzero too.
    pub used: u64,
}

impl RollupAccount for ViewData {
    const TAG: [u8; 8] = *b"nwview\0\0";
    const SEED: &'static [u8] = VIEW_SEED;
}

const _: () = assert!(HEADER_LEN == 16);
const _: () = assert!(ScanData::LEN == 32);
const _: () = assert!(size_of::<TapeFill>() == 56);
const _: () = assert!(size_of::<OrderResult>() == 64);
const _: () = assert!(size_of::<MarketData>() == 144);
const _: () = assert!(offset_of!(MarketData, capacity) == 136);
const _: () = assert!(offset_of!(MarketData, _reserved) == 138);
const _: () = assert!(SEAT_LEN == 304);
const _: () = assert!(LEDGER_PREFIX == 48);
const _: () = assert!(ledger_len(MIN_SEATS) == 622_640);
const _: () = assert!(ledger_len(8_192) == 2_490_416);
const _: () = assert!(MAX_SEATS == 34_492);
const _: () = assert!(EXTEND_SEATS_PER_CALL == 33);
const _: () = assert!(ledger_len(MAX_SEATS) == 10_485_616);
const _: () = assert!(ledger_len(MAX_SEATS) <= MAX_ACCOUNT_LEN);
const _: () = assert!(ledger_len(MAX_SEATS + 1) > MAX_ACCOUNT_LEN);
const _: () = assert!(LedgerData::LEN == ledger_len(MIN_SEATS));
const _: () =
    assert!(ledger_len(MIN_SEATS) == HEADER_LEN + size_of::<noirwire_orderbook_engine::Ledger>());
const _: () = assert!(EXTEND_SEATS_PER_CALL as usize * SEAT_LEN <= GROWTH_STEP as usize);
const _: () = assert!((EXTEND_SEATS_PER_CALL as usize + 1) * SEAT_LEN > GROWTH_STEP as usize);
const _: () = assert!(BookData::LEN == 16 + 72 + 2 * 1_024 * 64);
const _: () = assert!(TapeData::LEN == 16 + 24 + TAPE_FILLS * 56);
const _: () = assert!(ViewData::LEN == 16 + 32 + 128 + 16 + RESULTS * 64 + 2_512 + 8);
const _: () = assert!(size_of::<ViewData>() == 3_720);
const _: () = assert!(PriceData::LEN == 16 + 24 + 40 + 72 + 24);
const _: () = assert!(StatsData::LEN == 16 + 16 + 2 * 8 * MAX_MARKETS);

/// RULES 3a: where the access bytes sit in the accounts, so an upgrade can read them
/// in place. A market's switches are byte 134 of the `Market` account, and seat `i`'s
/// lists are the two bytes 112 and 120 of its 304 and its block flag byte 297,
/// at `16 + 32 + i * 304`. The bytes around them hold the seat's epoch and generations,
/// which `set_seat_access` never writes.
const MARKET_ACCESS_OFFSET: usize =
    HEADER_LEN + offset_of!(MarketData, params) + offset_of!(MarketParams, access);
const SEAT_ACCESS_OFFSET: usize = offset_of!(Seat, maker_markets);

const _: () = assert!(MARKET_ACCESS_OFFSET == 134);
const _: () = assert!(HEADER_LEN + size_of::<LedgerHeader>() == 16 + 32);
const _: () = assert!(SEAT_ACCESS_OFFSET == 112);
const _: () = assert!(offset_of!(Seat, taker_markets) == 120);
const _: () = assert!(offset_of!(Seat, blocked) == 297);

/// A token the exchange keeps in custody: its mint, the custody token
/// account, an associated token account of the token's custody authority,
/// and what that authority is derived from.
///
/// Security: the custody authority is `[CUSTODY_SEED, custody_nonce]`, with a
/// nonce the admin chooses at registration. A custody address is then not
/// known before the admin uses it, and one a stranger claimed first is left
/// behind for another nonce. Every payout signs with these recorded seeds.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, InitSpace, PartialEq, Eq)]
pub struct TokenInfo {
    pub mint: Pubkey,
    pub custody: Pubkey,
    pub custody_nonce: u64,
    pub custody_bump: u8,
}

impl TokenInfo {
    pub fn is_set(&self) -> bool {
        self.mint != Pubkey::default()
    }

    /// The custody authority this token was registered with.
    pub fn custody_authority(&self) -> Result<Pubkey> {
        Pubkey::create_program_address(
            &[
                CUSTODY_SEED,
                &self.custody_nonce.to_le_bytes(),
                &[self.custody_bump],
            ],
            &crate::ID,
        )
        .map_err(|_| error!(OrderbookError::WrongDerivation))
    }
}

/// Who may read a token's custody balance, chosen when the token is
/// registered and never changed.
///
/// Security: a public custody balance publishes the token's total in custody,
/// and so the size and time of every deposit and withdrawal. It exists because
/// a private endpoint may refuse any transaction of this program that names a
/// private token balance, which leaves a sealed custody without deposits.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq)]
pub enum CustodyVisibility {
    Sealed,
    Public,
}

/// The one account that holds the deployment's settings and pays the rent of
/// every account the program creates inside the rollup.
#[account]
#[derive(InitSpace)]
pub struct Exchange {
    pub bump: u8,
    /// May change the settings, add markets, pause, move the exchange and name a successor.
    pub admin: Pubkey,
    /// Becomes the admin only by signing its acceptance.
    pub pending_admin: Option<Pubkey>,
    /// Must sign `open_trader`, so a stranger cannot fill the seat table or drain the rent.
    pub gate: Pubkey,
    /// On a test network's build, the one key that may publish prices for a market bound
    /// to no source. The mainnet build has no instruction that reads it.
    pub oracle: Pubkey,
    pub paused: bool,
    /// RULES 4: `MAX_STEPS`, the most fills and self-cancels one order performs.
    pub max_steps: u8,
    /// The token that backs perpetual collateral, by index. Fixed for life:
    /// it names the custody account every collateral balance is paid from.
    pub collateral_token: u8,
    pub tokens: [TokenInfo; TOKENS],
    /// One bit per perp market that exists, by market id. A cross-margin
    /// decision must see every one of them, so a caller cannot hide a market
    /// that holds a position or a recorded shortfall.
    pub perp_markets: u8,
    /// The most views `open_trader` opens in one UTC day of the rollup clock. A view is
    /// what a seat needs, and what the gate signs for, so this bounds the seats too.
    pub max_seats_per_day: u32,
    /// The UTC day, in days since the epoch, that `seats_opened` counts.
    pub seats_day: i64,
    /// The views opened on `seats_day`.
    pub seats_opened: u32,
    /// One bit per token index whose custody was registered public.
    pub public_custody: u8,
    /// RULES 9a: the USDC guard every perp's increases depend on.
    pub quote: QuoteGuard,
    /// Seats the ledger holds, from its length. Written by `finalize_ledger`,
    /// `extend_ledger` only. Public: a keeper's sweep bound.
    pub seat_capacity: u32,
    /// The schema of the data the program keeps. `LAYOUT_V2` is an exchange the earlier
    /// build made: `seat_capacity` and a ledger at `LEDGER_SEED`, seats that carry no
    /// trigger identity. `LAYOUT_V3` is stamped on a new exchange, and on an old one by
    /// `activate_layout` once every seat has been scanned. See `layout.rs`.
    pub layout: u32,
    /// RULES 11: the collateral atoms a deposit must bring to take a seat. Zero is no
    /// minimum: any positive collateral deposit takes one.
    pub min_seat_deposit: u64,
    /// How many times `set_paused` changed `paused` on the next layout, so a funding clock
    /// places every pause between two of its settles (`PauseRecord`). Zero on the current
    /// layout.
    pub pause_changes: u32,
    /// The seconds from the change before the last to the last, at most `u32::MAX`.
    pub pause_gap: u32,
    /// When the last of those changes was, in rollup seconds.
    pub pause_changed_at: i64,
}

/// `Exchange::layout` of an exchange the earlier build made, whose seats have not been
/// scanned and activated.
pub const LAYOUT_V2: u32 = u32::from_le_bytes(*b"NWX2");
/// `Exchange::layout` of an exchange whose seats carry the trigger identity bytes.
pub const LAYOUT_V3: u32 = u32::from_le_bytes(*b"NWX3");
/// `Exchange::layout` of an exchange that keeps the next layout: its markets' risk is read
/// from risk pages. Only the `_v4` instructions run on it.
pub const LAYOUT_V4: u32 = u32::from_le_bytes(*b"NWX4");
/// `Exchange::layout` of an exchange of the current layout frozen for its move to the next:
/// only the move's own steps run on it (`instructions::v4_migration`).
pub const LAYOUT_M4: u32 = u32::from_le_bytes(*b"NWM4");

/// The most perpetual markets an exchange may finalise, so the accounts one liquidation or
/// withdrawal names stay within a transaction's limits.
pub const MAX_PERP_MARKETS: u32 = 6;

const _: () = assert!(TOKENS <= u8::BITS as usize);
const _: () = assert!(Exchange::INIT_SPACE == 588);

/// RULES 9a: the guard has a healthy observation that has not aged out.
pub const QUOTE_HEALTHY: u8 = 0;
/// RULES 9a: the last observation was more than `depeg_bps` from one dollar.
pub const QUOTE_DEPEGGED: u8 = 1;
/// RULES 9a: no observation since the source was set, or no source at all.
pub const QUOTE_UNBOUND: u8 = 2;

/// RULES 9a: the USDC guard. The admin sets its source and limits with
/// `set_quote_source`; only `sync_quote` writes the rest.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, InitSpace, PartialEq, Eq)]
pub struct QuoteGuard {
    /// The oracle's price account of USDC/USD, derived from `feed`.
    pub account: Pubkey,
    pub feed: u32,
    pub _reserved: [u8; 28],
    pub _reserved_expo: [u8; 4],
    pub _reserved_conf_limit: [u8; 2],
    pub depeg_bps: u16,
    /// How long one healthy observation keeps the guard passing.
    pub max_age: i64,
    pub price: i64,
    pub _reserved_conf: [u8; 8],
    pub publish_time: i64,
    /// The guard passes until this rollup time.
    pub ok_until: i64,
    /// `QUOTE_HEALTHY`, `QUOTE_DEPEGGED` or `QUOTE_UNBOUND`.
    pub state: u8,
}

impl QuoteGuard {
    pub fn unbound() -> QuoteGuard {
        QuoteGuard {
            state: QUOTE_UNBOUND,
            ..QuoteGuard::default()
        }
    }

    /// RULES 9a: whether every perp may take orders that add exposure at `now`. A
    /// test network has no USDC feed, so its build lets a guard that was never bound
    /// pass; the mainnet build fails closed until the first healthy observation.
    pub fn passes(&self, now: i64) -> bool {
        let never_bound = self.account == Pubkey::default();
        now <= self.ok_until || (cfg!(feature = "test-oracle") && never_bound)
    }
}

impl Exchange {
    /// Sets the pause flag at `now`. On the next layout a change of it is recorded, for the
    /// funding clocks; on any other layout, and when the flag does not change, only the flag
    /// is written.
    pub fn set_paused_at(&mut self, paused: bool, now: i64) -> Result<()> {
        if self.records_pause(paused) {
            self.pause_changes = self
                .pause_changes
                .checked_add(1)
                .ok_or(OrderbookError::MathOverflow)?;
            let gap = now.saturating_sub(self.pause_changed_at).max(0);
            self.pause_gap = u32::try_from(gap).unwrap_or(u32::MAX);
            self.pause_changed_at = now;
        }
        self.paused = paused;
        Ok(())
    }

    /// Whether setting the pause flag to `paused` is a change `set_paused_at` records:
    /// only on the next layout, so no other layout reads the clock to pause.
    pub fn records_pause(&self, paused: bool) -> bool {
        self.layout == LAYOUT_V4 && self.paused != paused
    }

    /// The fills one call may make: `max_steps`, and on the next layout at most
    /// `NEXT_LAYOUT_MAX_STEPS`.
    pub fn steps_per_call(&self) -> u8 {
        if self.layout == LAYOUT_V4 {
            self.max_steps.min(NEXT_LAYOUT_MAX_STEPS)
        } else {
            self.max_steps
        }
    }

    /// The steps one `place_order_v4` or `vault_place_v4` makes: `steps_per_call`, less what
    /// the order's market extension and the costliest class of order take of the compute
    /// (`STEPS_FOR_EXTENSION`, `STEPS_FOR_ANY_ORDER`). The order's own class plays no part.
    pub fn place_steps(&self, extended: bool) -> u8 {
        let extension = if extended { STEPS_FOR_EXTENSION } else { 0 };
        let given_up = extension.saturating_add(STEPS_FOR_ANY_ORDER);
        self.steps_per_call()
            .min(NEXT_LAYOUT_MAX_STEPS.saturating_sub(given_up))
    }

    /// The pause changes as a funding clock reads them.
    pub fn pause_record(&self) -> PauseRecord {
        PauseRecord {
            changes: self.pause_changes,
            last_change: self.pause_changed_at,
            previous_change: self
                .pause_changed_at
                .saturating_sub(i64::from(self.pause_gap)),
        }
    }

    pub fn custody_visibility(&self, index: u8) -> CustodyVisibility {
        if self.public_custody & (1 << index) == 0 {
            CustodyVisibility::Sealed
        } else {
            CustodyVisibility::Public
        }
    }

    pub fn signer_seeds(&self) -> [&[u8]; 2] {
        [EXCHANGE_SEED, std::slice::from_ref(&self.bump)]
    }

    pub fn token(&self, index: u8) -> Result<&TokenInfo> {
        let info = self
            .tokens
            .get(usize::from(index))
            .ok_or(OrderbookError::UnknownToken)?;
        require!(info.is_set(), OrderbookError::UnknownToken);
        Ok(info)
    }

    /// Security: a payout into a custody account debits a seat and credits
    /// none. Into its own custody SPL Token moves nothing, since it accepts a
    /// transfer whose source and destination are one account; into another
    /// custody the tokens arrive where no seat holds them. Either way custody
    /// holds more than the seats sum to, and nothing can ever pay it out.
    pub fn require_not_custody(&self, destination: &Pubkey) -> Result<()> {
        require!(
            self.tokens
                .iter()
                .all(|token| !token.is_set() || token.custody != *destination),
            OrderbookError::PayoutIntoCustody
        );
        Ok(())
    }

    /// Security: `transfer_between_balances` moves value between the
    /// collateral and `spot_token` with no token moving, which conserves
    /// custody only while both are kept in one custody account. The same mint
    /// is not enough: each custody nonce gives a mint its own custody account.
    pub fn require_collateral_custody(&self, spot_token: u8) -> Result<()> {
        require_keys_eq!(
            self.token(spot_token)?.custody,
            self.token(self.collateral_token)?.custody,
            OrderbookError::WrongCustody
        );
        Ok(())
    }

    /// Security: one mint is kept in one custody account, whatever its index,
    /// so a mint registered again at another index must name the custody
    /// nonce it already has.
    pub fn require_one_custody_per_mint(&self, token: &TokenInfo) -> Result<()> {
        require!(
            self.tokens
                .iter()
                .all(|recorded| recorded.mint != token.mint || recorded.custody == token.custody),
            OrderbookError::WrongCustody
        );
        Ok(())
    }

    /// Counts one more view opened on the UTC day of `now`, refusing past the cap.
    pub fn count_new_seat(&mut self, now: i64) -> Result<()> {
        (self.seats_day, self.seats_opened) =
            seats_counted_on(self.seats_day, self.seats_opened, now);
        require!(
            self.seats_opened < self.max_seats_per_day,
            OrderbookError::DailySeatLimitReached
        );
        self.seats_opened += 1;
        Ok(())
    }
}

/// An exchange with no tokens, no markets and the given layout, for tests.
#[cfg(test)]
pub(crate) fn test_exchange(layout: u32) -> Exchange {
    Exchange {
        bump: 0,
        admin: Pubkey::new_unique(),
        pending_admin: None,
        gate: Pubkey::new_unique(),
        oracle: Pubkey::new_unique(),
        paused: false,
        max_steps: 1,
        collateral_token: 0,
        tokens: [TokenInfo::default(); TOKENS],
        perp_markets: 0,
        max_seats_per_day: 1,
        seats_day: 0,
        seats_opened: 0,
        public_custody: 0,
        quote: QuoteGuard::unbound(),
        seat_capacity: 0,
        layout,
        min_seat_deposit: 0,
        pause_changes: 0,
        pause_gap: 0,
        pause_changed_at: 0,
    }
}

pub const SECONDS_PER_DAY: i64 = 86_400;

/// The day the seat counter stands on at `now`, and what it has counted so
/// far. The day only moves forward: a clock that reads an earlier day counts
/// against the stored one, so stepping the clock back resets nothing.
fn seats_counted_on(stored_day: i64, opened: u32, now: i64) -> (i64, u32) {
    let day = now.div_euclid(SECONDS_PER_DAY);
    if day > stored_day {
        (day, 0)
    } else {
        (stored_day, opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seat_counter_resets_on_a_later_day_and_never_on_an_earlier_one() {
        let noon = |day: i64| day * SECONDS_PER_DAY + SECONDS_PER_DAY / 2;
        assert_eq!(seats_counted_on(10, 7, noon(10)), (10, 7));
        assert_eq!(seats_counted_on(10, 7, noon(11)), (11, 0));
        assert_eq!(seats_counted_on(10, 7, noon(9)), (10, 7));
        assert_eq!(seats_counted_on(10, 7, noon(-3)), (10, 7));
        assert_eq!(seats_counted_on(10, 7, 11 * SECONDS_PER_DAY - 1), (10, 7));
        assert_eq!(seats_counted_on(10, 7, 11 * SECONDS_PER_DAY), (11, 0));

        let (day, opened) = seats_counted_on(10, 7, noon(9));
        assert_eq!(seats_counted_on(day, opened + 1, noon(10)), (10, 8));
    }

    #[test]
    fn a_full_statistic_stops_at_its_largest_value_and_never_fails_the_trade() {
        let mut stats = StatsData::zeroed();
        stats.orders = u64::MAX;
        stats.fills = u64::MAX;
        stats.volume[2] = u64::MAX - 5;

        stats.count_order();
        assert!(stats.count_fill(2, 150_000, 10_000_000).is_ok());
        assert!(stats.count_fill(2, u64::MAX, u64::MAX).is_ok());

        assert_eq!(stats.orders, u64::MAX);
        assert_eq!(stats.fills, u64::MAX);
        assert_eq!(stats.volume[2], u64::MAX);
        assert_eq!(stats.volume[3], 0, "another market's volume is untouched");
    }

    #[test]
    fn a_fill_adds_its_notional_to_its_own_market_and_counts_once() {
        let mut stats = StatsData::zeroed();
        assert!(stats.count_fill(1, 150_000, 7).is_ok());
        assert_eq!(stats.volume[1], 1_050_000);
        assert_eq!(stats.fills, 1);
        assert!(stats.count_fill(MAX_MARKETS, 1, 1).is_err());
        assert_eq!(stats.fills, 1, "a fill on no market counts nothing");
    }

    fn exchange_with(tokens: [TokenInfo; TOKENS]) -> Exchange {
        Exchange {
            bump: 0,
            admin: Pubkey::new_unique(),
            pending_admin: None,
            gate: Pubkey::new_unique(),
            oracle: Pubkey::new_unique(),
            paused: false,
            max_steps: 1,
            collateral_token: 0,
            tokens,
            perp_markets: 0,
            max_seats_per_day: 1,
            seats_day: 0,
            seats_opened: 0,
            public_custody: 0,
            quote: QuoteGuard::unbound(),
            seat_capacity: 0,
            layout: 0,
            min_seat_deposit: 0,
            pause_changes: 0,
            pause_gap: 0,
            pause_changed_at: 0,
        }
    }

    #[test]
    fn the_exchange_account_keeps_the_size_it_was_deployed_with() {
        assert_eq!(Exchange::INIT_SPACE, 588);
        assert_eq!(8 + Exchange::INIT_SPACE, 596);
    }

    #[test]
    fn the_usdc_guard_keeps_the_offsets_of_the_fields_it_still_reads() {
        let guard = QuoteGuard {
            account: Pubkey::new_unique(),
            feed: 7,
            depeg_bps: 100,
            max_age: 180,
            price: 99_990_000,
            publish_time: 1_000,
            ok_until: 1_180,
            state: QUOTE_HEALTHY,
            ..QuoteGuard::default()
        };
        let mut bytes = Vec::new();
        guard.serialize(&mut bytes).unwrap();
        assert_eq!(bytes.len(), 113);
        assert_eq!(bytes[..32], guard.account.to_bytes());
        assert_eq!(bytes[32..36], 7u32.to_le_bytes());
        assert_eq!(bytes[70..72], 100u16.to_le_bytes());
        assert_eq!(bytes[72..80], 180i64.to_le_bytes());
        assert_eq!(bytes[80..88], 99_990_000i64.to_le_bytes());
        assert_eq!(bytes[96..104], 1_000i64.to_le_bytes());
        assert_eq!(bytes[104..112], 1_180i64.to_le_bytes());
        assert_eq!(bytes[112], QUOTE_HEALTHY);
    }

    #[test]
    fn the_usdc_guard_passes_until_its_observation_ages_out() {
        let bound = QuoteGuard {
            account: Pubkey::new_unique(),
            ok_until: 1_000,
            state: QUOTE_HEALTHY,
            ..QuoteGuard::unbound()
        };
        assert!(bound.passes(1_000));
        assert!(!bound.passes(1_001));
        let rebound = QuoteGuard {
            account: bound.account,
            ..QuoteGuard::unbound()
        };
        assert!(
            !rebound.passes(1),
            "a new source fails closed until it is read"
        );
        assert_eq!(
            QuoteGuard::unbound().passes(1),
            cfg!(feature = "test-oracle"),
            "only a test network's build lets a guard that was never bound pass"
        );
    }

    fn registered(nonce: u64) -> TokenInfo {
        let (authority, bump) =
            Pubkey::find_program_address(&[CUSTODY_SEED, &nonce.to_le_bytes()], &crate::ID);
        let token = TokenInfo {
            mint: Pubkey::new_unique(),
            custody: Pubkey::new_unique(),
            custody_nonce: nonce,
            custody_bump: bump,
        };
        assert_eq!(token.custody_authority().unwrap(), authority);
        token
    }

    #[test]
    fn a_payout_into_any_registered_custody_is_refused() {
        let collateral = registered(7);
        let spot = registered(u64::MAX);
        let mut tokens = [TokenInfo::default(); TOKENS];
        tokens[0] = collateral;
        tokens[2] = spot;
        let exchange = exchange_with(tokens);

        for custody in [collateral.custody, spot.custody] {
            let refused = exchange.require_not_custody(&custody).unwrap_err();
            assert_eq!(refused, error!(OrderbookError::PayoutIntoCustody));
        }
        assert!(exchange.require_not_custody(&Pubkey::new_unique()).is_ok());
        assert!(
            exchange.require_not_custody(&Pubkey::default()).is_ok(),
            "an unregistered slot names no custody"
        );
    }

    fn kept_with(mint: Pubkey, nonce: u64) -> TokenInfo {
        let (authority, bump) =
            Pubkey::find_program_address(&[CUSTODY_SEED, &nonce.to_le_bytes()], &crate::ID);
        TokenInfo {
            mint,
            custody: crate::custody::associated_token_address(&authority, &mint),
            custody_nonce: nonce,
            custody_bump: bump,
        }
    }

    #[test]
    fn the_collateral_mint_under_another_custody_nonce_is_refused_at_registration_and_in_transfers()
    {
        let mint = Pubkey::new_unique();
        let collateral = kept_with(mint, 7);
        let same_custody = kept_with(mint, 7);
        let other_custody = kept_with(mint, 8);
        assert_ne!(collateral.custody, other_custody.custody);
        let mut tokens = [TokenInfo::default(); TOKENS];
        tokens[0] = collateral;
        let exchange = exchange_with(tokens);

        assert_eq!(
            exchange
                .require_one_custody_per_mint(&other_custody)
                .unwrap_err(),
            error!(OrderbookError::WrongCustody)
        );
        assert!(exchange.require_one_custody_per_mint(&same_custody).is_ok());
        assert!(exchange
            .require_one_custody_per_mint(&registered(9))
            .is_ok());

        tokens[1] = same_custody;
        tokens[2] = other_custody;
        tokens[3] = registered(9);
        let exchange = exchange_with(tokens);
        assert!(exchange.require_collateral_custody(0).is_ok());
        assert!(exchange.require_collateral_custody(1).is_ok());
        for index in [2, 3] {
            assert_eq!(
                exchange.require_collateral_custody(index).unwrap_err(),
                error!(OrderbookError::WrongCustody),
                "token {index} is kept in another custody account"
            );
        }
    }

    fn serialized(exchange: &Exchange) -> Vec<u8> {
        let mut bytes = Vec::new();
        exchange.try_serialize(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn the_capacity_layout_and_minimum_sit_in_the_last_32_bytes_with_the_rest_reserved() {
        for (pending_admin, length) in [(Some(Pubkey::new_unique()), 596), (None, 564)] {
            let exchange = Exchange {
                seat_capacity: 8_192,
                layout: LAYOUT_V2,
                min_seat_deposit: 10_000_000,
                pending_admin,
                ..exchange_with([TokenInfo::default(); TOKENS])
            };
            let bytes = serialized(&exchange);
            assert_eq!(bytes.len(), length, "a nominee takes 32 bytes more");
            let tail = &bytes[bytes.len() - 32..];
            assert_eq!(tail[..4], 8_192u32.to_le_bytes());
            assert_eq!(tail[4..8], *b"NWX2");
            assert_eq!(tail[8..16], 10_000_000u64.to_le_bytes());
            assert_eq!(tail[16..], [0; 16]);
        }
    }

    #[test]
    fn a_ledger_length_is_whole_seats_from_the_creation_size_to_the_account_limit() {
        assert_eq!(ledger_seats(622_640), Some(MIN_SEATS));
        assert_eq!(ledger_seats(2_490_416), Some(8_192));
        assert_eq!(ledger_seats(3_735_600), Some(12_288));
        assert_eq!(ledger_seats(ledger_len(MAX_SEATS)), Some(MAX_SEATS));
        assert!(ledger_len(MAX_SEATS) <= MAX_ACCOUNT_LEN);
        for refused in [
            0,
            LEDGER_PREFIX,
            ledger_len(MIN_SEATS - 1),
            ledger_len(MIN_SEATS) - 1,
            ledger_len(MIN_SEATS) + 1,
            ledger_len(MIN_SEATS) + SEAT_LEN - 1,
            ledger_len(MAX_SEATS) + 1,
            ledger_len(MAX_SEATS + 1),
            MAX_ACCOUNT_LEN,
        ] {
            assert_eq!(ledger_seats(refused), None, "{refused}");
        }
    }

    #[test]
    fn each_nonce_names_its_own_custody_authority_and_the_recorded_seeds_derive_it() {
        let first = registered(1);
        let second = registered(2);
        assert_ne!(
            first.custody_authority().unwrap(),
            second.custody_authority().unwrap()
        );
        let wrong_bump = TokenInfo {
            custody_bump: first.custody_bump.wrapping_sub(1),
            ..first
        };
        assert_ne!(
            wrong_bump.custody_authority().ok(),
            first.custody_authority().ok()
        );
    }
}

/// What the admin may change after the exchange exists. The collateral token
/// is not among it: changing it would pay collateral balances and collateral
/// fees out of another mint's custody.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct ExchangeUpdate {
    pub gate: Pubkey,
    pub oracle: Pubkey,
    pub max_steps: u8,
    pub max_seats_per_day: u32,
    pub min_seat_deposit: u64,
}

impl ExchangeUpdate {
    pub fn apply_to(self, exchange: &mut Exchange) -> Result<()> {
        require!(
            self.max_steps > 0 && self.max_steps <= MAX_STEPS_LIMIT,
            OrderbookError::InvalidSettings
        );
        exchange.gate = self.gate;
        exchange.oracle = self.oracle;
        exchange.max_steps = self.max_steps;
        exchange.max_seats_per_day = self.max_seats_per_day;
        exchange.min_seat_deposit = self.min_seat_deposit;
        Ok(())
    }
}

/// What the exchange is created with.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct ExchangeSettings {
    pub gate: Pubkey,
    pub oracle: Pubkey,
    pub max_steps: u8,
    pub collateral_token: u8,
    pub max_seats_per_day: u32,
    pub min_seat_deposit: u64,
}

impl ExchangeSettings {
    pub fn apply_to(self, exchange: &mut Exchange) -> Result<()> {
        require!(
            usize::from(self.collateral_token) < TOKENS,
            OrderbookError::InvalidSettings
        );
        exchange.collateral_token = self.collateral_token;
        ExchangeUpdate {
            gate: self.gate,
            oracle: self.oracle,
            max_steps: self.max_steps,
            max_seats_per_day: self.max_seats_per_day,
            min_seat_deposit: self.min_seat_deposit,
        }
        .apply_to(exchange)
    }
}
