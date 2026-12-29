//! The dead-feed wind-down (`docs/next-layout/05-markets-risk-funding-and-sessions.md`,
//! 7.9): a perp market whose feed has stopped is closed at one settlement price, by the
//! admin or, after twice the silence, by anyone, and anyone then settles each seat on it
//! at that price. The engine owns the money rule
//! (`noirwire_orderbook_engine::wind_down`); these calls load the accounts, check the
//! signer and the gate, and keep the funding clock and the risk row in step.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::program::set_return_data;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    settle_wound_down as engine_settle_wound_down, settlement_debt_marks,
    start_wind_down as engine_start_wind_down, DeadFeed, GroupWaits, Journal, JournalEntry,
    LossTally, RiskRow, Starter,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::trading::publish_open_interest;
use crate::instructions::v4_funding::{
    move_house, named_ext, settle_market, HouseCount, MarketExtData, MARKET_EXT_SEED,
};
use crate::instructions::v4_liquidation::{mark_debts, require_markable_pages};
use crate::instructions::v4_loss::{
    liquidation_rules, profit_wait_of, record_liquidation, LiquidationLoss,
};
use crate::instructions::v4_sessions::stored_row;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::magicblock_oracle;
use crate::market::MarketAccounts;
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, PriceData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, PRICE_SEED,
};
use crate::v4::{
    mirror_market, page_of, refresh_row, PageStamp, Root4Data, Stats4Data, GROUP_CAPS, RISK_SEED,
    ROOT4_SEED, STATS4_SEED, WIND_DOWN,
};

/// The journal entries one settlement writes: the seat, the insurance seat and the fee
/// seat.
const SETTLEMENT_JOURNAL_ENTRIES: usize = 3;

/// The most seats a range's return data names, four bytes each, within the 1,024 bytes
/// return data holds.
const PASSED_OVER_REPORTED: usize = 256;

/// The accounts of `start_wind_down_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct StartWindDownV4<'info> {
    /// The exchange's admin starts after `dead_after` at a price inside the move band;
    /// any other signer after twice that, at the last accepted mark.
    pub starter: Signer<'info>,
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
    /// CHECK: Must be the account the market's feed is bound to (`WrongPriceAccount`), and
    /// must hold an observation `magicblock_oracle::read` reads, unless the market is a test
    /// network's bound to no source.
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

/// On the next layout, while bit 14 is set: winds market `market_id` down at `price`, in
/// quote atoms a lot. The admin starts after `dead_after` seconds of silence at any price
/// inside the move band; anyone else after twice that, at the last accepted mark only, and
/// never while the exchange is paused. Refused, changing nothing, with
/// `FeatureGateClosed` while bit 14 is clear, `ExchangePaused` for another signer while
/// the exchange is paused, `MarketExtMissing` for a market with no extension,
/// `WrongPriceAccount` unless the oracle account is the one the feed is bound to, the
/// read's own error when that account holds no observation that can be read, and then as
/// the engine's `start_wind_down` refuses: `WindDownState`, `WindDownEarly`,
/// `WindDownPrice`. The funding clock is settled first, the market
/// becomes paused for good and its risk row is rewritten with the price as its mark and
/// `wound_down` 1, so every seat is valued at the price wherever the row is read, and
/// without a debt or owing mark: its legs are settled at the price, never at a mark, and its
/// settling holds profit until the last of them (`docs/next-layout/08-loss-bounds.md`,
/// 2.5 and 4.5). The feed account is not written. The admin's start runs while the
/// exchange is paused.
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
    let starter = starter_of(accounts)?;
    let ext = named_ext(&root, Some(&*accounts.market_ext), market_id)?
        .ok_or(OrderbookError::MarketExtMissing)?;
    let feed = dead_feed(accounts, root.dead_after, market_id, now)?;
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
        engine_start_wind_down(
            &mut loaded.as_engine(),
            &mut record.wind_down,
            &feed,
            price,
            starter,
        )
        .map_err(engine)?;
    }
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
        root.page_stamp(),
    )?;
    refresh_row(
        &accounts.risk_page,
        market_id,
        now,
        root.page_stamp(),
        |row| Ok(wound_down_row(row, price)),
    )
}

/// `row` as a wind-down at `price` leaves it: wound down, with the price as its mark,
/// which every later write of the row keeps (`RiskRow::mirrored`), beside the dead feed's
/// publish time, so the mark is never fresh; and without a debt or owing mark, since its
/// legs are settled at the price, never at a mark.
pub(crate) fn wound_down_row(row: RiskRow, price: u64) -> RiskRow {
    RiskRow {
        debt_waits: 0,
        owing: 0,
        wound_down: 1,
        mark: price,
        ..row
    }
}

