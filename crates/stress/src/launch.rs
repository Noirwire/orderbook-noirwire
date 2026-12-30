//! The launch settings, as the deployment builds them: the eleven markets of
//! `sdk/src/v4/migration.ts` (`LAUNCH_MARKETS`, `LAUNCH_RISK`, `launchLimits`,
//! `launchExtSettings`) over the mainnet limits of `sdk/src/operator/profiles.ts`, the open
//! interest caps of the even split of the insurance fund
//! (`docs/next-layout/08-loss-bounds.md`, 2.6) and the sizing settings the loss rules read.

use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    MarketParams, SizingSettings, SourceBinding, KIND_PERP, ORACLE_HEALTHY, STATUS_ACTIVE,
};

pub const USDC: u64 = 1_000_000;
pub const INSURANCE: u64 = 500 * USDC;
pub const HOUSE_BUDGET: u64 = 600 * USDC;
pub const SHOW_CAP: u64 = 600 * USDC;
pub const KEEPER_DEPOSIT: u64 = 200 * USDC;
pub const QUOTE_DECIMALS: u8 = 6;

/// `place_steps` of an exchange whose `max_steps` is 16 (`ops/exchange.ts`): the next
/// layout's 15 steps less the market extension's and the costliest order's.
pub const PLACE_STEPS: u32 = 12;
/// `steps_per_call` of the same exchange, which a liquidation runs under.
pub const CALL_STEPS: u32 = 15;

pub const FUNDING_BASE_MICRO_BP: u32 = 1_000_000;
pub const FUNDING_SKEW_MAX_MICRO_BP: u32 = 10_000_000;
pub const FUNDING_SCALE_ATOMS: u64 = 10_000_000_000;

pub const SIZING: SizingSettings = SizingSettings {
    keeper_steps: 3,
    gap_bps: [2_000, 1_200, 1_000],
    share_bps: [4_000, 4_000, 2_000],
};

const CRYPTO: u8 = 0;
const STOCK: u8 = 1;
const INDEX: u8 = 2;
const METAL: u8 = 3;

pub struct LaunchMarket {
    pub symbol: &'static str,
    pub asset_class: u8,
    pub feed: u32,
    pub feed_decimals: u8,
    pub base_decimals: u8,
    pub base_lot: u64,
    pub tick: u64,
    pub planning_mark: u64,
    pub open_interest_cap: u64,
}

pub const MARKETS: [LaunchMarket; 11] = [
    market("SOL", CRYPTO, 6, 8, 9, 1_000_000, 10, 57_561, 4_571),
    market("BTC", CRYPTO, 1, 8, 9, 10_000, 100, 449_959, 584),
    market("ETH", CRYPTO, 2, 8, 9, 500_000, 100, 739_150, 356),
    market("HYPE", CRYPTO, 110, 8, 9, 10_000_000, 100, 666_700, 394),
    market("NVDA", STOCK, 1314, 5, 6, 5_000, 100, 716_500, 507),
    market("TSLA", STOCK, 1435, 5, 6, 2_000, 100, 794_400, 457),
    market("AAPL", STOCK, 922, 5, 6, 2_000, 100, 688_000, 528),
    market("GME", STOCK, 1160, 5, 6, 50_000, 100, 1_027_000, 354),
    market("SPYx", INDEX, 1843, 8, 6, 1_000, 100, 731_010, 497),
    market("XAU", METAL, 346, 3, 6, 200, 100, 719_210, 772),
    market("XAG", METAL, 345, 5, 6, 20_000, 100, 828_600, 670),
];

#[allow(clippy::too_many_arguments)]
const fn market(
    symbol: &'static str,
    asset_class: u8,
    feed: u32,
    feed_decimals: u8,
    base_decimals: u8,
    base_lot: u64,
    tick: u64,
    planning_mark: u64,
    open_interest_cap: u64,
) -> LaunchMarket {
    LaunchMarket {
        symbol,
        asset_class,
        feed,
        feed_decimals,
        base_decimals,
        base_lot,
        tick,
        planning_mark,
        open_interest_cap,
    }
}

impl LaunchMarket {
    pub fn is_crypto(&self) -> bool {
        self.asset_class == CRYPTO
    }

    pub fn params(&self, market_id: u8) -> MarketParams {
        let mut params = MarketParams::zeroed();
        params.kind = KIND_PERP;
        params.status = STATUS_ACTIVE;
        params.oracle_health = ORACLE_HEALTHY;
        params.market_id = market_id;
        params.tick = self.tick;
        params.base_lot = self.base_lot;
        params.min_size = 1;
        params.min_notional = USDC;
        params.im_bps = 2_000;
        params.mm_bps = 1_000;
        params.liq_penalty_bps = 100;
        params.taker_fee_bps = 5;
        params.band_bps = 400;
        params.max_move_bps = 250;
        params.funding_cap_bps = if self.is_crypto() { 50 } else { 25 };
        params.funding_interval = 3_600;
        params.max_open_orders = 32;
        params.max_price_age = 10;
        params.min_publish_gap = 1;
        params.settle_window = 900;
        params.liq_buffer_bps = 100;
        params.liq_insurance_share_bps = 5_000;
        params.fee_insurance_share_bps = 10_000;
        params.open_interest_cap = self.open_interest_cap;
        params.position_cap = self.open_interest_cap / 5;
        params
    }

    pub fn binding(&self) -> SourceBinding {
        let mut binding = SourceBinding::zeroed();
        binding.feed = self.feed;
        binding.expo = -i32::from(self.feed_decimals);
        binding.base_decimals = self.base_decimals;
        binding.quote_decimals = QUOTE_DECIMALS;
        binding
    }

    /// The source price whose observed mark is exactly `mark`: the smallest raw price at
    /// or above `mark * 10^d / base_lot`, which a lot smaller than `10^d` rounds back down
    /// to `mark`.
    pub fn raw_price(&self, mark: u64) -> i64 {
        let digits = u32::from(self.feed_decimals) + u32::from(self.base_decimals)
            - u32::from(QUOTE_DECIMALS);
        let scaled = u128::from(mark) * 10u128.pow(digits);
        i64::try_from(scaled.div_ceil(u128::from(self.base_lot))).unwrap_or(i64::MAX)
    }

    pub fn funding_mult_ppm(&self) -> u32 {
        if self.is_crypto() {
            1_000_000
        } else {
            500_000
        }
    }
}
