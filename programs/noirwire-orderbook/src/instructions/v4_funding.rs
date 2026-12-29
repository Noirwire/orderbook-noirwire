//! The next layout's funding. A perp market with no extension runs the current funding
//! rule, as before. `attach_market_ext_v4` gives a perp market an extension that holds
//! its funding clock (`noirwire_orderbook_engine::settle_clock`) and its session; while
//! the root record's `NEW_FUNDING` bit is set, the clock charges the market instead of the
//! current rule. Every call that moves the market's funding, its mark, a setting the
//! clock reads or a position on it names the extension and settles the clock first
//! (`settle_market`), so each step is written with the inputs in force at its end and
//! paid by whoever held when it ended. Anyone may call `update_funding_v4` at any time,
//! any number of times: it writes the steps that have ended, which changes when a step is
//! written and never what. The extension is public, so anyone reads the market's funding
//! index, its last step's end and the rate that step charged from it.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use bytemuck::{Pod, Zeroable};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::{
    check_rate_settings, check_settings_change, has_market, house_lots, house_moved, market_bit,
    start_clock, BookHeader, FundingClock, FundingRateParams, HouseSeat, MarketParams,
    OverflowStore, PauseRecord, Price, RiskRow, Seat, StepInputs, WindDown, KIND_PERP,
    STATUS_PAUSED,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::funding::{apply_funding, require_schedulable, schedule_task, Schedule};
use crate::instructions::v4_sessions::stored_row;
use crate::instructions::v4_sizing::check_group_move;
use crate::layout::require_gate;
use crate::loader::{finalize_whole, load, load_mut, load_next_ledger, Scope};
use crate::market::MarketAccounts;
use crate::pool::{named_pool, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    BookData, Exchange, MarketData, PriceData, RollupAccount, BOOK_SEED, EXCHANGE_SEED, HEADER_LEN,
    LEDGER_SEED, MARKET_SEED, PRICE_SEED,
};
use crate::v4::{
    create_account, refresh_row, Root4Data, NEW_FUNDING, RISK_SEED, ROOT4_SEED, SESSIONS,
};

/// The seed of a market's extension, with the market id after it.
pub const MARKET_EXT_SEED: &[u8] = b"market-ext";

/// A perp market's extension, `["market-ext", id]`, 256 bytes with its header: the
/// market's asset class, the settings of its funding rate but the cap, which is the
/// market's own `funding_cap_bps`, the funding index as of the last call that moved it,
/// the funding clock with the session, the record of a wind-down, and the rise of
/// maintenance announced with the market's last pause change (`v4_settings`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct MarketExtData {
    /// Byte 16: 0 crypto, 1 stock, 2 index, 3 metal. Only a stock or metal market closes.
    pub asset_class: u8,
    pub reserved_head: [u8; 3],
    /// Byte 20: `I`, the base rate, in micro-basis-points per eight hours.
    pub base_micro_bp: u32,
    /// Byte 24: `S_max`, the largest imbalance term, in micro-basis-points per eight hours.
    pub skew_max_micro_bp: u32,
    /// Byte 28: `m`, the multiplier, in parts per million.
    pub mult_ppm: u32,
    /// Byte 32: the users' net position, in quote atoms, at which the imbalance saturates.
    pub scale_atoms: u64,
    /// Byte 40: the book's funding index after the last call that settled the clock.
    pub funding_index: i64,
    /// Byte 48: the funding clock. Its step in progress ends at byte 48, the last step
    /// written ended at byte 64, the rate it charged is at byte 72, the session at byte
    /// 109 and the exchange's pause changes it last saw at byte 112.
    pub clock: FundingClock,
    /// Byte 120: the settlement price, zero while the market is not wound down, then at
    /// byte 128 the short lots not yet settled (`v4_wind_down`).
    pub wind_down: WindDown,
    /// Byte 136: when the rise of maintenance in `margin_rise_bps` was announced, 0 when
    /// none is.
    pub margin_rise_at: i64,
    /// Byte 144: when the market's status last entered or left PAUSED, 0 before the first.
    pub pause_changed_at: i64,
    /// Byte 152: the maintenance margin announced, in basis points, 0 when none is.
    pub margin_rise_bps: u16,
    pub reserved: [u8; 102],
}