/// Who the signer starting a wind-down is to the engine: the exchange's admin, or anyone
/// else, who is refused while the exchange is paused.
fn starter_of(accounts: &StartWindDownV4) -> Result<Starter> {
    if accounts.starter.key() == accounts.exchange.admin {
        return Ok(Starter::Admin);
    }
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    Ok(Starter::Anyone)
}

/// What the start reads of the feed at `now`: the newest observation its source gave, the
/// one the bound oracle account holds, when its last incident opened, and the session its
/// risk row stores. Only the bound account is taken, so no other account can hide an
/// observation the feed still publishes, and a read that fails refuses the start with its
/// own error. A test network's market bound to no source has no account to read.
fn dead_feed(
    accounts: &StartWindDownV4,
    dead_after: u32,
    market_id: u8,
    now: i64,
) -> Result<DeadFeed> {
    let feed = load::<PriceData>(&accounts.price_feed, Scope::Market(market_id))?;
    let bound = Pubkey::new_from_array(feed.binding.account);
    let oracle_price = &accounts.oracle_price;
    require_keys_eq!(*oracle_price.key, bound, OrderbookError::WrongPriceAccount);
    let bound_to_nothing = cfg!(feature = "test-oracle") && feed.binding.account == [0; 32];
    let observed_publish_time = if bound_to_nothing {
        None
    } else {
        Some(magicblock_oracle::read(oracle_price, &bound, feed.binding.expo)?.publish_time)
    };
    let row = stored_row(&accounts.risk_page, market_id)?;
    Ok(DeadFeed {
        now,
        dead_after,
        source_publish_time: feed.source.publish_time,
        observed_publish_time,
        incident_since: feed.incident.since,
        session: row.session,
        session_changed_at: row.session_changed_at,
    })
}

/// The accounts of `settle_wound_down_v4` and `settle_wound_down_range_v4`. The remaining
/// accounts are the risk pages by rising page number, the market's own writable: that page
/// alone while bit 11 is clear and every perp market's page while it is set, each writable
/// while bit 12 is set, for the debt marks (`mark_debts`); then, once the pool is on, the
/// sidecar and all eight pool pages, writable.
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
}

/// Anyone, on the next layout: settles seat `seat` on the wound-down market `market_id` at
/// its settlement price, as the engine's `settle_wound_down` does, with no fee and no
/// reward. The market's open interest is published in the public statistics, and the
/// settled seat takes the wait bits of the groups that wait (`settled`). With bit 11 set
/// the insurance seat pays at most the room of the market's group.
/// The market's risk row is rewritten and takes the insurance spend, and a shortfall
/// recorded under the cap marks it. With bit 12 set, a settlement that leaves the seat's
/// cross account a debt marks the rows of the markets of its other legs, wound-down legs
/// aside, as a takeover does (`debt_waits` where no leg may act, else `owing`), and every
/// risk page named must be writable (`DebtMarkUnnamed`, before any seat is valued); a leg
/// no price values, such as one on a dislocated feed, is never an error. A seat that
/// holds nothing on the market is a success that changes nothing. Refused with
/// `MarketExtMissing` for a market with no extension and `WindDownState` for a market not
/// wound down. The market's record admits it, not bit 14, so clearing the bit never
/// strands a wind-down already started, and it runs while the exchange is paused, as a
/// liquidation does.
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
    let (loss, stamp, _) = settled(
        accounts,
        remaining,
        market_id,
        |_| core::iter::once(seat),
        false,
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
        stamp,
    )?;
    record_liquidation(page, market_id, now, stamp, &loss)?;
    mark_debts(remaining, now, stamp, loss.debt_marks())
}

/// `settle_wound_down_v4` for each seat of `start..start + count` the ledger holds, in
/// order, with one group room shared by them all, so a keeper settles a table of thousands
/// in calls that fit the compute limit. A seat the engine refuses alone, for its own
/// numbers, which it leaves as it was, is passed over: the call logs
/// `seat <n> not settled: <error>`, settles the rest, and returns the seats it passed over
/// in its return data. Any other refusal, such as a broken invariant, fails the whole call.
pub fn settle_wound_down_range_v4(
    ctx: Context<SettleWoundDownV4>,
    market_id: u8,
    start: u32,
    count: u16,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "settle_wound_down_range_v4")?;
    let passed_over = settle_wound_down_range(
        ctx.accounts,
        ctx.remaining_accounts,
        market_id,
        start,
        count,
        Clock::get()?.unix_timestamp,
    )?;
    publish_passed_over(&passed_over);
    Ok(())
}

