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
mod claim_book;
mod claims;
mod error;
mod exits;
mod funding;
mod funding_clock;
mod funding_rate;
mod inbox;
mod isolated;
mod journal;
mod liquidation;
mod loss;
mod margin;
mod math;
mod meter;
mod migration;
mod orders;
mod overflow;
mod pool;
mod price;
mod risk_page;
mod seats;
mod session;
mod shared_fill;
mod sizing;
mod snapshot;
mod state;
mod trigger_heap;
mod triggers;
mod vault;
mod vault_account;
mod wind_down;

pub use claim_book::{
    claim_book_len, AddPlan, ClaimBook, ClaimBookRefusal, TakePlan, CLAIM_BOOK_HEADER_LEN,
    CLAIM_BOOK_MAX_ENTRIES, CLAIM_CREATE_ENTRIES, CLAIM_ENTRY_LEN, CLAIM_GROW_ENTRIES,
};
pub use claims::order_may_claim;
pub use error::{EngineError, EngineResult};
pub use exits::FIRED_ORDER_FILLS;
pub use exits::{
    attach_exits, audit_heap_range, check_attached, check_attached_specs, exit_body_of, AttachPlan,
    AttachedExit, Parents, COMPANIONS_PER_PASS, EXIT_LIMIT, ORDER_FLAG_ATTACHED, RECORD_GUARANTEED,
    RECORD_PARENT_DONE, RECORD_PARENT_PRICE,
};
pub use exits::{
    audit_exits, cancel_exit, check_specs, fire_exits, handle_from_stored, reap_exits, set_exits,
    stored_handle, ExitIdle, ExitPass, ExitRecord, ExitSpec, EXITS_PER_CALL, EXITS_PER_POSITION,
    EXIT_SPEC_LEN, EXIT_STOP_LOSS, EXIT_TAKE_PROFIT, FIRED_ORDER_STEPS, MAX_LIST, PROMOTE_PER_PASS,
    RECORD_BELOW, RECORD_BLOCKED, RECORD_PLACE, RECORD_UNFILLABLE, RECORD_WHOLE, SPEC_WHOLE,
    STALE_POPS_PER_PASS, SUBTYPE_EXIT, SUBTYPE_PLACE,
};
pub use exits::{
    cancel_exits, exit_views, lay_exit_views, replace_exit, ExitView, ExitViews, EXITS_LISTED,
    EXIT_VIEW_ARMED, EXIT_VIEW_BELOW, EXIT_VIEW_BLOCKED, EXIT_VIEW_LEN, EXIT_VIEW_PARENT_DONE,
    EXIT_VIEW_RETRY, EXIT_VIEW_UNFILLABLE, EXIT_VIEW_WAITING, EXIT_VIEW_WHOLE,
};
pub use exits::{
    fire_journal_entries, CHORES_PER_PASS, FIRED_ORDER_PASSES, FIRED_ORDER_REMOVALS, HOLDS_PER_STEP,
};
pub use funding::update_funding;
pub use funding_clock::{
    apply_steps, change_session, check_rate_settings, check_settings_change, holds_house_position,
    house_lots, house_moved, may_close, saw_last_pause_change, session_trading, settle_clock,
    start_clock, step_units, stop_clock, touch_clock, FundingClock, HouseSeat, PauseRecord,
    StepInputs, ASSET_INDEX, CLOCK_IDLE, CLOCK_RUNNING, HOUSE_OWNER_PREFIX, MULT_PPM_MAX,
    STEP_DENOMINATOR,
};
pub use funding_rate::{
    funding_rate_micro_bp, hourly_index_step, hourly_rate_micro_bp, FundingRateParams,
    FUNDING_MICRO, FUNDING_STEPS_PER_PERIOD,
};
pub use inbox::{
    CreditBatch, CreditContext, CreditStep, Cursor, Decision, Inbox, InboxRecord, InboxRefusal,
    InboxView, ParkReason, SeatLookup, CURSOR_LEN, FINAL_SECONDS, INBOX_CAPACITY, INBOX_LEN,
    INBOX_RECORD_LEN, MAX_CREDITS_PER_CALL,
};
pub use isolated::{
    isolating_may_claim, move_isolated, order_needs_isolated_margin, set_margin_mode,
};
pub use journal::{
    Journal, JournalEntry, LIQUIDATION_JOURNAL_ENTRIES, PLACE_JOURNAL_EXTRA_ENTRIES,
};
pub use liquidation::{
    liquidate, liquidate_accounts, liquidate_range, AccountsOutcome, AccountsRequest,
    LiquidationOutcome, LiquidationRequest, LiquidationStatus, RangeOutcome, RangeRequest,
    SeatWork,
};
pub use loss::PlannedGaps;
pub use loss::{
    cover_shortfall_range_with, cover_shortfall_with, group_room, liquidate_accounts_metered,
    liquidate_range_metered, liquidate_range_with, liquidate_with, principal_after_deposit,
    principal_after_withdrawal, principal_of, set_principal, spent_by_group, withdraw_held,
    CoverTally, Hold, LossRules, LossTally, ProfitWait, NO_GROUP, PRINCIPAL_HIGH_AT,
    PRINCIPAL_LOW_AT,
};
pub use loss::{set_wait_bits, wait_bits_of, wait_scope, GroupWaits, RowWait, WaitScope};
pub use loss::{settlement_debt_marks, DebtMarks};
pub use margin::MarketRisk;
pub use meter::{
    apply_sweep, page_markets, scan_shortfall, Meter, Scan, BOOKED_CEILING, LAST_STAGE,
    MAX_CUSTODY_CAP, METER_BODY_LEN, RECAP_HEADROOM, SCAN_SEATS_PER_CALL,
};
pub use migration::{
    clear_triggers, heap_entries_needed, homed_seats, meter_at_switch, require_convertible,
    require_no_trigger, require_stats_carried, Census, Counters, FundingIndices, Migration,
    OpenInterest, Switch, CENSUS_LEN, CLEAR_SEATS_PER_CALL, COUNT_SEATS_PER_CALL, MIGRATION_LEN,
    POOL_PAGES_ALL, RISK_PAGES_ALL, STEPS_ALL, STEP_CURSOR, STEP_METER, STEP_ROOT4, STEP_SIDECAR,
    STEP_STATS4,
};
pub use orders::place_journal_entries;
pub use orders::{
    cancel_all, cancel_order, place_order, place_order_under, receipt, Fill, Fills,
    MinimumNotional, NewOrder, OrderType, PlaceOutcome, PlaceStatus, Trading, ROLE_MAKER,
    ROLE_TAKER,
};
pub use orders::{place_order_within, SKIPS_PER_STEP};
pub use orders::{FILL_UNITS, HOLD_UNITS, REMOVAL_UNITS, SKIP_UNITS, STEP_UNITS, WALK_UNITS};
pub use overflow::{
    exit_slots_of, home_page, release_listing, BodyUndo, Overflow, OverflowStore, Wide, HOME_PAGES,
    MAX_POSITIONS, NO_OVERFLOW, OVERFLOW_SLOTS, OVERFLOW_UNDO_ENTRIES, SIDECAR_ROW_LEN,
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
pub use risk_page::OWING_LAPSE;
pub use risk_page::{
    each_risk_row, has_market, init_page as init_risk_page, market_bit,
    page_header as risk_page_header, read_risk_rows, risk_location, risk_pages_of, row as risk_row,
    write_row as write_risk_row, RiskPageHeader, RiskRow, RiskTable, RISK_MARKETS, RISK_PAGES,
    RISK_PAGE_SIZE, RISK_ROWS_PER_PAGE, RISK_ROW_SIZE,
};
pub use risk_page::{each_row_wait, PageStamp};
pub use seats::close_seat_pooled;
pub use seats::{
    close_seat, close_seat_listing, collect_fees, cover_shortfall, cover_shortfall_range, deposit,
    move_fees_to_insurance, open_reserved_seat, push_new_seats, reconcile_shortfall,
    reconcile_shortfall_named, release_empty_seats, release_empty_seats_listing, release_if_empty,
    release_if_empty_listing, reset_seat_epoch, resume_market, set_market_access,
    set_next_market_access, set_seat_access, take_seat, withdraw, Asset, Env, SeatAccess, Sha256,
};
pub use session::{
    answer, effective_session, funding_stale, guarded_initial_margin, initial_margin_bps, mark_age,
    reduces_without_flip, unwind_fill_allowed, Answer, MarketState, PriceFields, Purpose,
    ReopenPath, ReopenRequest, Row, Session, SessionFields, SessionRefusal, Special,
    CLOSED_VALUATION_MAX, FUNDING_GRACE, PURPOSE_TABLE, SESSION_CLOSED, SESSION_OPEN,
    SESSION_REOPENING,
};
pub use shared_fill::{
    max_fill_interval, place_shared_order, shared_clip, shared_fill_passes, FillInterval,
    SharedFillState, SharedLimits,
};
pub use sizing::{
    check_group_change, check_margin_change, group_losses, group_of, margin_deficit, Exposure,
    SizingSettings, GROUPS, MAX_KEEPER_STEPS, MIN_GAP_BPS, UNPLACED_CAP,
};
pub use snapshot::{
    clear_trigger_status, snapshot_seat, write_trigger_status, BucketCashBlock, OrderView,
    OverflowPositionBlock, SeatSnapshot, TriggerStatusBlock, BUCKET_CASH_AT, BUCKET_CASH_TAG,
    OVERFLOW_POSITION_TAG, SNAPSHOT_LAYOUT_IDENTITY, SNAPSHOT_LAYOUT_SLOTS, TRIGGER_STATUS_ARMED,
    TRIGGER_STATUS_BLOCKED_BY_RESTING_ORDERS, TRIGGER_STATUS_GONE, TRIGGER_STATUS_TAG,
    TRIGGER_STATUS_UNFILLABLE,
};
pub use state::*;
pub use trigger_heap::{HeapAudited, HeapReader, AUDIT_RANGE_MAX, PLACES_PER_SEAT};
pub use trigger_heap::{
    HeapEntry, HeapOwner, HeapRegion, TriggerHeap, HEAP_BYTES_PER_CAP, HEAP_ENTRY_SIZE,
    HEAP_HEADER_SIZE, HEAP_REGIONS, TIE_NEW_BASE,
};
pub use triggers::*;
pub use vault::{
    Vault, VaultHolder, VaultMode, VaultOutcome, VaultRefusal, VaultSeal, VAULT_HOLDERS,
    VAULT_SHARE_MAX,
};
pub use vault_account::{
    mode_byte, next_cutoff, open_vault_seats, vault_error, VaultClose, VaultEntry, VaultLimits,
    VaultState, VAULT_ALLOWED, VAULT_BOOT_EQUITY_MAX, VAULT_CAP_MAX, VAULT_ENTRY_LEN,
    VAULT_EPOCH_MIN, VAULT_MARK_AGE_MAX, VAULT_MODE_ALLOWLIST, VAULT_MODE_CLOSED, VAULT_MODE_OPEN,
    VAULT_STATE_LEN, VAULT_WINDOW_MAX,
};
pub use wind_down::{
    settle_wound_down, start_wind_down, wound_down_value, DeadFeed, Starter, WindDown,
    WindDownSettlement,
};
