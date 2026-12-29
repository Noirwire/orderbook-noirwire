//! Market sessions on the next layout. A stock or metal market with an extension can be
//! closed and opened again by the admin or by the session authority the root record
//! names; a crypto or index market is always open. The session is stored on the market's
//! extension, for its funding clock, and in its risk row, where `place_order_v4` reads it:
//! while closed, an order that is not reduce-only is refused and a reduce-only order runs
//! with each fill only shrinking its maker; `fire_triggers_v4` reads it the same way, a
//! fired exit being reduce-only. Cancels, withdrawals, exit settings and liquidations do
//! not read the session. The clock counts no second while the session is closed, so
//! funding stops with no base rate and no imbalance part, and nothing of the closed span
//! is charged after the reopening.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    change_session, risk_location, risk_row, EngineError, RiskRow, SESSION_CLOSED,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::v4_funding::{ClockCall, MarketExtData};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, ready_data, Scope};
use crate::state::{
    BookData, Exchange, MarketData, PriceData, RollupAccount, BOOK_SEED, EXCHANGE_SEED,
    MARKET_SEED, PRICE_SEED,
};
use crate::v4::{page_of, refresh_row, RiskPageData, Root4Data, RISK_SEED, ROOT4_SEED, SESSIONS};

use super::v4_funding::MARKET_EXT_SEED;

/// The session stored in `market_id`'s risk row, read from its page among `pages`.
pub(crate) fn stored_session(pages: &[AccountInfo], market_id: u8) -> Result<u8> {
    Ok(stored_row(page_of(pages, market_id)?, market_id)?.session)
}

/// `market_id`'s risk row, read from `page`, which must be the page that holds it.
pub(crate) fn stored_row(page: &AccountInfo, market_id: u8) -> Result<RiskRow> {
    let (page_id, _) = risk_location(market_id).ok_or(engine(EngineError::RiskRowMissing))?;
    let data = ready_data(
        page,
        Scope::Market(page_id),
        RiskPageData::TAG,
        RiskPageData::SEED,
        RiskPageData::LEN,
    )?;
    risk_row(&data, market_id).map_err(engine)
}

/// The accounts of `set_session_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct SetSessionV4<'info> {
    pub authority: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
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

/// Sets the session of a market with an extension to `session`, open or closed. Signed
/// by the admin or by the root record's session authority (`SessionSignerInvalid`
/// otherwise). Closing needs `SESSIONS` (`FeatureGateClosed`), and only a stock or metal
/// market closes (`SessionNotAllowed`); opening is never gated, so no market is ever stuck
/// closed. A change to the session the market has is `SessionTransitionInvalid`. A close
/// reads no price: one sent at a stale, unhealthy or paused mark is recorded, and the
/// market has no frozen mark until a print no older than `max_price_age` at the close
/// reaches its row (05 7.1). The funding clock is settled up to now before the change, and
/// the market's risk row takes the session and the time of the change. It runs while the
/// exchange is paused. A wound-down market is `WindDownState`.
pub fn set_session_v4(ctx: Context<SetSessionV4>, market_id: u8, session: u8) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_session_v4")?;
    set_session(ctx.accounts, market_id, session, None)
}

/// `set_session_v4` past its layout gate, at `at`, or with `None` at the time the clock
/// gives once the signer and the market have been checked.
pub(crate) fn set_session(
    accounts: &SetSessionV4,
    market_id: u8,
    session: u8,
    at: impl Into<Option<i64>>,
) -> Result<()> {
    let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let signer = accounts.authority.key();
    let delegated =
        root.session_authority != [0; 32] && signer.to_bytes() == root.session_authority;
    require!(
        signer == accounts.exchange.admin || delegated,
        OrderbookError::SessionSignerInvalid
    );
    if session == SESSION_CLOSED {
        root.require_open(SESSIONS)?;
    }
    let scope = Scope::Market(market_id);
    let market = load::<MarketData>(&accounts.market, scope)?;
    let feed = load::<PriceData>(&accounts.price_feed, scope)?;
    let mut book = load_mut::<BookData>(&accounts.book, scope)?;
    let mut ext = load_mut::<MarketExtData>(&accounts.market_ext, scope)?;
    ext.require_not_wound_down()?;
    let now = match at.into() {
        Some(now) => now,
        None => Clock::get()?.unix_timestamp,
    };
    let call = ClockCall::of(&root, &accounts.exchange, now);
    let inputs = ext.inputs(&market.params, &feed.price, call);
    let asset_class = ext.asset_class;
    change_session(
        &mut ext.clock,
        &mut book.book.header,
        &inputs,
        now,
        call.rule_on,
        asset_class,
        session,
    )
    .map_err(engine)?;
    ext.funding_index = book.book.header.funding_index;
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
                session,
                session_changed_at: now,
                ..row
            })
        },
    )
}

/// The accounts of `set_session_authority_v4`.
#[derive(Accounts)]
pub struct SetSessionAuthorityV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// Admin only: names the key that may set sessions besides the admin, or none with the
/// default key. It writes the root record's `session_authority` and nothing else.
pub fn set_session_authority_v4(
    ctx: Context<SetSessionAuthorityV4>,
    authority: Pubkey,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_session_authority_v4")?;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.session_authority = authority.to_bytes();
    Ok(())
}