/// `settle_wound_down_range_v4` at `now`.
pub(crate) fn settle_wound_down_range(
    accounts: &SettleWoundDownV4,
    remaining: &[AccountInfo],
    market_id: u8,
    start: u32,
    count: u16,
    now: i64,
) -> Result<Vec<u32>> {
    let (loss, stamp, passed_over) = settled(
        accounts,
        remaining,
        market_id,
        |seats| seats_in_range(seats, start, count),
        true,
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
        stamp,
    )?;
    record_liquidation(page, market_id, now, stamp, &loss)?;
    mark_debts(remaining, now, stamp, loss.debt_marks())?;
    Ok(passed_over)
}

/// The seats a range passed over as its return data: the first `PASSED_OVER_REPORTED`,
/// each a u32 little endian; nothing when it passed over none.
fn publish_passed_over(passed_over: &[u32]) {
    if passed_over.is_empty() {
        return;
    }
    let bytes: Vec<u8> = passed_over
        .iter()
        .take(PASSED_OVER_REPORTED)
        .flat_map(|seat| seat.to_le_bytes())
        .collect();
    set_return_data(&bytes);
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
/// the ledger's length settled in turn. With `pass_over` a seat the engine refuses alone,
/// which it leaves as it was, is logged and passed over; without, its refusal is the
/// call's. While the group caps are on, every perp market's row is read once: the seats
/// take the wait bits of the groups that wait (`RiskTable::group_waits`), and else, as the
/// other pages are not named, every group. With the debt marks on, every risk page must be
/// writable and each seat a settlement closed a position of is checked for the markets it
/// is left in debt on (`settlement_debt_marks`). The market's open interest is published.
/// Returns what the market's row records, those markets among it, the page stamp and the
/// seats passed over. Every account it loads is let go before it returns.
fn settled<I: Iterator<Item = u32>>(
    accounts: &SettleWoundDownV4,
    remaining: &[AccountInfo],
    market_id: u8,
    seats: impl FnOnce(usize) -> I,
    pass_over: bool,
    now: i64,
) -> Result<(LiquidationLoss, PageStamp, Vec<u32>)> {
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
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
    require_markable_pages(pages, &rules)?;
    // Only with the group caps on does the call name every perp market's page.
    let every_row = match root.require_open(GROUP_CAPS) {
        Ok(()) => {
            let mut rows = RiskTable::next_layout().with_gaps(root.gap_bps);
            rows.set(market_id, loaded.risk())?;
            rows.add_pages(pages, root.created_mask, root.perp_mask, Some(market_id))?;
            Some(rows)
        }
        Err(_) => None,
    };
    let debt_rows = every_row.as_ref().filter(|_| rules.debt_marks.is_some());
    let waits = match &every_row {
        Some(rows) => rows.group_waits(root.perp_mask, now, profit_wait_of(&root))?,
        None => GroupWaits::UNKNOWN,
    };
    let mut pool = every_seat_pool(root.home_pages, pool_accounts, ledger.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    if let Some(store) = overflow.as_mut() {
        store.set_group_waits(waits);
    }
    let house = HouseCount::before(&accounts.root4, &ledger.seats, overflow.as_ref(), market_id)?;
    let mut room = rules.insurance_room;
    let mut tally = LossTally::default();
    let mut uncovered = 0u64;
    let mut passed_over = Vec::new();
    {
        let mut entries = vec![JournalEntry::zeroed(); SETTLEMENT_JOURNAL_ENTRIES];
        let mut journal = Journal::new(&mut entries);
        let mut record = load_mut::<MarketExtData>(ext, scope)?;
        let mut market = loaded.as_engine();
        for seat in seats(ledger.seats.len()) {
            let settlement = match engine_settle_wound_down(
                &mut ledger.engine(),
                &mut market,
                &mut journal,
                overflow.as_mut(),
                &mut record.wind_down,
                seat,
                room,
            )
            .map_err(engine)?
            {
                Ok(settlement) => settlement,
                Err(refused) if pass_over => {
                    msg!("seat {} not settled: {:?}", seat, refused);
                    passed_over.push(seat);
                    continue;
                }
                Err(refused) => return Err(engine(refused)),
            };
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
            if let Some(rows) = debt_rows.filter(|_| settlement.base != 0) {
                let marks = settlement_debt_marks(
                    &ledger.seats,
                    overflow.as_ref(),
                    &rows.markets,
                    usize::from(market_id),
                    seat,
                    now,
                    &rules,
                )
                .map_err(engine)?;
                tally.debt_waits |= marks.debt_waits;
                tally.owing |= marks.owing;
            }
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
    publish_open_interest(
        &mut *load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?,
        market_id,
        loaded.as_engine().book.open_interest,
    )?;
    let loss = LiquidationLoss {
        tally,
        capped: rules.insurance_room.is_some() && uncovered > 0,
    };
    Ok((loss, root.page_stamp(), passed_over))
}