impl RollupAccount for MarketExtData {
    const TAG: [u8; 8] = *b"nwmktext";
    const SEED: &'static [u8] = MARKET_EXT_SEED;
}

const _: () = assert!(MarketExtData::LEN == 256);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(MarketExtData, clock) == 48);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(MarketExtData, wind_down) == 120);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(MarketExtData, margin_rise_at) == 136);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(MarketExtData, pause_changed_at) == 144);
const _: () = assert!(HEADER_LEN + core::mem::offset_of!(MarketExtData, margin_rise_bps) == 152);

impl MarketExtData {
    /// Refuses with `WindDownState` once the market is wound down, so no call moves its
    /// mark, its source, its status, its session or a setting after the start.
    pub(crate) fn require_not_wound_down(&self) -> Result<()> {
        require!(self.wind_down.price == 0, OrderbookError::WindDownState);
        Ok(())
    }

    /// What a step of this market reads, from its settings, its mark and the exchange's
    /// pause as `call` read it.
    pub(crate) fn inputs(
        &self,
        params: &MarketParams,
        price: &Price,
        call: ClockCall,
    ) -> StepInputs {
        StepInputs::of(
            params,
            price,
            call.exchange_paused,
            call.pauses,
            self.base_micro_bp,
            self.skew_max_micro_bp,
            self.scale_atoms,
            self.mult_ppm,
        )
    }
}

/// The settings of a market's extension: given at the attach, and changed only by
/// `update_market_ext_v4`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketExtSettings {
    pub asset_class: u8,
    pub base_micro_bp: u32,
    pub skew_max_micro_bp: u32,
    pub scale_atoms: u64,
    pub mult_ppm: u32,
}

impl MarketExtSettings {
    /// The rate these settings give a market whose cap is `params.funding_cap_bps`.
    fn rate(&self, params: &MarketParams) -> FundingRateParams {
        FundingRateParams {
            base_micro_bp: self.base_micro_bp,
            skew_max_micro_bp: self.skew_max_micro_bp,
            scale_atoms: self.scale_atoms,
            mult_ppm: self.mult_ppm,
            cap_bps: params.funding_cap_bps,
        }
    }
}

/// Refuses with `FundingSettingsInvalid` settings for the market with `params` that name an
/// unknown asset class or a zero scale, a multiplier above one, or a base rate or an
/// imbalance part above the market's cap.
pub(crate) fn check_ext_settings(
    settings: &MarketExtSettings,
    params: &MarketParams,
) -> Result<()> {
    check_rate_settings(settings.asset_class, &settings.rate(params)).map_err(engine)
}

/// The extension a call on `market_id` names in `account`: none while the root record
/// lists none for the market, and then `account`, which must be writable; the loader
/// checks it is the market's own. `MarketExtMissing` when the market has one and the call
/// does not name it, so no call can move the mark, the funding or a position of a market
/// with a clock past it.
pub(crate) fn named_ext<'a, 'info>(
    root: &Root4Data,
    account: Option<&'a AccountInfo<'info>>,
    market_id: u8,
) -> Result<Option<&'a AccountInfo<'info>>> {
    if !has_market(root.market_ext_mask, market_id) {
        return Ok(None);
    }
    let account = account
        .filter(|account| account.is_writable)
        .ok_or(OrderbookError::MarketExtMissing)?;
    Ok(Some(account))
}

