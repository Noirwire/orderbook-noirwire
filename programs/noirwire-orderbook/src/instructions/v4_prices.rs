//! The next layout's price instructions: each ends by setting the market's risk row from
//! the market's own accounts, so a row never holds a mark, a health or a status the
//! market no longer has.

use anchor_lang::prelude::*;

use crate::errors::OrderbookError;
use crate::instructions::price_source::{rebind_to_feed, sync_observed};
use crate::instructions::v4_funding::{
    named_ext_unless_wound_down, settle_ext, settle_named, ClockCall,
};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, Scope};
use crate::state::{
    BookData, Exchange, MarketData, PriceData, BOOK_SEED, EXCHANGE_SEED, MARKET_SEED, PRICE_SEED,
};
use crate::v4::{mirror_market, page_stamp_of, Root4Data, RISK_SEED, ROOT4_SEED};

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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// `sync_price` on the next layout: the same reading of the bound price account and the
/// same price rules, and whatever the sync changed of the market's mark, health or status
/// is set in the market's risk row in the same instruction. A refusal writes nothing. A
/// market with an extension is named with it after these accounts, and with its book
/// writable: its funding clock is settled with the mark before the sync, so each step is
/// charged at the mark in force when it ended (`v4_funding`). A wound-down market is
/// `WindDownState`.
pub fn sync_price_v4(ctx: Context<SyncPriceV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "sync_price_v4")?;
    let (now, stamp) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        let ext = named_ext_unless_wound_down(&root, ctx.remaining_accounts.first(), market_id)?;
        let now = Clock::get()?.unix_timestamp;
        let scope = Scope::Market(market_id);
        let mut market = load_mut::<MarketData>(&accounts.market, scope)?;
        let mut feed = load_mut::<PriceData>(&accounts.price_feed, scope)?;
        if let Some(ext) = ext {
            require!(
                accounts.book.is_writable,
                anchor_lang::error::ErrorCode::ConstraintMut
            );
            let mut book = load_mut::<BookData>(&accounts.book, scope)?;
            settle_ext(
                ext,
                ClockCall::of(&root, &accounts.exchange, now),
                market_id,
                &market.params,
                &feed.price,
                &mut book.book.header,
            )?;
        }
        sync_observed(&accounts.oracle_price, &mut feed, &mut market.params, now)?;
        (now, root.page_stamp())
    };
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
        stamp,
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Read only while the root record lists an extension for the market, and then
    /// checked by the loader against its seeds, tag, size, readiness and market id and
    /// required writable (`settle_market`).
    pub market_ext: UncheckedAccount<'info>,
}

/// `set_price_source_v2` on the next layout: the same rebind of a paused market, and its
/// health and mark are set in the market's risk row in the same instruction. A market with
/// an extension names it writable, and its funding clock is settled before the rebind.
pub fn set_price_source_v4(ctx: Context<SetPriceSourceV4>, market_id: u8, feed: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_price_source_v4")?;
    let now = settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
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
        page_stamp_of(&accounts.root4)?,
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Read only while the root record lists an extension for the market, and then
    /// checked by the loader against its seeds, tag, size, readiness and market id and
    /// required writable (`settle_market`).
    pub market_ext: UncheckedAccount<'info>,
}

/// `reset_price` on the next layout, a test network's build only: the same reset of a
/// market bound to no source, and the new mark and status are set in the market's risk
/// row in the same instruction. A market with an extension names it writable, with its
/// book writable, and its funding clock is settled before the reset.
#[cfg(feature = "test-oracle")]
pub fn reset_price_v4(
    ctx: Context<ResetPriceV4>,
    market_id: u8,
    price: u64,
    publish_time: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reset_price_v4")?;
    let now = settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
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
        page_stamp_of(&accounts.root4)?,
    )
}
