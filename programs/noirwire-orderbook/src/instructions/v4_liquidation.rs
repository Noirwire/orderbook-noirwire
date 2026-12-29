//! The next layout's liquidations and the shortfall they can leave: taking over a
//! position under maintenance margin, covering a flat seat's debt, and lowering the
//! recorded shortfall to what flat seats still owe. Each lowers risk, so none reads the
//! feature gates or the pause flag.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    has_market, market_bit, reconcile_shortfall_named as engine_reconcile_named, DebtMarks,
    EngineError, LiquidationRequest, LossRules, MarketRisk, RiskRow, Trader, MARKET_IDS,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::trading::{
    key_call_of, liquidated_once, swept_accounts, swept_range, AccountsInput, Liquidation,
    LiquidationInput, RangeInput,
};
use crate::instructions::treasury::{every_perp_market, reconcile};
use crate::instructions::v4_funding::{move_house, HouseCount};
use crate::instructions::v4_loss::{
    cover_room, liquidation_rules, profit_wait_of, record_cover, record_liquidation,
    LiquidationLoss,
};
use crate::instructions::v4_trading::PlaceOrderV4;
use crate::layout::require_gate;
use crate::loader::{
    is_unready, load, load_market_mut, load_mut, load_next_ledger_mut, stated_market_id, Scope,
};
use crate::market::{exit_env, MarketAccounts};
use crate::pool::{every_seat_pool, named_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, MarketData, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED, RANGE_SEAT_UNITS,
};
use crate::v4::{
    mirror_market, named_pages, page_of, page_stamp_of, refresh_row, PageStamp, Root4Data,
    Stats4Data, RISK_SEED, ROOT4_SEED,
};
use crate::view::seated_index;
use noirwire_orderbook_engine::{
    cover_shortfall_range_with as engine_cover_range_with,
    cover_shortfall_with as engine_cover_with, LossTally,
};

/// `liquidate` on the next layout, with the accounts of `place_order_v4`. Every perp market
/// the root record names is valued from its risk row in a page the transaction passes,
/// which covers every market the target and the liquidator hold, and the liquidated market
/// from its own accounts. Every refusal that depends on the target is an outcome, as on
/// the current layout. It runs while the exchange is paused and while the core switch is
/// closed. The liquidated market's row is then rewritten from its accounts, in the same
/// instruction, so a shortfall the takeover recorded is in the row at once, and each
/// market the takeover left a debt on takes its mark (`mark_debts`). While profit waits,
/// a risk page named read only is refused before any seat is valued.
pub fn liquidate_v4(
    ctx: Context<PlaceOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    request: LiquidationInput,
) -> Result<()> {
    let LiquidationInput {
        target,
        size,
        worst_price,
    } = request;
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "liquidate_v4")?;
    let call = KeyedLiquidation {
        expires_at,
        replacement,
        client_order_id,
        market_id,
    };
    let (now, stamp, loss) =
        liquidated_v4(accounts, ctx.remaining_accounts, &call, |liquidation| {
            liquidated_once(
                liquidation,
                &LiquidationRequest {
                    target,
                    size,
                    worst_price,
                },
            )
        })?;
    let page = page_of(ctx.remaining_accounts, market_id)?;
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
    mark_debts(ctx.remaining_accounts, now, stamp, loss.debt_marks())
}

/// `liquidate_range` on the next layout: `liquidate_v4` tried against each seat of the
/// range in turn, with its accounts and valuation. Every target the sweep passes over
/// stays blind: only the liquidator's own takeovers, summed, are written.
pub fn liquidate_range_v4(
    ctx: Context<PlaceOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    request: RangeInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "liquidate_range_v4")?;
    let call = KeyedLiquidation {
        expires_at,
        replacement,
        client_order_id,
        market_id,
    };
    let (now, stamp, loss) =
        liquidated_v4(accounts, ctx.remaining_accounts, &call, |liquidation| {
            swept_range(liquidation, &request.to_engine())
        })?;
    let page = page_of(ctx.remaining_accounts, market_id)?;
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
    mark_debts(ctx.remaining_accounts, now, stamp, loss.debt_marks())
}