/// Records `now` in the extension of `market_id` as the market's last pause change when
/// its status went from `status.0` to `status.1` into or out of PAUSED and the root record
/// lists an extension for it, which the call names writable as `named_ext` requires. A
/// rise of maintenance lands only a full day after it (`v4_settings::margin_rise`).
pub(crate) fn record_market_pause(
    root4: &AccountInfo,
    market_ext: &AccountInfo,
    market_id: u8,
    status: (u8, u8),
    now: i64,
) -> Result<()> {
    if (status.0 == STATUS_PAUSED) == (status.1 == STATUS_PAUSED) {
        return Ok(());
    }
    let root = load::<Root4Data>(root4, Scope::Global)?;
    if let Some(ext) = named_ext(&root, Some(market_ext), market_id)? {
        load_mut::<MarketExtData>(ext, Scope::Market(market_id))?.pause_changed_at = now;
    }
    Ok(())
}

/// `named_ext` for a call that moves the market's mark, its source, its status or a
/// setting: `WindDownState` once the market is wound down
/// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.9). A market with no
/// extension cannot be wound down.
pub(crate) fn named_ext_unless_wound_down<'a, 'info>(
    root: &Root4Data,
    account: Option<&'a AccountInfo<'info>>,
    market_id: u8,
) -> Result<Option<&'a AccountInfo<'info>>> {
    let ext = named_ext(root, account, market_id)?;
    if let Some(ext) = ext {
        load::<MarketExtData>(ext, Scope::Market(market_id))?.require_not_wound_down()?;
    }
    Ok(ext)
}

/// How a call moves a market's funding clock: at `now`, under the new rule or not, and on
/// an exchange paused or not, with the pause changes it recorded.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClockCall {
    pub now: i64,
    pub rule_on: bool,
    pub exchange_paused: bool,
    pub pauses: PauseRecord,
}

impl ClockCall {
    pub(crate) fn of(root: &Root4Data, exchange: &Exchange, now: i64) -> ClockCall {
        ClockCall {
            now,
            rule_on: root.require_open(NEW_FUNDING).is_ok(),
            exchange_paused: exchange.paused,
            pauses: exchange.pause_record(),
        }
    }
}

/// Brings the clock of `market_id`'s extension up to the call's time with the inputs in
/// force before the call changes any, and publishes the book's funding index on the
/// extension. While `NEW_FUNDING` is clear the clock stops instead and charges nothing.
pub(crate) fn settle_ext(
    ext_account: &AccountInfo,
    call: ClockCall,
    market_id: u8,
    params: &MarketParams,
    price: &Price,
    book: &mut BookHeader,
) -> Result<()> {
    move_ext(ext_account, call, market_id, params, price, book, 0)
}

/// `settle_ext`, then the house seats' net position moves by `house_lots`.
fn move_ext(
    ext_account: &AccountInfo,
    call: ClockCall,
    market_id: u8,
    params: &MarketParams,
    price: &Price,
    book: &mut BookHeader,
    house_lots: i64,
) -> Result<()> {
    let mut ext = load_mut::<MarketExtData>(ext_account, Scope::Market(market_id))?;
    let inputs = ext.inputs(params, price, call);
    house_moved(
        &mut ext.clock,
        book,
        &inputs,
        call.now,
        call.rule_on,
        house_lots,
    )
    .map_err(engine)?;
    ext.funding_index = book.funding_index;
    Ok(())
}

/// Settles the funding clock of `market_id`, loaded in `loaded`, at `now`, before the call
/// changes a position, the mark or a setting the clock reads, so whoever holds a position
/// when a step ends pays that step. `market_ext` is the account the call names in the
/// extension's place: it is loaded only when the root record lists an extension for the
/// market, and must then be the market's own and writable (`MarketExtMissing`), with the
/// book writable too (`ConstraintMut`). A market with no extension is left as it was.
pub(crate) fn settle_market(
    root4: &AccountInfo,
    market_ext: &AccountInfo,
    exchange: &Exchange,
    book: &AccountInfo,
    market_id: u8,
    loaded: &mut MarketAccounts,
    now: i64,
) -> Result<()> {
    if clock_moved(root4, market_ext, exchange, market_id, loaded, now, 0)? {
        require!(
            book.is_writable,
            anchor_lang::error::ErrorCode::ConstraintMut
        );
    }
    Ok(())
}

