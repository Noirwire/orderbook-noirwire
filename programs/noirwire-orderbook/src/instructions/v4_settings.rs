//! The next layout's market settings: the admin changes a market's limits and its access
//! switches. A change of the margins follows the leverage rule of
//! `docs/next-layout/05-markets-risk-funding-and-sessions.md` 5.3, and the market's risk
//! row is set from the new settings in the same instruction.

use anchor_lang::prelude::*;

use crate::errors::engine;
use crate::instructions::access::switch_next_access;
use crate::instructions::setup::{MarketLimits, UpdateMarket};
use crate::instructions::v4_markets::AdministerMarketV4;
use crate::instructions::v4_sizing::check_limits_change;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, Scope};
use crate::state::{MarketData, PriceData};
use crate::v4::{mirror_market, Root4Data};

/// `update_market_v2` on the next layout: the same limits under the same bounds, and a
/// change of the margins only while the market is reduce-only or paused, with maintenance
/// rising by at most `MAX_MM_RISE_BPS`, once until the market is resumed
/// (`LeverageChangeUnsafe`). The price age, the
/// margins and the status the row mirrors are set in the market's risk row in the same
/// instruction, so the next order on any market is margined with them. A market with an
/// extension names it writable, with its book writable, and its funding clock is settled
/// before the change, so a step that ended is charged with the interval, the price age and
/// the cap it ended under. While the sizing check is on, a perp market's new limits must
/// pass the margin rule and the group rule (`docs/next-layout/08-loss-bounds.md`, 2.4),
/// read from the ledger and the risk pages of every perp market named after the fixed
/// accounts; with it off no account is named there.
pub fn update_market_v4(
    ctx: Context<AdministerMarketV4>,
    market_id: u8,
    limits: MarketLimits,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "update_market_v4")?;
    let now = crate::instructions::v4_funding::settle_named(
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
        let before = market.params;
        market
            .params
            .change_leverage(limits.im_bps, limits.mm_bps)
            .map_err(engine)?;
        limits.apply_to(&mut market.params)?;
        let mark = load::<PriceData>(&accounts.price_feed, scope)?.price.price;
        check_limits_change(
            &*load::<Root4Data>(&accounts.root4, Scope::Global)?,
            &accounts.exchange,
            ctx.remaining_accounts,
            market_id,
            mark,
            &before,
            &market.params,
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

/// `set_market_access` on the next layout: the same switches of a perp market's maker list
/// and taker list. With the maker list off, which is how a market is created on the next
/// layout, any seat may rest orders there. No risk row holds either switch. A list is not
/// switched on for an id of 8 or more (`AccessListUnavailable`), since a seat's lists name
/// ids 0 to 7 alone.
pub fn set_market_access_v4(
    ctx: Context<UpdateMarket>,
    market_id: u8,
    makers_listed: bool,
    takers_listed: bool,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_market_access_v4")?;
    switch_next_access(
        &ctx.accounts.market,
        market_id,
        makers_listed,
        takers_listed,
    )
}
