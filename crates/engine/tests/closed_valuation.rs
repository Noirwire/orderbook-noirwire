//! A liquidation on one market counts every other cross leg of its target by the kind of
//! its market (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5,
//! "Liquidations, as built", and `docs/next-layout/08-loss-bounds.md`, 6.1): at its value
//! where its mark may act, and otherwise, closed, silent, dislocated or not healthy, its
//! loss in full and its profit as zero at the edge of its group's planned gap. So no leg
//! makes a seat harder to liquidate.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

/// The crypto mark that leaves the long of `long_with_a_silent_leg` below maintenance
/// whichever way its stock leg is counted.
const UNDER: u64 = 880;
/// The crypto mark at which that long is at maintenance with its stock leg at the stock's
/// mark, 2,500 against 2,425, and below it with the leg at the edge of the smallest gap,
/// 2,400.
const AT_THE_EDGE: u64 = 930;

/// A crypto market (id 0) and a stock market (id 1), both under `params`.
fn crypto_and_stock(params: MarketParams) -> (World, usize, usize) {
    let (mut w, crypto) = perp_world(params);
    let mut stock = params;
    stock.market_id = 1;
    let stock = w.add_market(stock);
    (w, crypto, stock)
}

/// A long of 50 lots on a crypto market and 2 on a stock market, bought at the mark,
/// and a keeper, optionally holding a lot of the stock itself; then the stock's feed goes
/// silent for `silent_for` seconds, after which the crypto mark is `crypto_mark`.
fn long_with_a_silent_leg(silent_for: i64, keeper_holds_stock: bool, crypto_mark: u64) -> Setup {
    let (mut w, crypto, stock) = crypto_and_stock(free_perp());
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
    w.set_price(crypto, crypto_mark);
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

fn liquidatable(s: &Setup, market: usize, risks: &[MarketRisk]) -> EngineResult<bool> {
    Wide::inline(*s.w.seat(s.long)).is_liquidatable(risks, market, s.w.now)
}

/// The whole crypto long is taken over and the stock leg is left as it was.
fn assert_taken_whole(s: &mut Setup, risks: &[MarketRisk]) {
    let crypto = s.crypto;
    let outcome = liquidate_under(s, crypto, risks);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(outcome.liquidated, 50);
    assert_eq!(base(s, crypto), 0);
    assert_eq!(base(s, s.stock), 2, "the stock leg itself is not touched");
}

#[test]
fn a_closed_markets_frozen_mark_values_its_leg_and_the_seat_is_liquidated_elsewhere() {
    let mut s = long_with_a_silent_leg(600, false, UNDER);
    let closed = rows(&s, Some(s.silent_since + 30));
    assert!(liquidatable(&s, s.crypto, &closed).unwrap());
    assert_taken_whole(&mut s, &closed);
}

#[test]
fn a_silent_leg_on_an_open_market_never_shields_the_seat() {
    let mut s = long_with_a_silent_leg(600, false, UNDER);
    let open = rows(&s, None);
    assert!(liquidatable(&s, s.crypto, &open).unwrap());
    assert_taken_whole(&mut s, &open);
}

#[test]
fn the_closed_market_itself_is_never_liquidated_at_its_frozen_mark() {
    let mut s = long_with_a_silent_leg(600, false, UNDER);
    let closed = rows(&s, Some(s.silent_since + 30));
    let stock = s.stock;
    let outcome = liquidate_under(&mut s, stock, &closed);
    assert_eq!(outcome.liquidated, 0);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    assert_eq!(base(&s, stock), 2);
}

#[test]
fn a_frozen_mark_values_nothing_past_the_limit_or_when_it_was_stale_at_the_close_and_the_leg_counts_at_its_edge(
) {
    let mut late = long_with_a_silent_leg(CLOSED_VALUATION_MAX + 31, false, UNDER);
    let closed = rows(&late, Some(late.silent_since + 30));
    assert_taken_whole(&mut late, &closed);

    let mut stale = long_with_a_silent_leg(600, false, UNDER);
    let closed = rows(&stale, Some(stale.silent_since + 61));
    assert_taken_whole(&mut stale, &closed);
}

#[test]
fn a_frozen_mark_never_values_while_the_market_is_not_healthy() {
    let mut s = long_with_a_silent_leg(600, false, UNDER);
    let mut closed = rows(&s, Some(s.silent_since + 30));
    closed[s.stock].oracle_health = ORACLE_SETTLING;
    assert_taken_whole(&mut s, &closed);
}

#[test]
fn a_keeper_holding_a_closed_leg_cannot_take_a_position_over() {
    let mut s = long_with_a_silent_leg(600, true, UNDER);
    let closed = rows(&s, Some(s.silent_since + 30));
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.liquidated, 0);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
}

