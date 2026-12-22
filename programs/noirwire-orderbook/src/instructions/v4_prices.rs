//! The next layout's price instructions: each ends by setting the market's risk row from
//! the market's own accounts, so a row never holds a mark, a health or a status the
//! market no longer has.

use anchor_lang::prelude::*;

use crate::errors::OrderbookError;
use crate::instructions::price_source::{rebind_to_feed, sync_observed};
use crate::layout::require_gate;
use crate::loader::{load_mut, Scope};
use crate::state::{
    BookData, Exchange, MarketData, PriceData, BOOK_SEED, EXCHANGE_SEED, MARKET_SEED, PRICE_SEED,
};
use crate::v4::{mirror_market, RISK_SEED};

#[cfg(feature = "test-oracle")]
use crate::instructions::oracle::reset;

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct SyncPriceV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Compared with the market's bound source account and read by
    /// `magicblock_oracle::read`.
    pub oracle_price: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// `sync_price` on the next layout: the same reading of the bound price account and the
/// same price rules, and whatever the sync changed of the market's mark, health or status
/// is set in the market's risk row in the same instruction. A refusal writes nothing.
pub fn sync_price_v4(ctx: Context<SyncPriceV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "sync_price_v4")?;
    let now = Clock::get()?.unix_timestamp;
    {
        let scope = Scope::Market(market_id);
        let mut market = load_mut::<MarketData>(&accounts.market, scope)?;
        let mut feed = load_mut::<PriceData>(&accounts.price_feed, scope)?;
        sync_observed(&accounts.oracle_price, &mut feed, &mut market.params, now)?;
    }
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
    )
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct SetPriceSourceV4<'info> {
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
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// `set_price_source_v2` on the next layout: the same rebind of a paused market, and its
/// health and mark are set in the market's risk row in the same instruction.
pub fn set_price_source_v4(ctx: Context<SetPriceSourceV4>, market_id: u8, feed: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_price_source_v4")?;
    let now = Clock::get()?.unix_timestamp;
    {
        let scope = Scope::Market(market_id);
        let mut market = load_mut::<MarketData>(&accounts.market, scope)?;
        let mut book = load_mut::<BookData>(&accounts.book, scope)?;
        rebind_to_feed(
            &mut market,
            &mut book,
            &accounts.price_feed,
            market_id,
            feed,
            now,
        )?;
    }
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
    )
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ResetPriceV4<'info> {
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
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// `reset_price` on the next layout, a test network's build only: the same reset of a
/// market bound to no source, and the new mark and status are set in the market's risk
/// row in the same instruction.
#[cfg(feature = "test-oracle")]
pub fn reset_price_v4(
    ctx: Context<ResetPriceV4>,
    market_id: u8,
    price: u64,
    publish_time: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reset_price_v4")?;
    let now = Clock::get()?.unix_timestamp;
    {
        let scope = Scope::Market(market_id);
        let mut market = load_mut::<MarketData>(&accounts.market, scope)?;
        let mut feed = load_mut::<PriceData>(&accounts.price_feed, scope)?;
        reset(&mut market, &mut feed, price, publish_time, now)?;
    }
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
    )
}
