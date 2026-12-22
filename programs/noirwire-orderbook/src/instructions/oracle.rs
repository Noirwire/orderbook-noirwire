//! A test network's price writers. Only the `test-oracle` build has them, and
//! even there they refuse a market bound to a price source: such a market's
//! mark comes from `sync_price` alone.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    publish_price as engine_publish, reset_price as engine_reset, STATUS_PAUSED,
};

use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, Scope};
use crate::state::{Exchange, MarketData, PriceData, EXCHANGE_SEED, MARKET_SEED, PRICE_SEED};

pub(crate) fn require_unbound(feed: &PriceData) -> Result<()> {
    require!(
        feed.binding.account == [0; 32],
        OrderbookError::PriceSourceBound
    );
    Ok(())
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct PublishPrice<'info> {
    #[account(address = exchange.oracle @ OrderbookError::NotOracle)]
    pub oracle: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
}

/// RULES 9: on a test network the oracle authority writes the mark of a market
/// bound to no source, within the market's move limit and publish gap, never
/// ahead of the rollup's clock.
pub fn publish_price(
    ctx: Context<PublishPrice>,
    market_id: u8,
    price: u64,
    publish_time: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "publish_price")?;
    let now = Clock::get()?.unix_timestamp;
    let market = load::<MarketData>(&ctx.accounts.market, Scope::Market(market_id))?;
    let mut feed = load_mut::<PriceData>(&ctx.accounts.price_feed, Scope::Market(market_id))?;
    require_unbound(&feed)?;
    engine_publish(&mut feed.price, &market.params, price, publish_time, now).map_err(engine)
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ResetPrice<'info> {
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
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
}

/// RULES 9: a test network's reset of a market bound to no source. It skips the
/// move limit and the publish gap, never stamps ahead of the rollup's clock, and
/// puts the market in reduce-only status until `resume_market`. A paused market
/// stays paused: a reset never opens what the admin closed.
pub fn reset_price(
    ctx: Context<ResetPrice>,
    market_id: u8,
    price: u64,
    publish_time: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "reset_price")?;
    let now = Clock::get()?.unix_timestamp;
    let mut market = load_mut::<MarketData>(&ctx.accounts.market, Scope::Market(market_id))?;
    let mut feed = load_mut::<PriceData>(&ctx.accounts.price_feed, Scope::Market(market_id))?;
    reset(&mut market, &mut feed, price, publish_time, now)
}

/// What `reset_price` writes to a market's accounts, once they are loaded.
pub(crate) fn reset(
    market: &mut MarketData,
    feed: &mut PriceData,
    price: u64,
    publish_time: i64,
    now: i64,
) -> Result<()> {
    require_unbound(feed)?;
    let was_paused = market.params.status == STATUS_PAUSED;
    engine_reset(
        &mut feed.price,
        &mut market.params,
        price,
        publish_time,
        now,
    )
    .map_err(engine)?;
    if was_paused {
        market.params.status = STATUS_PAUSED;
    }
    Ok(())
}