/// The account-wide sweep (docs/next-layout/02-money-margin-and-liquidation.md, 10.8):
/// the accounts of `liquidate_range_v4`, whose market is the one the call may take
/// positions over on. Each seat of the range is valued once from the risk rows for every
/// market it holds; a seat due a takeover on another market ends the call, which names
/// that seat and market in the liquidator's view for the next call to act on.
pub fn liquidate_accounts_v4(
    ctx: Context<PlaceOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    request: AccountsInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "liquidate_accounts_v4")?;
    let call = KeyedLiquidation {
        expires_at,
        replacement,
        client_order_id,
        market_id,
    };
    let (now, stamp, loss) =
        liquidated_v4(accounts, ctx.remaining_accounts, &call, |liquidation| {
            swept_accounts(liquidation, &request.to_engine())
        })?;
    let page = page_of(ctx.remaining_accounts, market_id)?;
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
    mark_debts(ctx.remaining_accounts, now, stamp, loss.debt_marks())
}

/// Marks the rows `marks` names, from the risk pages in `pages`: `debt_waits` on each
/// market where a takeover or a settlement left a debt no liquidation can record while
/// the market's mark may not act, and `owing` on each where it left one on a leg that may
/// still act (`docs/next-layout/08-loss-bounds.md`, 4.5). A page of such a market named
/// read only is `DebtMarkUnnamed`, before any mark is written.
pub(crate) fn mark_debts(
    pages: &[AccountInfo],
    now: i64,
    stamp: PageStamp,
    marks: DebtMarks,
) -> Result<()> {
    let marked = || {
        (0u8..)
            .take(MARKET_IDS)
            .filter(|id| has_market(marks.debt_waits | marks.owing, *id))
    };
    for id in marked() {
        require!(
            page_of(pages, id)?.is_writable,
            OrderbookError::DebtMarkUnnamed
        );
    }
    for id in marked() {
        refresh_row(page_of(pages, id)?, id, now, stamp, |row| {
            let row = RiskRow {
                debt_waits: row.debt_waits | u8::from(has_market(marks.debt_waits, id)),
                ..row
            };
            Ok(if has_market(marks.owing, id) {
                row.owed(now)
            } else {
                row
            })
        })?;
    }
    Ok(())
}

/// With the debt marks on, every risk page a liquidation or a wind-down's settlement
/// names must be writable, checked before any seat is valued (`DebtMarkUnnamed`), so that
/// the refusal depends on the call's accounts alone and says nothing about a target.
pub(crate) fn require_markable_pages(pages: &[AccountInfo], rules: &LossRules) -> Result<()> {
    require!(
        rules.debt_marks.is_none() || pages.iter().all(|page| page.is_writable),
        OrderbookError::DebtMarkUnnamed
    );
    Ok(())
}

/// The order key's part of a liquidation's arguments.
struct KeyedLiquidation {
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
}

/// What both next-layout liquidations do before and around the engine: the key is used,
/// the liquidator's seat found, and the risk table filled from the pages and the
/// liquidated market's own accounts; `liquidate` then runs against the engine. Returns
/// the clock. Every account it loads is let go before it returns.
fn liquidated_v4(
    accounts: &PlaceOrderV4<'_>,
    remaining: &[AccountInfo<'_>],
    call: &KeyedLiquidation,
    liquidate: impl FnOnce(&mut Liquidation<'_, '_, '_, '_>) -> Result<()>,
) -> Result<(i64, PageStamp, LiquidationLoss)> {
    let market_id = call.market_id;
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let home_pages = root.home_pages;
    let (pages, pool_accounts) = split_remaining(remaining, home_pages);
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        call.expires_at,
        &call.replacement,
    )?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let liquidator = Trader {
        seat: seated_index(&view, &ledger.seats)?,
        owner: &owner,
    };
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    crate::instructions::v4_funding::settle_market(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.book,
        market_id,
        &mut loaded,
        now,
    )?;
    let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;
    let risk = liquidation_table(&root, pages, market_id, loaded.risk())?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    if let Some(store) = overflow.as_mut() {
        store.set_group_waits(risk.group_waits(root.perp_mask, now, profit_wait_of(&root))?);
    }
    crate::instructions::v4_triggers::open_places(&accounts.root4, market_id, overflow.as_mut())?;
    let env = exit_env(&accounts.exchange, now, &risk.markets);
    let house = HouseCount::before(&accounts.root4, &ledger.seats, overflow.as_ref(), market_id)?;
    let insurance = ledger.seats.get(1).map_or(0, |seat| seat.collateral);
    let rules = liquidation_rules(&root, pages, market_id, insurance)?;
    require_markable_pages(pages, &rules)?;
    let recorded = loaded.risk().uncovered_shortfall;
    let mut liquidation = Liquidation {
        env: &env,
        liquidator,
        client_order_id: call.client_order_id,
        market_id,
        ledger: &mut ledger,
        loaded: &mut loaded,
        stats: &mut *stats,
        view: &mut view,
        overflow: overflow.as_mut(),
        rules,
        tally: LossTally::default(),
        seat_units: Some(RANGE_SEAT_UNITS),
    };
    liquidate(&mut liquidation)?;
    let tally = liquidation.tally;
    let loss = LiquidationLoss {
        tally,
        capped: rules.insurance_room.is_some() && loaded.risk().uncovered_shortfall > recorded,
    };
    let house_lots = house.moved(&ledger.seats, overflow.as_ref())?;
    move_house(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        market_id,
        &mut loaded,
        now,
        house_lots,
    )?;
    Ok((now, root.page_stamp(), loss))
}

