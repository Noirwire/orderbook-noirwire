//! The dead-feed wind-down (`docs/next-layout/05-markets-risk-funding-and-sessions.md`,
//! 7.9): the admin closes a perp market whose feed has stopped at one settlement price,
//! and anyone then settles each seat on it at that price. The engine owns the money rule
//! (`noirwire_orderbook_engine::wind_down`); these calls load the accounts, check the
//! signer and the gate, and keep the funding clock and the risk row in step.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    settle_wound_down as engine_settle_wound_down, start_wind_down as engine_start_wind_down,
    DeadFeed, Journal, JournalEntry, LossTally,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::v4_funding::{
    move_house, named_ext, settle_market, HouseCount, MarketExtData, MARKET_EXT_SEED,
};
use crate::instructions::v4_loss::{liquidation_rules, record_liquidation, LiquidationLoss};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::magicblock_oracle;
use crate::market::MarketAccounts;
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::state::{
    Exchange, PriceData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED,
};
use crate::v4::{mirror_market, page_of, Root4Data, RISK_SEED, ROOT4_SEED, WIND_DOWN};

/// The journal entries one settlement writes: the seat, the insurance seat and the fee
/// seat.
const SETTLEMENT_JOURNAL_ENTRIES: usize = 3;

/// The accounts of `start_wind_down_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct StartWindDownV4<'info> {
    pub admin: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Must be the account the market's feed is bound to (`WrongPriceAccount`); its
    /// observation is read by `magicblock_oracle::read` when it holds one that can be read.
    pub oracle_price: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id,
    /// and named in the root record (`MarketExtMissing`).
    #[account(mut, seeds = [MARKET_EXT_SEED, &[market_id]], bump)]
    pub market_ext: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// Admin only, on the next layout, while bit 14 is set: winds market `market_id` down at
/// `price`, in quote atoms a lot. Refused, changing nothing, with `FeatureGateClosed`
/// while bit 14 is clear, `NotAdmin` for another signer, `MarketExtMissing` for a market
/// with no extension, `WrongPriceAccount` unless the oracle account is the one the feed is
/// bound to, and then as the engine's `start_wind_down` refuses: `WindDownState`,
/// `WindDownEarly`, `WindDownPrice`. The funding clock is settled first, the market
/// becomes paused for good and its risk row is rewritten. It runs while the exchange is
/// paused.
pub fn start_wind_down_v4(ctx: Context<StartWindDownV4>, market_id: u8, price: u64) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "start_wind_down_v4")?;
    start_wind_down(ctx.accounts, market_id, price, Clock::get()?.unix_timestamp)
}

/// `start_wind_down_v4` at `now`.
pub(crate) fn start_wind_down(
    accounts: &StartWindDownV4,
    market_id: u8,
    price: u64,
    now: i64,
) -> Result<()> {
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.require_open(WIND_DOWN)?;
    require_keys_eq!(
        accounts.admin.key(),
        accounts.exchange.admin,
        OrderbookError::NotAdmin
    );
    let ext = named_ext(&root, Some(&*accounts.market_ext), market_id)?
        .ok_or(OrderbookError::MarketExtMissing)?;
    let feed = dead_feed(
        &accounts.price_feed,
        &accounts.oracle_price,
        root.dead_after,
        market_id,
        now,
    )?;
    {
        let mut loaded = MarketAccounts::load(
            &accounts.market,
            &accounts.book,
            &accounts.price_feed,
            market_id,
        )?;
        settle_market(
            &accounts.root4,
            ext,
            &accounts.exchange,
            &accounts.book,
            market_id,
            &mut loaded,
            now,
        )?;
        let mut record = load_mut::<MarketExtData>(ext, Scope::Market(market_id))?;
        engine_start_wind_down(&mut loaded.as_engine(), &mut record.wind_down, &feed, price)
            .map_err(engine)?;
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

/// What the start reads of the feed at `now`: the newest observation its source gave, and
/// the one the bound oracle account holds, left out when it holds none that can be read.
/// Only the bound account is taken, so no other account can hide an observation the feed
/// still publishes.
fn dead_feed(
    price_feed: &AccountInfo,
    oracle_price: &AccountInfo,
    dead_after: u32,
    market_id: u8,
    now: i64,
) -> Result<DeadFeed> {
    let feed = load::<PriceData>(price_feed, Scope::Market(market_id))?;
    let bound = Pubkey::new_from_array(feed.binding.account);
    require_keys_eq!(*oracle_price.key, bound, OrderbookError::WrongPriceAccount);
    let observed = magicblock_oracle::read(oracle_price, &bound, feed.binding.expo).ok();
    Ok(DeadFeed {
        now,
        dead_after,
        source_publish_time: feed.source.publish_time,
        observed_publish_time: observed.map(|observation| observation.publish_time),
    })
}

/// The accounts of `settle_wound_down_v4` and `settle_wound_down_range_v4`. The remaining
/// accounts are the risk pages by rising page number, the market's own writable: that page
/// alone while bit 11 is clear and every perp market's page while it is set; then, once
/// the pool is on, the sidecar and all eight pool pages, writable.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct SettleWoundDownV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id,
    /// and named in the root record (`MarketExtMissing`).
    #[account(mut, seeds = [MARKET_EXT_SEED, &[market_id]], bump)]
    pub market_ext: UncheckedAccount<'info>,
}

/// Anyone, on the next layout, while bit 14 is set: settles seat `seat` on the wound-down
/// market `market_id` at its settlement price, as the engine's `settle_wound_down` does,
/// with no fee and no reward. With bit 11 set the insurance seat pays at most the room of
/// the market's group. The market's risk row is rewritten and takes the insurance spend,
/// and a shortfall recorded under the cap marks it. A seat that holds nothing on the market
/// is a success that changes nothing. Refused with `ExchangePaused` while the exchange is
/// paused, `FeatureGateClosed` while bit 14 is clear, `MarketExtMissing` for a market with
/// no extension and `WindDownState` for a market not wound down.
pub fn settle_wound_down_v4(
    ctx: Context<SettleWoundDownV4>,
    market_id: u8,
    seat: u32,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "settle_wound_down_v4")?;
    settle_wound_down(
        ctx.accounts,
        ctx.remaining_accounts,
        market_id,
        seat,
        Clock::get()?.unix_timestamp,
    )
}

