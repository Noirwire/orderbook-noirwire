#![forbid(unsafe_code)]

use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::anchor::ephemeral;

#[cfg(test)]
mod collateral_custody_tests;
pub mod custody;
pub mod ephemeral;
pub mod errors;
#[cfg(test)]
mod funding_tests;
#[cfg(test)]
mod growth_tests;
#[cfg(test)]
mod inbox_tests;
pub mod instructions;
pub mod layout;
#[cfg(test)]
mod layout_tests;
pub mod loader;
pub mod magicblock_oracle;
pub mod market;
#[cfg(test)]
mod migration_v4_tests;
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
#[cfg(test)]
mod vault_bot_tests;
pub mod view;
#[cfg(test)]
mod wind_down_tests;
#[cfg(test)]
mod withdraw_tests;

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
        exits: Vec<ExitSpecInput>,
    ) -> Result<()> {
        instructions::place_order_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order,
            exits,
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

    pub fn liquidate_accounts_v4(
        ctx: Context<PlaceOrderV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        request: AccountsInput,
    ) -> Result<()> {
        instructions::liquidate_accounts_v4(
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

    pub fn fund_insurance_v4(ctx: Context<FundInsuranceV4>, amount: u64) -> Result<()> {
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

    pub fn schedule_funding_v4<'info>(
        ctx: Context<'info, ScheduleFundingV4<'info>>,
        market_id: u8,
        task_id: i64,
        interval_ms: i64,
        iterations: i64,
    ) -> Result<()> {
        instructions::schedule_funding_v4(ctx, market_id, task_id, interval_ms, iterations)
    }

    pub fn attach_market_ext_v4(
        ctx: Context<AttachMarketExtV4>,
        market_id: u8,
        settings: MarketExtSettings,
    ) -> Result<()> {
        instructions::attach_market_ext_v4(ctx, market_id, settings)
    }

    pub fn set_session_v4(ctx: Context<SetSessionV4>, market_id: u8, session: u8) -> Result<()> {
        instructions::set_session_v4(ctx, market_id, session)
    }

    pub fn set_session_authority_v4(
        ctx: Context<SetSessionAuthorityV4>,
        authority: Pubkey,
    ) -> Result<()> {
        instructions::set_session_authority_v4(ctx, authority)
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

    pub fn release_empty_seats_v4(
        ctx: Context<ReleaseEmptySeatsV4>,
        start: u32,
        count: u16,
    ) -> Result<()> {
        instructions::release_empty_seats_v4(ctx, start, count)
    }

    pub fn set_margin_mode_v4(
        ctx: Context<MarginV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        isolated: bool,
    ) -> Result<()> {
        instructions::set_margin_mode_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            isolated,
        )
    }

    pub fn move_isolated_v4(
        ctx: Context<MarginV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        amount: i64,
    ) -> Result<()> {
        instructions::move_isolated_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            amount,
        )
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

    #[allow(clippy::too_many_arguments)]
    pub fn replace_trigger_v4(
        ctx: Context<ExitCallV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        handle: u64,
        spec: ExitSpecInput,
    ) -> Result<()> {
        instructions::replace_trigger_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            handle,
            spec,
        )
    }

    pub fn list_exits_v4(
        ctx: Context<ExitCallV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
    ) -> Result<()> {
        instructions::list_exits_v4(ctx, expires_at, replacement, client_order_id, market_id)
    }

    pub fn cancel_exits_v4(
        ctx: Context<ExitCallV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
    ) -> Result<()> {
        instructions::cancel_exits_v4(ctx, expires_at, replacement, client_order_id, market_id)
    }

    pub fn reap_exits_v4(
        ctx: Context<ReapExitsV4>,
        seat: u32,
        market_id: u8,
        max: u8,
    ) -> Result<()> {
        instructions::reap_exits_v4(ctx, seat, market_id, max)
    }

    pub fn audit_heap_v4(
        ctx: Context<AuditHeapV4>,
        market_id: u8,
        region: u8,
        cursor: u32,
        count: u16,
    ) -> Result<()> {
        instructions::audit_heap_v4(ctx, market_id, region, cursor, count)
    }

    pub fn vault_init_v4(ctx: Context<VaultInitV4>, limits: VaultLimitsInput) -> Result<()> {
        instructions::vault_init_v4(ctx, limits)
    }

    pub fn vault_bootstrap_v4<'info>(
        ctx: Context<'info, VaultBootstrapV4<'info>>,
        funder_seat: u32,
        boot_equity: u64,
        boot_locked: u64,
    ) -> Result<()> {
        instructions::vault_bootstrap_v4(ctx, funder_seat, boot_equity, boot_locked)
    }

    pub fn vault_set_mode_v4(ctx: Context<VaultAdminV4>, mode: u8) -> Result<()> {
        instructions::vault_set_mode_v4(ctx, mode)
    }

    pub fn vault_allow_v4(ctx: Context<VaultAdminV4>, owner: Pubkey, allowed: u8) -> Result<()> {
        instructions::vault_allow_v4(ctx, owner, allowed)
    }

    pub fn vault_set_bot_v4(ctx: Context<VaultAdminV4>, key: Pubkey) -> Result<()> {
        instructions::vault_set_bot_v4(ctx, key)
    }

    pub fn vault_set_limits_v4(ctx: Context<VaultAdminV4>, limits: VaultLimitsInput) -> Result<()> {
        instructions::vault_set_limits_v4(ctx, limits)
    }

    pub fn vault_request_deposit_v4<'info>(
        ctx: Context<'info, VaultValuedV4<'info>>,
        amount: u64,
        seat: u32,
    ) -> Result<()> {
        instructions::vault_request_deposit_v4(ctx, amount, seat)
    }

    pub fn vault_cancel_deposit_v4(ctx: Context<VaultHolderV4>) -> Result<()> {
        instructions::vault_cancel_deposit_v4(ctx)
    }

    pub fn vault_request_withdraw_v4(ctx: Context<VaultHolderV4>, shares: u64) -> Result<()> {
        instructions::vault_request_withdraw_v4(ctx, shares)
    }

    pub fn vault_close_epoch_v4<'info>(ctx: Context<'info, VaultValuedV4<'info>>) -> Result<()> {
        instructions::vault_close_epoch_v4(ctx)
    }

    pub fn vault_claim_v4(ctx: Context<VaultClaimV4>, seat: u32) -> Result<()> {
        instructions::vault_claim_v4(ctx, seat)
    }

    pub fn enable_shared_budget_v4(
        ctx: Context<EnableSharedBudgetV4>,
        seat: u32,
        show_cap: u64,
    ) -> Result<()> {
        instructions::enable_shared_budget_v4(ctx, seat, show_cap)
    }

    pub fn close_budget_v4(ctx: Context<CloseBudgetV4>, seat: u32) -> Result<()> {
        instructions::close_budget_v4(ctx, seat)
    }

    pub fn place_shared_order_v4(
        ctx: Context<PlaceSharedOrderV4>,
        expires_at: i64,
        replacement: Pubkey,
        client_order_id: u64,
        market_id: u8,
        order: OrderInput,
    ) -> Result<()> {
        instructions::place_shared_order_v4(
            ctx,
            expires_at,
            replacement,
            client_order_id,
            market_id,
            order,
        )
    }

    pub fn vault_place_v4(
        ctx: Context<VaultPlaceV4>,
        expires_at: i64,
        client_order_id: u64,
        market_id: u8,
        order: OrderInput,
    ) -> Result<()> {
        instructions::vault_place_v4(ctx, expires_at, client_order_id, market_id, order)
    }

    pub fn vault_cancel_v4(
        ctx: Context<VaultCancelV4>,
        expires_at: i64,
        client_order_id: u64,
        market_id: u8,
        cancel_all: u8,
        order_seq: u64,
    ) -> Result<()> {
        instructions::vault_cancel_v4(
            ctx,
            expires_at,
            client_order_id,
            market_id,
            cancel_all,
            order_seq,
        )
    }

    pub fn reconcile_scan_v4(ctx: Context<ReconcileScanV4>, count: u16) -> Result<()> {
        instructions::reconcile_scan_v4(ctx, count)
    }

    pub fn reconcile_apply_v4(ctx: Context<ReconcileApplyV4>, page: u8) -> Result<()> {
        instructions::reconcile_apply_v4(ctx, page)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_meter_v4(ctx: Context<DevMeterV4>, cap: u64) -> Result<()> {
        instructions::dev_meter_v4(ctx, cap)
    }

    pub fn set_custody_cap_v4(ctx: Context<SetCustodyCapV4>, cap: u64, stage: u8) -> Result<()> {
        instructions::set_custody_cap_v4(ctx, cap, stage)
    }

    pub fn init_inbox(ctx: Context<InitInbox>, sweep_to: Pubkey, min_deposit: u64) -> Result<()> {
        instructions::init_inbox(ctx, sweep_to, min_deposit)
    }

    pub fn configure_inbox(
        ctx: Context<AdministerInbox>,
        open: bool,
        min_deposit: u64,
    ) -> Result<()> {
        instructions::configure_inbox(ctx, open, min_deposit)
    }

    pub fn base_deposit(ctx: Context<BaseDeposit>, amount: u64) -> Result<()> {
        instructions::base_deposit(ctx, amount)
    }

    pub fn ack_inbox(
        ctx: Context<AdministerInbox>,
        to_seq: u64,
        dispositions: Vec<u8>,
    ) -> Result<()> {
        instructions::ack_inbox(ctx, to_seq, dispositions)
    }

    pub fn sweep_inbox(ctx: Context<SweepInbox>, upto_seq: u64) -> Result<()> {
        instructions::sweep_inbox(ctx, upto_seq)
    }

    pub fn refund_deposit(ctx: Context<PayFromVault>, seq: u64) -> Result<()> {
        instructions::refund_deposit(ctx, seq)
    }

    pub fn inbox_credit_v4(ctx: Context<InboxCreditV4>) -> Result<()> {
        instructions::inbox_credit_v4(ctx)
    }

    pub fn acknowledge_sweep_v4(ctx: Context<AcknowledgeSweepV4>, swept_total: u64) -> Result<()> {
        instructions::acknowledge_sweep_v4(ctx, swept_total)
    }

    pub fn set_inbox_mode_v4(ctx: Context<SetInboxModeV4>, mode: u8) -> Result<()> {
        instructions::set_inbox_mode_v4(ctx, mode)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_cursor_v4(ctx: Context<DevCursorV4>) -> Result<()> {
        instructions::dev_cursor_v4(ctx)
    }

    pub fn inbox_skip_v4(ctx: Context<InboxSkipV4>) -> Result<()> {
        instructions::inbox_skip_v4(ctx)
    }

    pub fn inbox_claim_v4(ctx: Context<InboxClaimV4>) -> Result<()> {
        instructions::inbox_claim_v4(ctx)
    }

    pub fn credit_claim_v4(ctx: Context<CreditClaimV4>) -> Result<()> {
        instructions::credit_claim_v4(ctx)
    }

    pub fn refund_claim_v4(ctx: Context<RefundClaimV4>) -> Result<()> {
        instructions::refund_claim_v4(ctx)
    }

    pub fn add_claim_book_v4(ctx: Context<BuildClaimBookV4>) -> Result<()> {
        instructions::add_claim_book_v4(ctx)
    }

    pub fn grow_claim_book_v4(ctx: Context<BuildClaimBookV4>, entries: u16) -> Result<()> {
        instructions::grow_claim_book_v4(ctx, entries)
    }

    pub fn close_claim_book_v4(ctx: Context<CloseClaimBookV4>) -> Result<()> {
        instructions::close_claim_book_v4(ctx)
    }

    #[cfg(feature = "test-oracle")]
    pub fn dev_claim_book_v4(ctx: Context<DevClaimBookV4>, entries: u16) -> Result<()> {
        instructions::dev_claim_book_v4(ctx, entries)
    }

    pub fn freeze_v4(ctx: Context<FreezeV4>) -> Result<()> {
        instructions::freeze_v4(ctx)
    }

    pub fn abort_migration_v4(ctx: Context<AbortMigrationV4>) -> Result<()> {
        instructions::abort_migration_v4(ctx)
    }

    pub fn close_moved_account_v4(
        ctx: Context<CloseMovedAccountV4>,
        kind: u8,
        id: u8,
    ) -> Result<()> {
        instructions::close_moved_account_v4(ctx, kind, id)
    }

    pub fn migrate_root_v4(ctx: Context<MigrateRootV4>) -> Result<()> {
        instructions::migrate_root_v4(ctx)
    }

    pub fn migrate_risk_page_v4(ctx: Context<MigrateRiskPageV4>, page: u8) -> Result<()> {
        instructions::migrate_risk_page_v4(ctx, page)
    }

    pub fn migrate_pool_page_v4(ctx: Context<MigratePoolPageV4>, page: u32) -> Result<()> {
        instructions::migrate_pool_page_v4(ctx, page)
    }

    pub fn migrate_sidecar_v4(ctx: Context<MigrateSidecarV4>) -> Result<()> {
        instructions::migrate_sidecar_v4(ctx)
    }

    pub fn migrate_heap_v4(ctx: Context<MigrateHeapV4>, market_id: u8) -> Result<()> {
        instructions::migrate_heap_v4(ctx, market_id)
    }

    pub fn migrate_market_ext_v4(
        ctx: Context<MigrateMarketExtV4>,
        market_id: u8,
        settings: MarketExtSettings,
    ) -> Result<()> {
        instructions::migrate_market_ext_v4(ctx, market_id, settings)
    }

    pub fn count_seats_v4(ctx: Context<CountSeatsV4>, count: u16) -> Result<()> {
        instructions::count_seats_v4(ctx, count)
    }

    pub fn migrate_meter_v4(ctx: Context<MigrateMeterV4>, cap: u64) -> Result<()> {
        instructions::migrate_meter_v4(ctx, cap)
    }

    pub fn activate_layout_v4(ctx: Context<ActivateLayoutV4>) -> Result<()> {
        instructions::activate_layout_v4(ctx)
    }

    pub fn clear_triggers_v4(ctx: Context<ClearTriggersV4>, market_id: u8) -> Result<()> {
        instructions::clear_triggers_v4(ctx, market_id)
    }

    pub fn update_market_ext_v4(
        ctx: Context<UpdateMarketExtV4>,
        market_id: u8,
        settings: MarketExtSettings,
    ) -> Result<()> {
        instructions::update_market_ext_v4(ctx, market_id, settings)
    }

    pub fn set_sizing_v4(ctx: Context<SetSizingV4>, settings: SizingSettingsV4) -> Result<()> {
        instructions::set_sizing_v4(ctx, settings)
    }

    pub fn set_loss_settings_v4(
        ctx: Context<SetLossSettingsV4>,
        profit_wait: u32,
        dead_after: u32,
    ) -> Result<()> {
        instructions::set_loss_settings_v4(ctx, profit_wait, dead_after)
    }

    pub fn clear_insurance_spent_v4(
        ctx: Context<ClearInsuranceSpentV4>,
        market_id: u8,
    ) -> Result<()> {
        instructions::clear_insurance_spent_v4(ctx, market_id)
    }

    pub fn start_wind_down_v4(
        ctx: Context<StartWindDownV4>,
        market_id: u8,
        price: u64,
    ) -> Result<()> {
        instructions::start_wind_down_v4(ctx, market_id, price)
    }

    pub fn settle_wound_down_v4(
        ctx: Context<SettleWoundDownV4>,
        market_id: u8,
        seat: u32,
    ) -> Result<()> {
        instructions::settle_wound_down_v4(ctx, market_id, seat)
    }

    pub fn settle_wound_down_range_v4(
        ctx: Context<SettleWoundDownV4>,
        market_id: u8,
        start: u32,
        count: u16,
    ) -> Result<()> {
        instructions::settle_wound_down_range_v4(ctx, market_id, start, count)
    }
}
