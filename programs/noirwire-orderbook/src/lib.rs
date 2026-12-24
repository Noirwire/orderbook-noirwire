#![forbid(unsafe_code)]

use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::anchor::ephemeral;

pub mod custody;
pub mod ephemeral;
pub mod errors;
#[cfg(test)]
mod growth_tests;
pub mod instructions;
pub mod layout;
#[cfg(test)]
mod layout_tests;
pub mod loader;
pub mod magicblock_oracle;
pub mod market;
pub mod owner_auth;
pub mod pool;
pub mod program_data;
pub mod risk;
#[cfg(test)]
mod sdk_constants;
#[cfg(test)]
mod seat_tests;
pub mod state;
#[cfg(test)]
mod trigger_tests;
pub mod v4;
#[cfg(test)]
mod v4_tests;
pub mod view;

use instructions::*;
use state::{CustodyVisibility, ExchangeSettings, ExchangeUpdate, ORDER_KEYS};

declare_id!("9YiFamFrLbCiNYQczPwKfSwnnaTjDNWm9guokUGxB1z8");

#[cfg(not(feature = "no-entrypoint"))]
solana_security_txt::security_txt! {
    name: "NoirWire Order Book",
    project_url: "https://noirwire.com",
    contacts: "email:ph1l1ph@proton.me",
    policy: "https://github.com/Noirwire/orderbook-noirwire/blob/main/SECURITY.md",
    preferred_languages: "en",
    source_code: "https://github.com/Noirwire/orderbook-noirwire"
}

#[ephemeral]
#[program]
pub mod noirwire_orderbook {
    use super::*;

    pub fn initialize_exchange(
        ctx: Context<InitializeExchange>,
        settings: ExchangeSettings,
    ) -> Result<()> {
        instructions::initialize_exchange(ctx, settings)
    }

    pub fn update_exchange(
        ctx: Context<AdministerExchange>,
        settings: ExchangeUpdate,
    ) -> Result<()> {
        instructions::update_exchange(ctx, settings)
    }

    pub fn set_paused(ctx: Context<AdministerExchange>, paused: bool) -> Result<()> {
        instructions::set_paused(ctx, paused)
    }

    pub fn propose_admin(ctx: Context<AdministerExchange>, nominee: Option<Pubkey>) -> Result<()> {
        instructions::propose_admin(ctx, nominee)
    }

    pub fn accept_admin(ctx: Context<AcceptAdmin>) -> Result<()> {
        instructions::accept_admin(ctx)
    }

    pub fn register_token(
        ctx: Context<RegisterToken>,
        index: u8,
        mint: Pubkey,
        custody_nonce: u64,
        visibility: CustodyVisibility,
    ) -> Result<()> {
        instructions::register_token(ctx, index, mint, custody_nonce, visibility)
    }

    pub fn delegate_exchange(ctx: Context<DelegateExchange>, validator: Pubkey) -> Result<()> {
        instructions::delegate_exchange(ctx, validator)
    }

    pub fn undelegate_exchange(ctx: Context<UndelegateExchange>) -> Result<()> {
        instructions::undelegate_exchange(ctx)
    }

    pub fn withdraw_exchange(ctx: Context<WithdrawExchange>, lamports: u64) -> Result<()> {
        instructions::withdraw_exchange(ctx, lamports)
    }

    pub fn create_ledger(ctx: Context<CreateLedger>) -> Result<()> {
        instructions::create_ledger(ctx)
    }

    pub fn finalize_ledger(ctx: Context<FinalizeLedger>) -> Result<()> {
        instructions::finalize_ledger(ctx)
    }

    pub fn release_empty_seats(
        ctx: Context<ReleaseEmptySeats>,
        start: u32,
        count: u16,
    ) -> Result<()> {
        instructions::release_empty_seats(ctx, start, count)
    }

    pub fn create_market_v2(
        ctx: Context<CreateMarket>,
        market_id: u8,
        settings: MarketSettings,
    ) -> Result<()> {
        instructions::create_market_v2(ctx, market_id, settings)
    }