/// The risk table a liquidation of `market_id` values its seats with: the market itself as
/// `traded`, read from its own accounts, and every other perp market the root record
/// names from its row in `pages`, with the planned gap of its group, at whose edge a leg
/// whose mark may not act is counted (`docs/next-layout/05-markets-risk-funding-and-sessions.md`,
/// 7.5, "Liquidations, as built").
fn liquidation_table(
    root: &Root4Data,
    pages: &[AccountInfo],
    market_id: u8,
    traded: MarketRisk,
) -> Result<RiskTable> {
    let mut risk = RiskTable::next_layout().with_gaps(root.gap_bps);
    risk.set(market_id, traded)?;
    if !has_market(root.created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    risk.add_pages(pages, root.created_mask, root.perp_mask, Some(market_id))?;
    Ok(risk)
}

/// The accounts of `cover_shortfall_v4` and `cover_shortfall_range_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct CoverShortfallV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Read for
    /// the page stamp of the row the cover writes.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// `cover_shortfall` on the next layout: the insurance seat, then the fee seat, pays a flat
/// seat's negative collateral, or a flat isolated slot's bucket debt, down to what the
/// market records, and the market's row takes the lowered record in the same instruction.
/// A seat that does not qualify changes nothing, so the call says nothing about it. The
/// remaining accounts, if any, are the sidecar and all eight pool pages; without them a
/// seat that holds a position in the pool or an isolated slot does not qualify.
pub fn cover_shortfall_v4(ctx: Context<CoverShortfallV4>, market_id: u8, seat: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cover_shortfall_v4")?;
    let room = cover_room(&accounts.risk_page, market_id)?;
    let (recorded, tally) = {
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut market = load_mut::<MarketData>(&accounts.market, Scope::Market(market_id))?;
        let mut pool = named_pool(ctx.remaining_accounts, ledger.seats.len(), true)?;
        let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
        let tally = engine_cover_with(
            &mut ledger.engine(),
            &mut market.params,
            overflow.as_mut(),
            seat,
            room,
        )
        .map_err(engine)?;
        (market.params.uncovered_shortfall, tally)
    };
    record_cover(
        &accounts.risk_page,
        market_id,
        Clock::get()?.unix_timestamp,
        page_stamp_of(&accounts.root4)?,
        recorded,
        tally.insurance_spent,
    )
}

/// `cover_shortfall_v4` for each seat of `start..start + count` that exists, with its
/// accounts, so a keeper can cover a table of thousands in calls that fit the compute
/// limit. The call returns nothing, so it says nothing about any seat.
pub fn cover_shortfall_range_v4(
    ctx: Context<CoverShortfallV4>,
    market_id: u8,
    start: u32,
    count: u16,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cover_shortfall_range_v4")?;
    let room = cover_room(&accounts.risk_page, market_id)?;
    let (recorded, tally) = {
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut market = load_mut::<MarketData>(&accounts.market, Scope::Market(market_id))?;
        let mut pool = named_pool(ctx.remaining_accounts, ledger.seats.len(), true)?;
        let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
        let tally = engine_cover_range_with(
            &mut ledger.engine(),
            &mut market.params,
            overflow.as_mut(),
            start,
            count,
            room,
        )
        .map_err(engine)?;
        (market.params.uncovered_shortfall, tally)
    };
    record_cover(
        &accounts.risk_page,
        market_id,
        Clock::get()?.unix_timestamp,
        page_stamp_of(&accounts.root4)?,
        recorded,
        tally.insurance_spent,
    )
}

/// `row` holding `recorded` as its market's shortfall, the one field a reconcile changes
/// of those a row mirrors; the mark of a capped shortfall goes once nothing is recorded,
/// as a cover that pays the record off clears it.
pub(crate) fn with_shortfall(row: RiskRow, recorded: u64) -> RiskRow {
    RiskRow {
        uncovered_shortfall: recorded,
        loss_capped: u8::from(row.loss_capped != 0 && recorded != 0),
        ..row
    }
}

/// The accounts of `reconcile_shortfall_v4`. The remaining accounts are the market account
/// of every perp market the root record names, by rising id and writable, then exactly the
/// risk pages that hold those markets' rows, by rising page number and writable, then, once
/// the root record turns the pool on, the sidecar and all eight pool pages, so every seat
/// is read whole.
#[derive(Accounts)]
pub struct ReconcileShortfallV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the sweep fields of its header.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// The market accounts `named` with the ones `create_market_v4` made and `finalize_market`
/// has not yet marked ready set aside, and the perp markets of `perp_markets` the rest
/// must be. An unfinished market is checked like any market account but for its
/// readiness, must be a perp of the root record and is named once; it holds no order and
/// no position, so a reconcile reads nothing of it.
fn finished_markets<'info>(
    perp_markets: u64,
    named: &[AccountInfo<'info>],
) -> Result<(u64, Vec<AccountInfo<'info>>)> {
    let mut unfinished: u64 = 0;
    let mut finished = Vec::with_capacity(named.len());
    for account in named {
        let market_id = stated_market_id(account)?;
        if !is_unready::<MarketData>(account, Scope::Market(market_id))? {
            finished.push(account.clone());
            continue;
        }
        let bit = market_bit(market_id)
            .filter(|bit| perp_markets & bit != 0 && unfinished & bit == 0)
            .ok_or(OrderbookError::MalformedRemainingAccounts)?;
        unfinished |= bit;
    }
    Ok((perp_markets & !unfinished, finished))
}

/// `reconcile_shortfall` on the next layout: reads the next `count` seats of the table, and
/// on the call that reads the last seat lowers the records of every perp market the root
/// record names to what flat seats still owe; each market's row takes its record in the
/// same instruction. A perp market created but not yet finalized is named like the others
/// and passed over. A call in which no finished market records a shortfall is
/// `NoShortfallRecorded` and leaves the sweep where it was.
pub fn reconcile_shortfall_v4(ctx: Context<ReconcileShortfallV4>, count: u16) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "reconcile_shortfall_v4")?;
    let (pages, recorded) =
        reconciled_markets(ctx.accounts, ctx.remaining_accounts, u64::MAX, count)?;
    let now = Clock::get()?.unix_timestamp;
    let stamp = page_stamp_of(&ctx.accounts.root4)?;
    for (market_id, shortfall) in recorded {
        refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
            Ok(with_shortfall(row, shortfall))
        })?;
    }
    Ok(())
}