/// The root record's house seat's base on one market before a call's engine work
/// (`house_lots`). Every call that can move a position on the market reads it before and
/// after the engine and moves the clock by the difference (`moved`, then `move_house`), so
/// each fill, take, liquidation and takeover of the house seat counts, whatever made it.
pub(crate) struct HouseCount {
    house: HouseSeat,
    market_id: u8,
    before: i64,
}

impl HouseCount {
    pub(crate) fn before(
        root4: &AccountInfo,
        seats: &[Seat],
        overflow: Option<&OverflowStore<'_>>,
        market_id: u8,
    ) -> Result<Self> {
        let house = load::<Root4Data>(root4, Scope::Global)?.house();
        let before = house_lots(seats, overflow, house, market_id).map_err(engine)?;
        Ok(Self {
            house,
            market_id,
            before,
        })
    }

    /// How far the call moved the house seat's base on the market.
    pub(crate) fn moved(
        &self,
        seats: &[Seat],
        overflow: Option<&OverflowStore<'_>>,
    ) -> Result<i64> {
        let after = house_lots(seats, overflow, self.house, self.market_id).map_err(engine)?;
        after
            .checked_sub(self.before)
            .ok_or_else(|| error!(OrderbookError::MathOverflow))
    }
}

/// After `settle_market` at `now` in the same call: the call moved the house seat's
/// position on `market_id` by `house_lots` (`HouseCount::moved`), and the clock takes it
/// from `now` on.
pub(crate) fn move_house(
    root4: &AccountInfo,
    market_ext: &AccountInfo,
    exchange: &Exchange,
    market_id: u8,
    loaded: &mut MarketAccounts,
    now: i64,
    house_lots: i64,
) -> Result<()> {
    if house_lots != 0 {
        clock_moved(
            root4, market_ext, exchange, market_id, loaded, now, house_lots,
        )?;
    }
    Ok(())
}

/// `settle_market` and `move_house`: whether the market has an extension.
fn clock_moved(
    root4: &AccountInfo,
    market_ext: &AccountInfo,
    exchange: &Exchange,
    market_id: u8,
    loaded: &mut MarketAccounts,
    now: i64,
    house_lots: i64,
) -> Result<bool> {
    let root = load::<Root4Data>(root4, Scope::Global)?;
    let Some(ext) = named_ext(&root, Some(market_ext), market_id)? else {
        return Ok(false);
    };
    let market = loaded.as_engine();
    move_ext(
        ext,
        ClockCall::of(&root, exchange, now),
        market_id,
        market.params,
        market.price,
        market.book,
        house_lots,
    )?;
    Ok(true)
}

/// `settle_market` for an admin call that loads the market's accounts itself: for a market
/// with an extension they are loaded, settled and let go; a market without one is not
/// loaded at all, so its call may name the book read-only. A market with an extension
/// whose call does not name it writable is `MarketExtMissing` before anything is loaded,
/// and a wound-down market is `WindDownState`: every caller changes the market's mark, its
/// source, its status or a setting. Returns the time.
pub(crate) fn settle_named(
    root4: &AccountInfo,
    market_ext: &AccountInfo,
    exchange: &Exchange,
    market: &AccountInfo,
    book: &AccountInfo,
    price_feed: &AccountInfo,
    market_id: u8,
) -> Result<i64> {
    let listed = {
        let root = load::<Root4Data>(root4, Scope::Global)?;
        named_ext_unless_wound_down(&root, Some(market_ext), market_id)?.is_some()
    };
    let now = Clock::get()?.unix_timestamp;
    if listed {
        let mut loaded = MarketAccounts::load(market, book, price_feed, market_id)?;
        settle_market(
            root4,
            market_ext,
            exchange,
            book,
            market_id,
            &mut loaded,
            now,
        )?;
    }
    Ok(now)
}