    pub fn grow_account(
        ctx: Context<GrowAccount>,
        kind: u8,
        market_id: u8,
        new_len: u32,
    ) -> Result<()> {
        instructions::grow_account(ctx, kind, market_id, new_len)
    }

    pub fn extend_ledger(ctx: Context<ExtendLedger>, seats: u16) -> Result<()> {
        instructions::extend_ledger(ctx, seats)
    }

    pub fn create_trigger_book(ctx: Context<CreateTriggerBook>, market_id: u8) -> Result<()> {
        instructions::create_trigger_book(ctx, market_id)
    }

    pub fn finalize_trigger_book(ctx: Context<FinalizeTriggerBook>, market_id: u8) -> Result<()> {
        instructions::finalize_trigger_book(ctx, market_id)
    }

    pub fn finalize_market(ctx: Context<FinalizeMarket>, market_id: u8) -> Result<()> {
        instructions::finalize_market(ctx, market_id)
    }

    pub fn update_market_v2(
        ctx: Context<UpdateMarket>,
        market_id: u8,
        limits: MarketLimits,
    ) -> Result<()> {
        instructions::update_market_v2(ctx, market_id, limits)
    }

    pub fn open_trader(ctx: Context<OpenTrader>, order_keys: [Pubkey; ORDER_KEYS]) -> Result<()> {
        instructions::open_trader(ctx, order_keys)
    }

    pub fn open_trader_signed(
        ctx: Context<OpenTraderSigned>,
        order_keys: [Pubkey; ORDER_KEYS],
        expires_at: i64,
    ) -> Result<()> {
        instructions::open_trader_signed(ctx, order_keys, expires_at)
    }

    pub fn set_order_keys(ctx: Context<OwnView>, order_keys: [Pubkey; ORDER_KEYS]) -> Result<()> {
        instructions::set_order_keys(ctx, order_keys)
    }

    pub fn set_order_keys_signed(
        ctx: Context<OwnViewSigned>,
        order_keys: [Pubkey; ORDER_KEYS],
        nonce: u32,
        expires_at: i64,
    ) -> Result<()> {
        instructions::set_order_keys_signed(ctx, order_keys, nonce, expires_at)
    }

    pub fn close_trader(ctx: Context<CloseTrader>) -> Result<()> {
        instructions::close_trader(ctx)
    }

    pub fn deposit(ctx: Context<Deposit>, asset: AssetKind, amount: u64) -> Result<()> {
        instructions::deposit_tokens(ctx, asset, amount)
    }

    pub fn withdraw(ctx: Context<Withdraw>, asset: AssetKind, amount: u64) -> Result<()> {
        instructions::withdraw_tokens(ctx, asset, amount)
    }

    pub fn withdraw_by_key(
        ctx: Context<WithdrawByKey>,
        expires_at: i64,
        replacement: Pubkey,
        asset: AssetKind,
        amount: u64,
    ) -> Result<()> {
        instructions::withdraw_tokens_by_key(ctx, expires_at, replacement, asset, amount)
    }

    pub fn place_order(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        order: OrderInput,
    ) -> Result<()> {
        instructions::place_order(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order,
        )
    }

    pub fn cancel_order(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        order_seq: u64,
    ) -> Result<()> {
        instructions::cancel_order(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order_seq,
        )
    }

    pub fn cancel_all(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        max_cancels: u32,
    ) -> Result<()> {
        instructions::cancel_all(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            max_cancels,
        )
    }

    pub fn sync_view(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
    ) -> Result<()> {
        instructions::sync_view(ctx, expires_at, replacement, client_order_id, market_id)
    }

    pub fn liquidate(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        request: LiquidationInput,
    ) -> Result<()> {
        instructions::liquidate(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            request,
        )
    }

    pub fn liquidate_range(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        request: RangeInput,
    ) -> Result<()> {
        instructions::liquidate_range(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            request,
        )
    }

    pub fn set_trigger(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        trigger: TriggerParams,
    ) -> Result<()> {
        instructions::set_trigger(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            trigger,
        )
    }