/// The market ids `first` to `last`, both included, as a mask: `InvalidSettings` unless
/// `first <= last < 56`.
pub(crate) fn ids_between(first: u8, last: u8) -> Result<u64> {
    require!(
        first <= last && usize::from(last) < MARKET_IDS,
        OrderbookError::InvalidSettings
    );
    let width = u32::from(last.abs_diff(first)).saturating_add(1);
    let ones = 1u64
        .checked_shl(width)
        .map_or(u64::MAX, |bit| bit.saturating_sub(1));
    Ok(ones.checked_shl(u32::from(first)).unwrap_or(0))
}

/// `reconcile_shortfall_v4` over the perp markets of ids `first` to `last` alone, so any
/// count of perps is covered by several calls, each naming only the markets of its range
/// and the pages of their rows. The sweep of the seats is the same, shared by every form,
/// and the call that reads the last seat lowers the records of its range's markets by
/// what they record beyond all that flat seats owe, never more: the sum of every record
/// stays at least what is owed, so a range never clears a debt that a market outside it
/// still records, and a debt still owed keeps a record somewhere. A range in which no
/// finished market records a shortfall is `NoShortfallRecorded` before it moves the shared
/// sweep, so it cannot finish the sweep another range is reading toward.
pub fn reconcile_shortfall_range_v4(
    ctx: Context<ReconcileShortfallV4>,
    first: u8,
    last: u8,
    count: u16,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "reconcile_shortfall_range_v4")?;
    let range = ids_between(first, last)?;
    let (pages, recorded) = reconciled_markets(ctx.accounts, ctx.remaining_accounts, range, count)?;
    let now = Clock::get()?.unix_timestamp;
    let stamp = page_stamp_of(&ctx.accounts.root4)?;
    for (market_id, shortfall) in recorded {
        refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
            Ok(with_shortfall(row, shortfall))
        })?;
    }
    Ok(())
}