/// Markets of `max_price_age` 10. The long holds 50 crypto lots and 1 stock lot; the stock
/// closes 11 seconds after its last print, so it never has a frozen mark, and the crypto
/// mark then falls to 900, which leaves the long below maintenance.
#[test]
fn a_stale_close_never_leaves_a_cross_crypto_leg_unliquidatable() {
    let mut params = free_perp();
    params.max_price_age = 10;
    let (mut w, crypto, stock) = crypto_and_stock(params);
    let long = funded(&mut w, 5_200);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, crypto, long, seller, MARK, 50);
    buy_from(&mut w, stock, long, seller, MARK, 1);
    let synced_at = w.markets[stock].price.publish_time;
    w.now = synced_at + 20;
    w.set_price(crypto, 900);
    let mut s = Setup {
        w,
        crypto,
        stock,
        long,
        keeper,
        silent_since: synced_at,
    };
    let closed = rows(&s, Some(synced_at + 11));
    assert!(liquidatable(&s, crypto, &closed).unwrap());
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(base(&s, stock), 1);
}

/// The vector of 05 7.5, "Liquidations, as built": initial margin 2,000 and maintenance
/// 1,000 basis points, the stocks group planned to gap 2,500. Collateral 1,000; on the
/// crypto market a long of 10 bought at 1,000, its mark 900 (value -1,000); on the stock
/// market, closed with a frozen mark of 1,300, a long of 10 bought at 1,000. At the frozen
/// mark the seat holds 3,000 against a maintenance of 2,200. At the edge of the gap, 975,
/// the stock leg counts -250, so the seat holds -250 and is below maintenance.
fn frozen_winner() -> (Setup, Vec<MarketRisk>) {
    let mut params = free_perp();
    params.im_bps = 2_000;
    params.mm_bps = 1_000;
    let (mut w, crypto, stock) = crypto_and_stock(params);
    let long = funded(&mut w, 4_000);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, crypto, long, seller, MARK, 10);
    buy_from(&mut w, stock, long, seller, MARK, 10);
    w.set_price(crypto, 1_200);
    w.set_price(stock, 1_300);
    w.withdraw(long, Asset::Collateral, 3_000).unwrap();
    assert_eq!(w.collateral(long), 1_000);
    let frozen_at = w.markets[stock].price.publish_time;
    w.now += 600;
    w.set_price(crypto, 900);
    let s = Setup {
        w,
        crypto,
        stock,
        long,
        keeper,
        silent_since: frozen_at,
    };
    let mut closed = rows(&s, Some(frozen_at + 30));
    closed[stock].gap_bps = 2_500;
    (s, closed)
}

#[test]
fn a_frozen_winner_never_props_up_a_losing_crypto_leg() {
    let (mut s, closed) = frozen_winner();
    assert_eq!(s.w.wide(s.long).equity(&closed), Ok(3_000));
    assert_eq!(s.w.wide(s.long).maintenance_margin(&closed), Ok(2_200));
    assert!(liquidatable(&s, s.crypto, &closed).unwrap());
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(base(&s, crypto), 0);
    assert_eq!(base(&s, s.stock), 10, "the stock leg is untouched");
}

#[test]
fn penalty_cap_uses_counted_equity() {
    let (mut s, closed) = frozen_winner();
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &closed);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(
        (outcome.liquidated, outcome.price),
        (10, 900),
        "no penalty out of a profit no live mark confirms"
    );
    assert_eq!(s.w.collateral(s.long), 0);
}

/// The stock's feed prints beyond its `max_move_bps` and the market is dislocated: its leg
/// counts at the edge of the smallest planned gap from its last accepted mark. At a crypto
/// mark of 930 the seat is at maintenance with the stock leg at that mark and below it at
/// the edge, so one lot is taken, at 930 less the penalty.
#[test]
fn a_dislocated_leg_never_shields_the_seat() {
    let mut s = long_with_a_silent_leg(0, false, AT_THE_EDGE);
    let mut dislocated = rows(&s, None);
    dislocated[s.stock].oracle_health = ORACLE_DISLOCATED;
    let mut healthy = dislocated.clone();
    healthy[s.stock].oracle_health = ORACLE_HEALTHY;
    assert_eq!(liquidatable(&s, s.crypto, &healthy), Ok(false));
    assert_eq!(liquidatable(&s, s.crypto, &dislocated), Ok(true));
    let crypto = s.crypto;
    let outcome = liquidate_under(&mut s, crypto, &dislocated);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((outcome.liquidated, outcome.price), (1, 920));
    assert_eq!(base(&s, s.stock), 2);
}