    pub fn cancel_trigger(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        kind: u8,
    ) -> Result<()> {
        instructions::cancel_trigger(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            kind,
        )
    }

    pub fn fire_triggers(ctx: Context<FireTriggers>, market_id: u8, max_fires: u8) -> Result<()> {
        instructions::fire_triggers(ctx, market_id, max_fires)
    }

    pub fn sweep_triggers(ctx: Context<SweepTriggers>, market_id: u8, count: u16) -> Result<()> {
        instructions::sweep_triggers(ctx, market_id, count)
    }

    pub fn sync_price(ctx: Context<SyncPrice>, market_id: u8) -> Result<()> {
        instructions::sync_price(ctx, market_id)
    }

    pub fn sync_quote(ctx: Context<SyncQuote>) -> Result<()> {
        instructions::sync_quote(ctx)
    }

    pub fn set_price_source_v2(
        ctx: Context<SetPriceSource>,
        market_id: u8,
        feed: u32,
    ) -> Result<()> {
        instructions::set_price_source_v2(ctx, market_id, feed)
    }

    pub fn set_quote_source_v2(
        ctx: Context<AdministerExchange>,
        settings: QuoteSettings,
    ) -> Result<()> {
        instructions::set_quote_source_v2(ctx, settings)
    }

    #[cfg(feature = "test-oracle")]
    pub fn publish_price(
        ctx: Context<PublishPrice>,
        market_id: u8,
        price: u64,
        publish_time: i64,
    ) -> Result<()> {
        instructions::publish_price(ctx, market_id, price, publish_time)
    }

    #[cfg(feature = "test-oracle")]
    pub fn reset_price(
        ctx: Context<ResetPrice>,
        market_id: u8,
        price: u64,
        publish_time: i64,
    ) -> Result<()> {
        instructions::reset_price(ctx, market_id, price, publish_time)
    }

    pub fn cover_shortfall(ctx: Context<CoverShortfall>, market_id: u8, seat: u32) -> Result<()> {
        instructions::cover_shortfall(ctx, market_id, seat)
    }

    pub fn cover_shortfall_range(
        ctx: Context<CoverShortfall>,
        market_id: u8,
        start: u32,
        count: u16,
    ) -> Result<()> {
        instructions::cover_shortfall_range(ctx, market_id, start, count)
    }

    pub fn reconcile_shortfall(ctx: Context<ReconcileShortfall>, count: u16) -> Result<()> {
        instructions::reconcile_shortfall(ctx, count)
    }

    pub fn transfer_between_balances(
        ctx: Context<OrderKeyCall>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        transfer: TransferInput,
    ) -> Result<()> {
        instructions::transfer_between_balances(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            transfer,
        )
    }

    pub fn extend_compute(ctx: Context<ExtendCompute>) -> Result<()> {
        instructions::extend_compute(ctx)
    }

    pub fn resume_market(ctx: Context<ResumeMarket>, market_id: u8) -> Result<()> {
        instructions::resume_market(ctx, market_id)
    }

    pub fn move_fees_to_insurance(ctx: Context<MoveFees>, amount: u64) -> Result<()> {
        instructions::move_fees_to_insurance(ctx, amount)
    }

    pub fn collect_fees(ctx: Context<CollectFees>, asset: AssetKind, amount: u64) -> Result<()> {
        instructions::collect_fees(ctx, asset, amount)
    }

    pub fn update_funding(ctx: Context<UpdateFunding>, market_id: u8) -> Result<()> {
        instructions::update_funding(ctx, market_id)
    }

    pub fn schedule_funding(
        ctx: Context<ScheduleFunding>,
        market_id: u8,
        task_id: i64,
        interval_ms: i64,
        iterations: i64,
    ) -> Result<()> {
        instructions::schedule_funding(ctx, market_id, task_id, interval_ms, iterations)
    }

    pub fn restrict_market(ctx: Context<UpdateMarket>, market_id: u8, status: u8) -> Result<()> {
        instructions::restrict_market(ctx, market_id, status)
    }