/// The accounts of `update_funding_v4`; the market's extension follows them when it has
/// one.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct UpdateFundingV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// Funding on the next layout, and the market's risk row takes the funding index it
/// leaves, in the same instruction, so a seat valued through the row settles at it.
/// Anyone may call, and so may the scheduler. A market with no extension, or whose
/// extension's clock is off because `NEW_FUNDING` is clear, runs the current rule, which
/// is refused while the exchange or the market is paused. A market whose clock runs is
/// settled whatever the pause, and its clock counts no second the market was paused, nor
/// any the exchange was paused that a settle saw: sent just before and just after a pause
/// and just after its end, the call makes exactly the paused span charge nothing, then or
/// later.
pub fn update_funding_v4(ctx: Context<UpdateFundingV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "update_funding_v4")?;
    let now = Clock::get()?.unix_timestamp;
    let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let ext = named_ext(&root, ctx.remaining_accounts.first(), market_id)?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let clock_runs = ext.is_some() && root.require_open(NEW_FUNDING).is_ok();
    if !clock_runs {
        apply_funding(
            &accounts.exchange,
            &mut loaded,
            RiskTable::next_layout(),
            market_id,
            now,
        )?;
    }
    if let Some(ext) = ext {
        let market = loaded.as_engine();
        settle_ext(
            ext,
            ClockCall::of(&root, &accounts.exchange, now),
            market_id,
            market.params,
            market.price,
            market.book,
        )?;
    }
    refresh_row(
        &accounts.risk_page,
        market_id,
        now,
        root.page_stamp(),
        |row| loaded.mirror(row),
    )
}

/// The accounts of `schedule_funding_v4`: the admin, then those of `update_funding_v4`
/// but the root record, then the magic program, then the root record; the market's
/// extension follows them when it has one.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ScheduleFundingV4<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader of `update_funding_v4` when the task runs; the page the
    /// market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// `schedule_funding` on the next layout: asks the rollup's scheduler to call
/// `update_funding_v4` on a perp market every `interval_ms`, `iterations` times. The admin
/// is the task's authority, the only key that can cancel it. The task names the market's
/// extension when it has one now; a task scheduled before the extension was attached is
/// refused `MarketExtMissing` from then on, and is scheduled again.
pub fn schedule_funding_v4<'info>(
    ctx: Context<'info, ScheduleFundingV4<'info>>,
    market_id: u8,
    task_id: i64,
    interval_ms: i64,
    iterations: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "schedule_funding_v4")?;
    let schedule = Schedule {
        task_id,
        interval_ms,
        iterations,
    };
    require_schedulable(&accounts.market, market_id, &schedule)?;
    let ext = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        named_ext(&root, ctx.remaining_accounts.first(), market_id)?
    };
    let mut metas = vec![
        AccountMeta::new_readonly(accounts.exchange.key(), false),
        AccountMeta::new(accounts.market.key(), false),
        AccountMeta::new(accounts.book.key(), false),
        AccountMeta::new_readonly(accounts.price_feed.key(), false),
        AccountMeta::new(accounts.risk_page.key(), false),
        AccountMeta::new_readonly(accounts.root4.key(), false),
    ];
    let mut infos = vec![
        accounts.exchange.to_account_info(),
        accounts.market.to_account_info(),
        accounts.book.to_account_info(),
        accounts.price_feed.to_account_info(),
        accounts.risk_page.to_account_info(),
        accounts.root4.to_account_info(),
    ];
    if let Some(ext) = ext {
        load::<MarketExtData>(ext, Scope::Market(market_id))?;
        metas.push(AccountMeta::new(ext.key(), false));
        infos.push(ext.clone());
    }
    let tick = Instruction {
        program_id: crate::ID,
        accounts: metas,
        data: anchor_lang::InstructionData::data(&crate::instruction::UpdateFundingV4 {
            market_id,
        }),
    };
    schedule_task(&accounts.admin.to_account_info(), tick, &infos, &schedule)
}

