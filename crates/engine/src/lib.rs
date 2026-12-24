//! Matching and risk engine for the NoirWire order book: spot and perpetual markets.
//!
//! The rules it enforces are in `docs/RULES.md`; section numbers in the doc comments
//! refer to that file. The engine has no I/O, no heap, no clock, no floating point and
//! no recursion. Every arithmetic step is checked, and a refused call changes nothing.

#![no_std]
#![forbid(unsafe_code)]
#![deny(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod book;
mod bytes;
mod error;
mod exits;
mod funding;
mod funding_rate;
mod inbox;
mod journal;
mod liquidation;
mod margin;
mod math;
mod orders;
mod overflow;
mod pool;
mod price;
mod risk_page;
mod seats;
mod session;
mod shared_fill;
mod snapshot;
mod state;
mod trigger_heap;
mod triggers;
mod vault;

pub use error::{EngineError, EngineResult};
pub use exits::{
    audit_exits, cancel_exit, check_specs, fire_exits, handle_from_stored, reap_exits, set_exits,
    stored_handle, ExitIdle, ExitPass, ExitRecord, ExitSpec, EXITS_PER_CALL, EXITS_PER_POSITION,
    EXIT_SPEC_LEN, EXIT_STOP_LOSS, EXIT_TAKE_PROFIT, FIRED_ORDER_SKIPS, FIRED_ORDER_STEPS,
    MAX_LIST, PROMOTE_PER_PASS, RECORD_BELOW, RECORD_BLOCKED, RECORD_UNFILLABLE, RECORD_WHOLE,
    SPEC_WHOLE, STALE_POPS_PER_PASS, SUBTYPE_EXIT,
};
pub use funding::update_funding;
pub use funding_rate::{
    funding_rate_micro_bp, hourly_index_step, hourly_rate_micro_bp, FundingRateParams,
    FUNDING_MICRO, FUNDING_STEPS_PER_PERIOD,
};
pub use inbox::{
    CreditBatch, CreditContext, CreditStep, Cursor, Decision, Inbox, InboxRecord, InboxRefusal,
    InboxView, ParkReason, SeatLookup, CURSOR_LEN, FINAL_SECONDS, INBOX_CAPACITY, INBOX_LEN,
    INBOX_RECORD_LEN, MAX_CREDITS_PER_CALL,
};
pub use journal::{
    Journal, JournalEntry, LIQUIDATION_JOURNAL_ENTRIES, PLACE_JOURNAL_EXTRA_ENTRIES,
};
pub use liquidation::{
    liquidate, liquidate_range, LiquidationOutcome, LiquidationRequest, LiquidationStatus,
    RangeOutcome, RangeRequest,
};
pub use margin::MarketRisk;
pub use orders::{
    cancel_all, cancel_order, place_order, place_order_under, receipt, Fill, Fills,
    MinimumNotional, NewOrder, OrderType, PlaceOutcome, PlaceStatus, Trading, ROLE_MAKER,
    ROLE_TAKER,
};
pub use overflow::{
    exit_slots_of, home_page, BodyUndo, Overflow, OverflowStore, Wide, HOME_PAGES, MAX_POSITIONS,
    NO_OVERFLOW, OVERFLOW_SLOTS, OVERFLOW_UNDO_ENTRIES, SIDECAR_ROW_LEN,
};
pub use pool::{
    ExitHandle, ExitKind, Handle, Pool, PoolHeader, PoolKind, PoolSlot, PositionHandle,
    PositionKind, SlotHeader, POOL_BODY_SIZE, POOL_HEADER_SIZE, POOL_KIND_EXIT, POOL_KIND_POSITION,
    POOL_SLOT_HEADER_SIZE, POOL_SLOT_SIZE, SLOT_FREE, SLOT_FROM_RESERVE, SLOT_LIVE, SLOT_UNUSED,
};
pub use price::{
    check_quote, observed_mark, price_scale, publish_price, reset_price, sync_source, Observation,
    QuoteRules, QuoteVerdict, MAX_PRICE_SCALE,
};
pub use risk_page::{
    has_market, init_page as init_risk_page, market_bit, page_header as risk_page_header,
    read_risk_rows, risk_location, risk_pages_of, row as risk_row, write_row as write_risk_row,
    RiskPageHeader, RiskRow, RiskTable, RISK_MARKETS, RISK_PAGES, RISK_PAGE_SIZE,
    RISK_ROWS_PER_PAGE, RISK_ROW_SIZE,
};
pub use seats::{
    close_seat, close_seat_listing, collect_fees, cover_shortfall, cover_shortfall_range, deposit,
    move_fees_to_insurance, open_reserved_seat, push_new_seats, reconcile_shortfall,
    reconcile_shortfall_named, release_empty_seats, release_if_empty, release_if_empty_listing,
    reset_seat_epoch, resume_market, set_market_access, set_next_market_access, set_seat_access,
    take_seat, withdraw, Asset, Env, SeatAccess, Sha256,
};
pub use session::{
    answer, effective_session, funding_stale, guarded_initial_margin, initial_margin_bps, mark_age,
    reduces_without_flip, unwind_fill_allowed, Answer, MarketState, PriceFields, Purpose,
    ReopenPath, ReopenRequest, Row, Session, SessionFields, SessionRefusal, Special,
    CLOSED_VALUATION_MAX, FUNDING_GRACE, PURPOSE_TABLE, SESSION_CLOSED, SESSION_OPEN,
    SESSION_REOPENING,
};
pub use shared_fill::{
    max_fill_interval, shared_clip, shared_fill_passes, FillInterval, SharedFillState,
};
pub use snapshot::{
    clear_trigger_status, snapshot_seat, write_trigger_status, OrderView, OverflowPositionBlock,
    SeatSnapshot, TriggerStatusBlock, OVERFLOW_POSITION_TAG, SNAPSHOT_LAYOUT_IDENTITY,
    SNAPSHOT_LAYOUT_SLOTS, TRIGGER_STATUS_ARMED, TRIGGER_STATUS_BLOCKED_BY_RESTING_ORDERS,
    TRIGGER_STATUS_GONE, TRIGGER_STATUS_TAG, TRIGGER_STATUS_UNFILLABLE,
};
pub use state::*;
pub use trigger_heap::{
    HeapEntry, HeapOwner, HeapRegion, TriggerHeap, HEAP_BYTES_PER_CAP, HEAP_ENTRY_SIZE,
    HEAP_HEADER_SIZE, HEAP_REGIONS, TIE_NEW_BASE,
};
pub use triggers::*;
pub use vault::{
    Vault, VaultHolder, VaultMode, VaultOutcome, VaultRefusal, VaultSeal, VAULT_HOLDERS,
    VAULT_SHARE_MAX,
};