/// `settle_wound_down_v4` at `now`.
pub(crate) fn settle_wound_down(
    accounts: &SettleWoundDownV4,
    remaining: &[AccountInfo],
    market_id: u8,
    seat: u32,
    now: i64,
) -> Result<()> {
    let loss = settled(
        accounts,
        remaining,
        market_id,
        |_| core::iter::once(seat),
        now,
    )?;
    let page = page_of(remaining, market_id)?;
    mirror_market(
        page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
    )?;
    record_liquidation(page, market_id, now, &loss)
}

/// `settle_wound_down_v4` for each seat of `start..start + count` the ledger holds, in
/// order, with one group room shared by them all, so a keeper settles a table of thousands
/// in calls that fit the compute limit.
pub fn settle_wound_down_range_v4(
    ctx: Context<SettleWoundDownV4>,
    market_id: u8,
    start: u32,
    count: u16,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "settle_wound_down_range_v4")?;
    settle_wound_down_range(
        ctx.accounts,
        ctx.remaining_accounts,
        market_id,
        start,
        count,
        Clock::get()?.unix_timestamp,
    )
}

/// `settle_wound_down_range_v4` at `now`.
pub(crate) fn settle_wound_down_range(
    accounts: &SettleWoundDownV4,
    remaining: &[AccountInfo],
    market_id: u8,
    start: u32,
    count: u16,
    now: i64,
) -> Result<()> {
    let loss = settled(
        accounts,
        remaining,
        market_id,
        |seats| seats_in_range(seats, start, count),
        now,
    )?;
    let page = page_of(remaining, market_id)?;
    mirror_market(
        page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
    )?;
    record_liquidation(page, market_id, now, &loss)
}

/// Each seat of `start..start + count` a ledger of `seats` seats holds.
fn seats_in_range(seats: usize, start: u32, count: u16) -> core::ops::Range<u32> {
    let end = start
        .saturating_add(u32::from(count))
        .min(u32::try_from(seats).unwrap_or(u32::MAX));
    start..end
}

/// What both settlements do around the engine: the checks, the funding clock settled at
/// `now` and the house seat counted around the engine work, the group room read once and
/// lowered by what each settlement's insurance seat paid, and the seats `seats` gives for
/// the ledger's length settled in turn. Returns what the market's row records. Every
/// account it loads is let go before it returns.
fn settled<I: Iterator<Item = u32>>(
    accounts: &SettleWoundDownV4,
    remaining: &[AccountInfo],
    market_id: u8,
    seats: impl FnOnce(usize) -> I,
    now: i64,
) -> Result<LiquidationLoss> {
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.require_open(WIND_DOWN)?;
    let scope = Scope::Market(market_id);
    let ext = named_ext(&root, Some(&*accounts.market_ext), market_id)?
        .ok_or(OrderbookError::MarketExtMissing)?;
    require!(
        load::<MarketExtData>(ext, scope)?.wind_down.price != 0,
        OrderbookError::WindDownState
    );
    let (pages, pool_accounts) = split_remaining(remaining, root.home_pages);
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    settle_market(
        &accounts.root4,
        ext,
        &accounts.exchange,
        &accounts.book,
        market_id,
        &mut loaded,
        now,
    )?;
    let insurance = ledger.seats.get(1).map_or(0, |seat| seat.collateral);
    let rules = liquidation_rules(&root, pages, market_id, insurance)?;
    let mut pool = every_seat_pool(root.home_pages, pool_accounts, ledger.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    let house = HouseCount::before(&accounts.root4, &ledger.seats, overflow.as_ref(), market_id)?;
    let mut room = rules.insurance_room;
    let mut tally = LossTally::default();
    let mut uncovered = 0u64;
    {
        let mut entries = vec![JournalEntry::zeroed(); SETTLEMENT_JOURNAL_ENTRIES];
        let mut journal = Journal::new(&mut entries);
        let mut record = load_mut::<MarketExtData>(ext, scope)?;
        let mut market = loaded.as_engine();
        for seat in seats(ledger.seats.len()) {
            let settlement = engine_settle_wound_down(
                &mut ledger.engine(),
                &mut market,
                &mut journal,
                overflow.as_mut(),
                &mut record.wind_down,
                seat,
                room,
            )
            .map_err(engine)?;
            room = room
                .map(|left| left.checked_sub(settlement.insurance_paid))
                .map(|left| left.ok_or(OrderbookError::InvariantBroken))
                .transpose()?;
            tally.insurance_spent = tally
                .insurance_spent
                .checked_add(settlement.insurance_paid)
                .ok_or(OrderbookError::MathOverflow)?;
            uncovered = uncovered
                .checked_add(settlement.uncovered)
                .ok_or(OrderbookError::MathOverflow)?;
        }
    }
    let house_lots = house.moved(&ledger.seats, overflow.as_ref())?;
    move_house(
        &accounts.root4,
        ext,
        &accounts.exchange,
        market_id,
        &mut loaded,
        now,
        house_lots,
    )?;
    Ok(LiquidationLoss {
        tally,
        capped: rules.insurance_room.is_some() && uncovered > 0,
    })
}