/// The accounts of `attach_market_ext_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct AttachMarketExtV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [MARKET_EXT_SEED, &[market_id]], bump)]
    pub market_ext: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// the house seat's position on the market, which the clock starts from.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout, while `NEW_FUNDING` or `SESSIONS` is set: creates the
/// extension of a created perp market, paid by the exchange like every account of the
/// layout, with `settings`, the session open and the clock started at once while
/// `NEW_FUNDING` is set (idle otherwise, and started by the first call after the bit is
/// set). The market's risk row takes the asset class, and the root record lists the
/// extension, so every later call that moves the market's funding, its mark or a position
/// on it must name it. The clock's house position starts at the base the house seat holds
/// on the market (`house_lots`); the remaining accounts are the sidecar and all eight pool
/// pages, needed only while the house seat keeps a position in the pool, which is
/// `ChainIncomplete` without them. A second attach is `AccountExists`; settings
/// `check_ext_settings` refuses are `FundingSettingsInvalid`; a market that is not a
/// created perp is `MarketExtRefused`. While the sizing check is on, a class outside the
/// crypto group is `SizingCapUnplaced` for a market whose cap is above one lot. Such a
/// class is `GroupChangeUnsettled` while the market's row is unsettled or inside its profit
/// wait (`check_group_move`).
pub fn attach_market_ext_v4(
    ctx: Context<AttachMarketExtV4>,
    market_id: u8,
    settings: MarketExtSettings,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "attach_market_ext_v4")?;
    let now = Clock::get()?.unix_timestamp;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    if root.require_open(NEW_FUNDING).is_err() {
        root.require_open(SESSIONS)?;
    }
    let bit = market_bit(market_id).ok_or(OrderbookError::MarketExtRefused)?;
    require!(
        root.created_mask & root.perp_mask & bit != 0,
        OrderbookError::MarketExtRefused
    );
    let (interval, funding_index) = {
        let scope = Scope::Market(market_id);
        let market = load::<MarketData>(&accounts.market, scope)?;
        let book = load::<BookData>(&accounts.book, scope)?;
        require!(
            market.params.kind == KIND_PERP,
            OrderbookError::MarketExtRefused
        );
        check_ext_settings(&settings, &market.params)?;
        check_group_move(
            &root,
            &market.params,
            0,
            settings.asset_class,
            &stored_row(&accounts.risk_page, market_id)?,
            now,
        )?;
        (
            market.params.funding_interval,
            book.book.header.funding_index,
        )
    };
    let mut clock = FundingClock::zeroed();
    if root.require_open(NEW_FUNDING).is_ok() {
        start_clock(&mut clock, interval, now).map_err(engine)?;
        clock.exchange_paused = u8::from(accounts.exchange.paused);
        clock.pauses_seen = accounts.exchange.pause_changes;
    }
    clock.house_net_lots = {
        let ledger = load_next_ledger(&accounts.exchange, &accounts.ledger)?;
        let mut pool = named_pool(ctx.remaining_accounts, ledger.seats.len(), true)?;
        let store = pool.as_mut().map(PoolAccounts::store).transpose()?;
        house_lots(&ledger.seats, store.as_ref(), root.house(), market_id).map_err(engine)?
    };
    create_account::<MarketExtData>(
        &accounts.exchange,
        &accounts.market_ext,
        &accounts.vault,
        Scope::Market(market_id),
        ctx.bumps.market_ext,
    )?;
    finalize_whole::<MarketExtData>(&accounts.market_ext, Scope::Market(market_id), |_| Ok(()))?;
    {
        let mut ext = load_mut::<MarketExtData>(&accounts.market_ext, Scope::Market(market_id))?;
        *ext = MarketExtData {
            asset_class: settings.asset_class,
            base_micro_bp: settings.base_micro_bp,
            skew_max_micro_bp: settings.skew_max_micro_bp,
            mult_ppm: settings.mult_ppm,
            scale_atoms: settings.scale_atoms,
            funding_index,
            clock,
            ..MarketExtData::zeroed()
        };
    }
    root.market_ext_mask |= bit;
    refresh_row(
        &accounts.risk_page,
        market_id,
        now,
        root.page_stamp(),
        |row| {
            Ok(RiskRow {
                asset_class: settings.asset_class,
                ..row
            })
        },
    )
}