/// Each finished market's id and its uncovered shortfall after a sweep call.
type MarketRecords = Vec<(u8, u64)>;

/// The sweep of `reconcile_shortfall_v4` over the perp markets the root record names
/// within `range`: `remaining` holds those markets by rising id, then exactly the pages of
/// their rows, then the pool accounts once the root record turns the pool on. Returns the
/// pages and each market's record after the call, for its row.
fn reconciled_markets<'c, 'info>(
    accounts: &ReconcileShortfallV4<'_>,
    remaining: &'c [AccountInfo<'info>],
    range: u64,
    count: u16,
) -> Result<(&'c [AccountInfo<'info>], MarketRecords)> {
    let (perp_mask, home_pages) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (root.perp_mask & range, root.home_pages)
    };
    let named = (perp_mask.count_ones() as usize).min(remaining.len());
    let (markets, after_markets) = remaining.split_at(named);
    let (pages, pool_accounts) = split_remaining(after_markets, home_pages);
    named_pages(pages, perp_mask)?;
    let (finished, markets) = finished_markets(perp_mask, markets)?;
    let recorded: MarketRecords = {
        let mut loaded = every_perp_market(finished, &markets, load_market_mut::<MarketData>)?;
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut pool = every_seat_pool(home_pages, pool_accounts, ledger.seats.len())?;
        let overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
        reconcile(&mut loaded, |params| {
            engine_reconcile_named(&mut ledger.engine(), params, overflow.as_ref(), count)
        })?;
        loaded
            .iter()
            .map(|market| (market.params.market_id, market.params.uncovered_shortfall))
            .collect()
    };
    Ok((pages, recorded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use noirwire_orderbook_engine::{init_risk_page, BookHeader, Price};

    use crate::state::RollupAccount;
    use crate::trigger_tests::{market_stamped, perp_params};
    use crate::v4::{put_row, RiskPageData};

    /// Risk page 0 holding perp markets 0, 1 and 2, of asset classes 0, 1 and 3: one market
    /// of each group.
    fn one_market_a_group() -> AccountInfo<'static> {
        let page = market_stamped::<RiskPageData>(0, RiskPageData::LEN);
        init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
        for (market_id, asset_class) in [(0u8, 0u8), (1, 1), (2, 3)] {
            let row = RiskRow::default()
                .mirrored(
                    &perp_params(market_id),
                    &Price {
                        price: 1_000,
                        publish_time: 1,
                        accepted_at: 1,
                    },
                    &BookHeader::zeroed(),
                )
                .unwrap();
            put_row(
                &page,
                market_id,
                &RiskRow { asset_class, ..row },
                0,
                PageStamp::Off,
            )
            .unwrap();
        }
        page
    }

    /// A liquidation counts a leg whose mark may not act at the edge of its group's planned
    /// gap, so every row its table reads carries the root record's gap of the row's group;
    /// the market liquidated keeps what its own accounts give.
    #[test]
    fn a_liquidation_values_each_row_with_its_groups_planned_gap() {
        let root = Root4Data {
            created_mask: 0b111,
            perp_mask: 0b111,
            gap_bps: [700, 2_500, 1_200],
            ..Root4Data::zeroed()
        };
        let traded = MarketRisk {
            is_perp: true,
            mark: 1_000,
            ..MarketRisk::NONE
        };
        let table = liquidation_table(&root, &[one_market_a_group()], 1, traded).unwrap();
        let gaps: Vec<u16> = table.markets[..3].iter().map(|risk| risk.gap_bps).collect();
        assert_eq!(gaps, [700, 0, 1_200]);
        assert_eq!(table.markets[1], traded);
    }

    /// A reconcile that brings a capped record to zero takes the mark with it, so the next
    /// shortfall recorded without the cap is covered from the fund as file 02 says; one
    /// that leaves a record keeps it.
    #[test]
    fn a_reconcile_to_zero_clears_the_mark_of_a_capped_shortfall() {
        let capped = RiskRow {
            uncovered_shortfall: 500,
            loss_capped: 1,
            ..RiskRow::default()
        };
        assert_eq!(with_shortfall(capped, 0).loss_capped, 0);
        assert_eq!(with_shortfall(capped, 200).loss_capped, 1);
        assert_eq!(with_shortfall(capped, 200).uncovered_shortfall, 200);
        let plain = RiskRow::default();
        assert_eq!(with_shortfall(plain, 300).loss_capped, 0);
    }
}