    pub fn fund_insurance(ctx: Context<FundInsurance>, amount: u64) -> Result<()> {
        instructions::fund_insurance(ctx, amount)
    }

    pub fn close_unused_trader(ctx: Context<CloseUnusedTrader>, owner: Pubkey) -> Result<()> {
        instructions::close_unused_trader(ctx, owner)
    }

    pub fn set_market_access(
        ctx: Context<UpdateMarket>,
        market_id: u8,
        makers_listed: bool,
        takers_listed: bool,
    ) -> Result<()> {
        instructions::set_market_access(ctx, market_id, makers_listed, takers_listed)
    }

    pub fn set_seat_access(
        ctx: Context<SetSeatAccess>,
        owner: Pubkey,
        maker_markets: u64,
        taker_markets: u64,
        blocked: bool,
    ) -> Result<()> {
        instructions::set_seat_access(ctx, owner, maker_markets, taker_markets, blocked)
    }

    pub fn scan_seat_layout(ctx: Context<ScanSeatLayout>, count: u16) -> Result<()> {
        instructions::scan_seat_layout(ctx, count)
    }

    pub fn activate_layout(ctx: Context<ActivateLayout>) -> Result<()> {
        instructions::activate_layout(ctx)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_activate_v4(ctx: Context<DevActivateV4>) -> Result<()> {
        instructions::dev_activate_v4(ctx)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_create_risk_page_v4(ctx: Context<DevCreateRiskPageV4>, page: u8) -> Result<()> {
        instructions::dev_create_risk_page_v4(ctx, page)
    }

    pub fn create_market_v4(
        ctx: Context<CreateMarketV4>,
        market_id: u8,
        settings: MarketSettings,
        decimals: u8,
    ) -> Result<()> {
        instructions::create_market_v4(ctx, market_id, settings, decimals)
    }

    #[cfg(feature = "test-oracle")]
    pub fn publish_price_v4(
        ctx: Context<PublishPriceV4>,
        market_id: u8,
        price: u64,
        publish_time: i64,
    ) -> Result<()> {
        instructions::publish_price_v4(ctx, market_id, price, publish_time)
    }

    pub fn sync_price_v4(ctx: Context<SyncPriceV4>, market_id: u8) -> Result<()> {
        instructions::sync_price_v4(ctx, market_id)
    }

    pub fn set_price_source_v4(
        ctx: Context<SetPriceSourceV4>,
        market_id: u8,
        feed: u32,
    ) -> Result<()> {
        instructions::set_price_source_v4(ctx, market_id, feed)
    }

    #[cfg(feature = "test-oracle")]
    pub fn reset_price_v4(
        ctx: Context<ResetPriceV4>,
        market_id: u8,
        price: u64,
        publish_time: i64,
    ) -> Result<()> {
        instructions::reset_price_v4(ctx, market_id, price, publish_time)
    }

    pub fn resume_market_v4(ctx: Context<ResumeMarketV4>, market_id: u8) -> Result<()> {
        instructions::resume_market_v4(ctx, market_id)
    }

    pub fn restrict_market_v4(
        ctx: Context<AdministerMarketV4>,
        market_id: u8,
        status: u8,
    ) -> Result<()> {
        instructions::restrict_market_v4(ctx, market_id, status)
    }

    pub fn place_order_v4(
        ctx: Context<PlaceOrderV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        order: OrderInput,
    ) -> Result<()> {
        instructions::place_order_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order,
        )
    }

    pub fn cancel_order_v4(
        ctx: Context<CancelV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        order_seq: u64,
    ) -> Result<()> {
        instructions::cancel_order_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order_seq,
        )
    }