/// The accounts of `update_market_ext_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct UpdateMarketExtV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_EXT_SEED, &[market_id]], bump)]
    pub market_ext: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// Admin only, on the next layout, while `NEW_FUNDING` or `SESSIONS` is set: replaces the
/// settings of a market's extension. The clock is settled first, so every step that ended
/// is written with the settings it ended under, and the step in progress, like every step
/// after it, is charged with the new ones. Settings `check_ext_settings` refuses are
/// `FundingSettingsInvalid`; a class that never closes, given to a closed market, is
/// `SessionNotAllowed`, so the market is opened first. While the sizing check is on, a
/// class of another group is `SizingCapUnplaced` for a market whose cap is above one lot,
/// and `GroupChangeUnsettled` while the market's row is unsettled or inside its profit wait
/// (`check_group_move`).
/// The market's risk row takes the asset class. A market with no extension is refused by
/// the loader, and a wound-down market with `WindDownState`.
pub fn update_market_ext_v4(
    ctx: Context<UpdateMarketExtV4>,
    market_id: u8,
    settings: MarketExtSettings,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "update_market_ext_v4")?;
    update_market_ext(
        ctx.accounts,
        market_id,
        settings,
        Clock::get()?.unix_timestamp,
    )
}

/// `update_market_ext_v4` at `now`.
pub(crate) fn update_market_ext(
    accounts: &UpdateMarketExtV4,
    market_id: u8,
    settings: MarketExtSettings,
    now: i64,
) -> Result<()> {
    let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
    if root.require_open(NEW_FUNDING).is_err() {
        root.require_open(SESSIONS)?;
    }
    let scope = Scope::Market(market_id);
    load::<MarketExtData>(&accounts.market_ext, scope)?.require_not_wound_down()?;
    let market = load::<MarketData>(&accounts.market, scope)?;
    let feed = load::<PriceData>(&accounts.price_feed, scope)?;
    let mut book = load_mut::<BookData>(&accounts.book, scope)?;
    settle_ext(
        &accounts.market_ext,
        ClockCall::of(&root, &accounts.exchange, now),
        market_id,
        &market.params,
        &feed.price,
        &mut book.book.header,
    )?;
    let mut ext = load_mut::<MarketExtData>(&accounts.market_ext, scope)?;
    check_settings_change(
        ext.clock.session,
        settings.asset_class,
        &settings.rate(&market.params),
    )
    .map_err(engine)?;
    check_group_move(
        &root,
        &market.params,
        ext.asset_class,
        settings.asset_class,
        &stored_row(&accounts.risk_page, market_id)?,
        now,
    )?;
    ext.asset_class = settings.asset_class;
    ext.base_micro_bp = settings.base_micro_bp;
    ext.skew_max_micro_bp = settings.skew_max_micro_bp;
    ext.scale_atoms = settings.scale_atoms;
    ext.mult_ppm = settings.mult_ppm;
    refresh_row(
        &accounts.risk_page,
        market_id,
        now,
        root.page_stamp(),
        |row| {
            let row = row
                .mirrored(&market.params, &feed.price, &book.book.header)
                .map_err(engine)?;
            Ok(RiskRow {
                asset_class: settings.asset_class,
                ..row
            })
        },
    )
}
