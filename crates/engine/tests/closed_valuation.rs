//! A closed market's frozen mark values its leg in a liquidation on another market
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.8, and
//! `docs/next-layout/08-loss-bounds.md`, 6.1).

mod common;

use common::*;
use noirwire_orderbook_engine::*;

/// A long of 50 lots on a crypto market and 2 on a stock market, bought at the mark,
/// and a keeper, optionally holding a lot of the stock itself; then the stock's feed goes
/// silent for `silent_for` seconds, after which the crypto mark is 880, which leaves the
/// long below maintenance.
fn long_with_a_silent_leg(silent_for: i64, keeper_holds_stock: bool) -> Setup {
    let (mut w, crypto) = perp_world(free_perp());
    let mut stock = free_perp();
    stock.market_id = 1;
    let stock = w.add_market(stock);
    let long = funded(&mut w, 6_000);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, crypto, long, seller, MARK, 50);
    buy_from(&mut w, stock, long, seller, MARK, 2);
    if keeper_holds_stock {
        buy_from(&mut w, stock, keeper, seller, MARK, 1);
    }
    let silent_since = w.markets[stock].price.publish_time;
    w.now += silent_for;
    w.set_price(crypto, 880);
    Setup {
        w,
        crypto,
        stock,
        long,
        keeper,
        silent_since,
    }
}

struct Setup {
    w: World,
    crypto: usize,
    stock: usize,
    long: u32,
    keeper: u32,
    silent_since: i64,
}

/// The world's markets as the risk rows read them, with the stock's row closed since
/// `closed_at`.
fn rows(s: &Setup, closed_at: Option<i64>) -> Vec<MarketRisk> {
    let mut risks = s.w.risks();
    if let Some(at) = closed_at {
        risks[s.stock].session = SESSION_CLOSED;
        risks[s.stock].session_changed_at = at;
    }
    risks
}

fn liquidate_under(s: &mut Setup, market: usize, risks: &[MarketRisk]) -> LiquidationOutcome {
    let env = Env {
        now: s.w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: s.w.max_steps,
        markets: risks,
        hash: sha,
    };
    let key = s.w.key(s.keeper);
    let request = LiquidationRequest {
        target: s.long,
        size: u64::MAX,
        worst_price: u64::MAX,
    };
    let w = &mut s.w;
    let state = &mut w.markets[market];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let outcome = liquidate(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: s.keeper,
            owner: &key,
        },
        &request,
    )
    .unwrap();
    w.check_invariants();
    outcome
}

fn base(s: &Setup, market: usize) -> i64 {
    Wide::inline(*s.w.seat(s.long)).slot(market).unwrap().base
}

#[test]
fn a_closed_markets_frozen_mark_values_its_leg_and_the_seat_is_liquidated_elsewhere() {
    let mut s = long_with_a_silent_leg(600, false);
    let closed = rows(&s, Some(s.silent_since + 30));
    assert!(Wide::inline(*s.w.seat(s.long))
        .is_liquidatable(&closed, s.crypto, s.w.now)
        .unwrap());
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(outcome.liquidated > 0);
    assert_eq!(base(&s, s.stock), 2, "the closed leg itself is not touched");
}

#[test]
fn a_silent_leg_on_an_open_market_still_shields_the_seat() {
    let mut s = long_with_a_silent_leg(600, false);
    let open = rows(&s, None);
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &open);
    assert_eq!(outcome.liquidated, 0);
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);
    assert_eq!(base(&s, crypto), 50);
}

#[test]
fn the_closed_market_itself_is_never_liquidated_at_its_frozen_mark() {
    let mut s = long_with_a_silent_leg(600, false);
    let closed = rows(&s, Some(s.silent_since + 30));
    let stock = s.stock;
    let outcome = liquidate_under(&mut s, stock, &closed);
    assert_eq!(outcome.liquidated, 0);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    assert_eq!(base(&s, stock), 2);
}

#[test]
fn a_frozen_mark_values_nothing_past_the_limit_or_when_it_was_stale_at_the_close() {
    let mut late = long_with_a_silent_leg(CLOSED_VALUATION_MAX + 31, false);
    let closed = rows(&late, Some(late.silent_since + 30));
    let crypto = late.crypto;
    let outcome = liquidate_under(&mut late, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);

    let mut stale = long_with_a_silent_leg(600, false);
    let closed = rows(&stale, Some(stale.silent_since + 61));
    let crypto = stale.crypto;
    let outcome = liquidate_under(&mut stale, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);
}

#[test]
fn a_frozen_mark_never_values_while_the_market_is_not_healthy() {
    let mut s = long_with_a_silent_leg(600, false);
    let mut closed = rows(&s, Some(s.silent_since + 30));
    closed[s.stock].oracle_health = ORACLE_SETTLING;
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);
}

#[test]
fn a_keeper_holding_a_closed_leg_cannot_take_a_position_over() {
    let mut s = long_with_a_silent_leg(600, true);
    let closed = rows(&s, Some(s.silent_since + 30));
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.liquidated, 0);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
}