    pub fn cancel_all_v4(
        ctx: Context<CancelV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        max_cancels: u32,
    ) -> Result<()> {
        instructions::cancel_all_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            max_cancels,
        )
    }

    pub fn withdraw_v4<'info>(
        ctx: Context<'info, WithdrawV4<'info>>,
        asset: AssetKind,
        amount: u64,
    ) -> Result<()> {
        instructions::withdraw_v4(ctx, asset, amount)
    }

    pub fn withdraw_by_key_v4<'info>(
        ctx: Context<'info, WithdrawByKeyV4<'info>>,
        expires_at: i64,
        replacement: Pubkey,
        asset: AssetKind,
        amount: u64,
    ) -> Result<()> {
        instructions::withdraw_by_key_v4(ctx, expires_at, replacement, asset, amount)
    }

    pub fn set_features_v4(ctx: Context<SetFeaturesV4>, gates: u32) -> Result<()> {
        instructions::set_features_v4(ctx, gates)
    }

    pub fn liquidate_v4(
        ctx: Context<PlaceOrderV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        request: LiquidationInput,
    ) -> Result<()> {
        instructions::liquidate_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            request,
        )
    }

    pub fn liquidate_range_v4(
        ctx: Context<PlaceOrderV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        request: RangeInput,
    ) -> Result<()> {
        instructions::liquidate_range_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            request,
        )
    }

    pub fn cover_shortfall_v4(
        ctx: Context<CoverShortfallV4>,
        market_id: u8,
        seat: u32,
    ) -> Result<()> {
        instructions::cover_shortfall_v4(ctx, market_id, seat)
    }

    pub fn cover_shortfall_range_v4(
        ctx: Context<CoverShortfallV4>,
        market_id: u8,
        start: u32,
        count: u16,
    ) -> Result<()> {
        instructions::cover_shortfall_range_v4(ctx, market_id, start, count)
    }

    pub fn reconcile_shortfall_v4(ctx: Context<ReconcileShortfallV4>, count: u16) -> Result<()> {
        instructions::reconcile_shortfall_v4(ctx, count)
    }

    pub fn reconcile_shortfall_range_v4(
        ctx: Context<ReconcileShortfallV4>,
        first: u8,
        last: u8,
        count: u16,
    ) -> Result<()> {
        instructions::reconcile_shortfall_range_v4(ctx, first, last, count)
    }

    pub fn fund_insurance_v4(ctx: Context<FundInsurance>, amount: u64) -> Result<()> {
        instructions::fund_insurance_v4(ctx, amount)
    }

    pub fn move_fees_to_insurance_v4(ctx: Context<MoveFees>, amount: u64) -> Result<()> {
        instructions::move_fees_to_insurance_v4(ctx, amount)
    }

    pub fn collect_fees_v4(
        ctx: Context<CollectFeesV4>,
        asset: AssetKind,
        amount: u64,
    ) -> Result<()> {
        instructions::collect_fees_v4(ctx, asset, amount)
    }

    pub fn update_funding_v4(ctx: Context<UpdateFundingV4>, market_id: u8) -> Result<()> {
        instructions::update_funding_v4(ctx, market_id)
    }

    pub fn schedule_funding_v4(
        ctx: Context<ScheduleFundingV4>,
        market_id: u8,
        task_id: i64,
        interval_ms: i64,
        iterations: i64,
    ) -> Result<()> {
        instructions::schedule_funding_v4(ctx, market_id, task_id, interval_ms, iterations)
    }

    pub fn open_trader_v4(
        ctx: Context<OpenTraderV4>,
        order_keys: [Pubkey; ORDER_KEYS],
    ) -> Result<()> {
        instructions::open_trader_v4(ctx, order_keys)
    }

    pub fn open_trader_signed_v4(
        ctx: Context<OpenTraderSignedV4>,
        order_keys: [Pubkey; ORDER_KEYS],
        expires_at: i64,
    ) -> Result<()> {
        instructions::open_trader_signed_v4(ctx, order_keys, expires_at)
    }

    pub fn deposit_v4(ctx: Context<DepositV4>, asset: AssetKind, amount: u64) -> Result<()> {
        instructions::deposit_v4(ctx, asset, amount)
    }

    pub fn set_order_keys_v4(
        ctx: Context<OwnView>,
        order_keys: [Pubkey; ORDER_KEYS],
    ) -> Result<()> {
        instructions::set_order_keys_v4(ctx, order_keys)
    }

    pub fn set_order_keys_signed_v4(
        ctx: Context<OwnViewSigned>,
        order_keys: [Pubkey; ORDER_KEYS],
        nonce: u32,
        expires_at: i64,
    ) -> Result<()> {
        instructions::set_order_keys_signed_v4(ctx, order_keys, nonce, expires_at)
    }

    pub fn sync_view_v4(
        ctx: Context<CancelV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
    ) -> Result<()> {
        instructions::sync_view_v4(ctx, expires_at, replacement, client_order_id, market_id)
    }

    pub fn transfer_between_balances_v4(
        ctx: Context<TransferV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        transfer: TransferInput,
    ) -> Result<()> {
        instructions::transfer_between_balances_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            transfer,
        )
    }

    pub fn close_trader_v4(ctx: Context<CloseTraderV4>) -> Result<()> {
        instructions::close_trader_v4(ctx)
    }

    pub fn update_market_v4(
        ctx: Context<AdministerMarketV4>,
        market_id: u8,
        limits: MarketLimits,
    ) -> Result<()> {
        instructions::update_market_v4(ctx, market_id, limits)
    }

    pub fn set_market_access_v4(
        ctx: Context<UpdateMarket>,
        market_id: u8,
        makers_listed: bool,
        takers_listed: bool,
    ) -> Result<()> {
        instructions::set_market_access_v4(ctx, market_id, makers_listed, takers_listed)
    }

    pub fn set_seat_access_v4(
        ctx: Context<SetSeatAccessV4>,
        owner: Pubkey,
        taker_markets: u64,
        blocked: bool,
    ) -> Result<()> {
        instructions::set_seat_access_v4(ctx, owner, taker_markets, blocked)
    }

    pub fn add_pool_page_v4(ctx: Context<AddPoolPageV4>, page: u32, slots: u16) -> Result<()> {
        instructions::add_pool_page_v4(ctx, page, slots)
    }

    pub fn grow_pool_page_v4(ctx: Context<GrowPoolPageV4>, page: u32, slots: u16) -> Result<()> {
        instructions::grow_pool_page_v4(ctx, page, slots)
    }

    pub fn publish_pool_supply_v4(ctx: Context<PublishPoolSupplyV4>) -> Result<()> {
        instructions::publish_pool_supply_v4(ctx)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_sidecar_v4(ctx: Context<DevSidecarV4>) -> Result<()> {
        instructions::dev_sidecar_v4(ctx)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_pool_reserve_v4(
        ctx: Context<DevPoolReserveV4>,
        page: u32,
        reserve: u32,
    ) -> Result<()> {
        instructions::dev_pool_reserve_v4(ctx, page, reserve)
    }

    pub fn add_heap_v4(ctx: Context<AddHeapV4>, market_id: u8) -> Result<()> {
        instructions::add_heap_v4(ctx, market_id)
    }

    pub fn grow_heap_v4(ctx: Context<GrowHeapV4>, market_id: u8) -> Result<()> {
        instructions::grow_heap_v4(ctx, market_id)
    }

    pub fn set_trigger_v4(
        ctx: Context<ExitCallV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        specs: Vec<ExitSpecInput>,
    ) -> Result<()> {
        instructions::set_trigger_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            specs,
        )
    }

    pub fn fire_triggers_v4(ctx: Context<FireTriggersV4>, market_id: u8, max: u8) -> Result<()> {
        instructions::fire_triggers_v4(ctx, market_id, max)
    }

    pub fn cancel_trigger_v4(
        ctx: Context<ExitCallV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        handle: u64,
    ) -> Result<()> {
        instructions::cancel_trigger_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            handle,
        )
    }

    pub fn reap_exits_v4(
        ctx: Context<ReapExitsV4>,
        seat: u32,
        market_id: u8,
        max: u8,
    ) -> Result<()> {
        instructions::reap_exits_v4(ctx, seat, market_id, max)
    }
}
