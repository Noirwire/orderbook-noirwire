//! RULES sections 2 and 6 to 9, pinned on perpetual markets. Every call goes through
//! `World`, which also asserts RULES 13 after it.

mod common;

use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;

const COLLATERAL: u64 = 100_000;
const RICH: i64 = 100_000;

struct Perp {
    w: World,
    m: usize,
    a: u32,
    b: u32,
    c: u32,
}

fn perp_with(params: MarketParams) -> Perp {
    let mut w = World::new(10, 8);
    let m = w.add_market(params);
    let traders = [w.open(), w.open(), w.open()];
    for trader in traders {
        w.deposit(trader, Asset::Collateral, COLLATERAL).unwrap();
    }
    let [a, b, c] = traders;
    Perp { w, m, a, b, c }
}

fn perp() -> Perp {
    perp_with(perp_params(0))
}

/// `taker` buys `size` lots from `maker` at `price`. The taker pays the fee.
fn go_long(w: &mut World, m: usize, taker: u32, maker: u32, price: u64, size: u64) {
    w.place(m, maker, limit(Side::Ask, price, size)).unwrap();
    let outcome = w.place(m, taker, ioc(Side::Bid, price, size)).unwrap();
    assert_eq!(outcome.filled, size);
}

/// `taker` sells `size` lots to `maker` at `price`. The taker pays the fee.
fn go_short(w: &mut World, m: usize, taker: u32, maker: u32, price: u64, size: u64) {
    w.place(m, maker, limit(Side::Bid, price, size)).unwrap();
    let outcome = w.place(m, taker, ioc(Side::Ask, price, size)).unwrap();
    assert_eq!(outcome.filled, size);
}

fn position(w: &World, seat: u32, m: usize) -> (i64, i64) {
    let slot = w.slot(seat, m);
    (slot.base, slot.quote)
}

/// Moves the clock and republishes the same mark, so only the time changes.
fn advance(w: &mut World, m: usize, seconds: i64) {
    w.now += seconds;
    let mark = w.markets[m].price.price;
    w.set_price(m, mark);
}

#[test]
fn s6_a_fill_moves_base_and_quote_and_the_taker_fee_leaves_collateral() {
    let Perp { mut w, m, a, b, .. } = perp();

    go_long(&mut w, m, a, b, 1_000, 10);

    assert_eq!(position(&w, a, m), (10, -10_000));
    assert_eq!(position(&w, b, m), (-10, 10_000));
    assert_eq!(w.collateral(a), RICH - 30);
    assert_eq!(w.collateral(b), RICH);
    assert_eq!(w.collateral(FEE_SEAT), 30);
}

#[test]
fn s6_quote_is_added_to_collateral_and_reset_when_base_returns_to_zero() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.set_price(m, 1_100);

    go_short(&mut w, m, a, b, 1_100, 10);

    assert_eq!(position(&w, a, m), (0, 0));
    assert_eq!(position(&w, b, m), (0, 0));
    assert_eq!(w.collateral(a), RICH - 30 + 1_000 - 33);
    assert_eq!(w.collateral(b), RICH - 1_000);
    assert_eq!(w.collateral(FEE_SEAT), 63);
}

#[test]
fn s6_a_position_can_flip_in_one_order_without_folding_quote() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);

    go_short(&mut w, m, a, b, 1_000, 25);

    assert_eq!(position(&w, a, m), (-15, 15_000));
    assert_eq!(position(&w, b, m), (15, -15_000));
    assert_eq!(w.collateral(a), RICH - 30 - 75);
    assert_eq!(w.collateral(b), RICH);
}

/// `seat` holds `collateral`, as if deposited: custody moves by the same amount.
fn holding(w: &mut World, seat: u32, collateral: i64) {
    let before = w.collateral(seat);
    w.seats[seat as usize].collateral = collateral;
    w.custody_collateral += i128::from(collateral) - i128::from(before);
}

/// A seat long 10 at 1,000 on a fee-free perp marked at 1,100, holding collateral 100
/// under the cap, so closing the position at 1,100 would book 1,000 of profit past it.
fn winner_near_the_cap() -> (Perp, i64) {
    let mut perp = perp_with(free_perp());
    let Perp { w, m, a, b, .. } = &mut perp;
    go_long(w, *m, *a, *b, 1_000, 10);
    w.set_price(*m, 1_100);
    let near_cap = BALANCE_CAP as i64 - 100;
    holding(w, *a, near_cap);
    (perp, near_cap)
}

#[test]
fn s12_a_close_whose_profit_would_carry_the_taker_past_the_collateral_cap_fails_the_fill_check() {
    let (Perp { mut w, m, a, c, .. }, near_cap) = winner_near_the_cap();
    w.place(m, c, limit(Side::Bid, 1_100, 10)).unwrap();

    let outcome = w.place(m, a, ioc(Side::Ask, 1_100, 10)).unwrap();

    assert_eq!(outcome.status, PlaceStatus::RemainderCancelledFillCheck);
    assert_eq!(outcome.filled, 0);
    assert_eq!(position(&w, a, m), (10, -10_000));
    assert_eq!(w.collateral(a), near_cap);
    assert_eq!(w.slot(c, m).open_bid_lots, 10);
}

#[test]
fn s12_a_close_whose_profit_would_carry_a_maker_past_the_collateral_cap_fails_that_maker() {
    let (Perp { mut w, m, a, c, .. }, near_cap) = winner_near_the_cap();
    w.place(m, a, limit(Side::Ask, 1_100, 10)).unwrap();

    let outcome = w.place(m, c, ioc(Side::Bid, 1_100, 10)).unwrap();

    assert_eq!(outcome.filled, 0);
    assert_eq!(position(&w, a, m), (10, -10_000));
    assert_eq!(w.collateral(a), near_cap);
    assert_eq!(w.slot(a, m).open_ask_lots, 0);
}

#[test]
fn s6_equity_is_collateral_plus_base_times_mark_plus_quote() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);

    w.set_price(m, 1_100);

    assert_eq!(w.equity(a), i128::from(RICH) - 30 + 11_000 - 10_000);
    assert_eq!(w.equity(b), i128::from(RICH) - 11_000 + 10_000);
}

#[test]
fn s6_initial_margin_uses_worst_case_size_and_maintenance_uses_the_position() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.set_price(m, 1_100);
    assert_eq!(w.initial_margin(a), 1_100);

    w.place(m, a, limit(Side::Bid, 1_000, 5)).unwrap();
    assert_eq!(w.initial_margin(a), 15 * 1_100 / 10);

    w.place(m, a, limit(Side::Ask, 1_200, 30)).unwrap();
    assert_eq!(w.initial_margin(a), 20 * 1_100 / 10);
    assert_eq!(w.maintenance_margin(a), 10 * 1_100 / 20);
    assert_eq!(w.maintenance_margin(b), 10 * 1_100 / 20);
    assert_eq!(w.initial_margin(b), 10 * 1_100 / 10);
}

#[test]
fn s6_margin_helpers_round_up_to_a_whole_atom() {
    let mut params = perp_params(0);
    params.im_bps = 1_333;
    params.mm_bps = 777;
    let Perp { mut w, m, a, b, .. } = perp_with(params);

    go_long(&mut w, m, a, b, 1_000, 1);

    assert_eq!(w.initial_margin(a), 134);
    assert_eq!(w.maintenance_margin(a), 78);
}

#[test]
fn s6_an_order_needs_equity_for_initial_margin_counting_it_resting_in_full_plus_its_fee() {
    let Perp { mut w, m, .. } = perp();
    let d = funded(&mut w, 1_029);

    assert_eq!(
        w.place(m, d, limit(Side::Bid, 1_000, 10)),
        Err(E::InsufficientMargin)
    );
    assert_eq!(
        w.place(m, d, ioc(Side::Bid, 1_000, 10)),
        Err(E::InsufficientMargin)
    );
    w.deposit(d, Asset::Collateral, 1).unwrap();
    let outcome = w.place(m, d, limit(Side::Bid, 1_000, 10)).unwrap();

    assert_eq!(outcome.rested, 10);
    assert_eq!(w.slot(d, m).open_bid_lots, 10);
    assert_eq!(w.collateral(d), 1_030);
}

#[test]
fn s6_opposite_resting_orders_are_margined_on_the_larger_side_not_the_sum() {
    let Perp { mut w, m, .. } = perp();
    let d = funded(&mut w, 1_031);
    w.place(m, d, limit(Side::Bid, 1_000, 10)).unwrap();

    let opposite = w.place(m, d, limit(Side::Ask, 1_010, 10));
    let one_more = w.place(m, d, limit(Side::Bid, 990, 1));

    assert!(opposite.is_ok());
    assert_eq!(one_more, Err(E::InsufficientMargin));
    assert_eq!(w.initial_margin(d), 1_000);
}

#[test]
fn s6_a_withdrawal_needs_collateral_that_covers_it_and_initial_margin_afterwards() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    let free = RICH as u64 - 30 - 1_000;

    assert_eq!(
        w.withdraw(a, Asset::Collateral, free + 1),
        Err(E::InsufficientMargin)
    );
    assert_eq!(w.withdraw(a, Asset::Collateral, free), Ok(()));
    assert_eq!(w.collateral(a), 1_000);

    assert_eq!(
        w.withdraw(c, Asset::Collateral, COLLATERAL + 1),
        Err(E::InsufficientCollateral)
    );
    assert_eq!(w.withdraw(c, Asset::Collateral, COLLATERAL), Ok(()));
    assert_eq!(w.withdraw(c, Asset::Collateral, 0), Err(E::ZeroAmount));
}

#[test]
fn s6_unrealised_profit_is_not_withdrawable_beyond_collateral() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.withdraw(a, Asset::Collateral, RICH as u64 - 30 - 1_000)
        .unwrap();
    w.set_price(m, 1_200);
    assert_eq!(w.equity(a), 3_000);

    assert_eq!(
        w.withdraw(a, Asset::Collateral, 1_001),
        Err(E::InsufficientCollateral)
    );
}

#[test]
fn s4_a_maker_is_checked_as_it_would_be_after_the_fill_not_as_it_rests() {
    let Perp { mut w, m, a, .. } = perp();
    let d = funded(&mut w, 1_030);
    w.place(m, d, limit(Side::Bid, 1_000, 10)).unwrap();
    w.set_price(m, 1_040);
    assert!(w.equity(d) < w.initial_margin(d));

    let outcome = w.place(m, a, ioc(Side::Ask, 1_000, 10)).unwrap();

    assert_eq!(outcome.filled, 10);
    assert_eq!(position(&w, d, m), (10, -10_000));
    assert_eq!(w.slot(d, m).open_bid_lots, 0);
}

#[test]
fn s2_reduce_only_size_is_capped_to_the_position_at_placement() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.place(m, b, limit(Side::Bid, 1_000, 20)).unwrap();

    let outcome = w
        .place(m, a, reduce_only(ioc(Side::Ask, 1_000, 15)))
        .unwrap();

    assert_eq!(sizes(&outcome), (10, 0, 5));
    assert_eq!(position(&w, a, m), (0, 0));
    assert_eq!(w.markets[m].resting(Side::Bid)[0].remaining, 10);
}

#[test]
fn s2_reduce_only_is_capped_again_at_each_fill_and_never_flips_the_position() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 3);
    w.place(m, b, limit(Side::Bid, 1_000, 2)).unwrap();
    w.place(m, c, limit(Side::Bid, 1_000, 2)).unwrap();

    let outcome = w
        .place(m, a, reduce_only(market(Side::Ask, 950, 10)))
        .unwrap();

    let sizes: Vec<u64> = w.fills.as_slice().iter().map(|f| f.size).collect();
    assert_eq!(sizes, vec![2, 1]);
    assert_eq!((outcome.filled, outcome.cancelled), (3, 7));
    assert_eq!(w.slot(a, m).base, 0);
    assert_eq!(w.markets[m].resting(Side::Bid)[0].remaining, 1);
}

#[test]
fn s2_reduce_only_never_rests() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);

    let outcome = w
        .place(m, a, reduce_only(limit(Side::Ask, 1_010, 5)))
        .unwrap();

    assert_eq!(sizes(&outcome), (0, 0, 5));
    assert!(w.markets[m].resting(Side::Ask).is_empty());
    assert_eq!(w.slot(a, m).open_ask_lots, 0);
}

#[test]
fn s2_reduce_only_that_would_not_shrink_the_position_is_rejected() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);

    let same_side = w.place(m, a, reduce_only(ioc(Side::Bid, 1_000, 1)));
    let flat = w.place(m, c, reduce_only(ioc(Side::Ask, 1_000, 1)));
    let resting = w.place(m, a, reduce_only(post_only(Side::Ask, 1_010, 1)));

    assert_eq!(same_side, Err(E::ReduceOnlyWouldIncrease));
    assert_eq!(flat, Err(E::ReduceOnlyWouldIncrease));
    assert_eq!(resting, Err(E::InvalidOrderFlags));
}

#[test]
fn s9_a_stale_feed_blocks_orders_that_increase_exposure_but_not_reduce_only_or_cancels() {
    let Perp { mut w, m, b, .. } = perp();
    let d = funded(&mut w, 1_100);
    go_long(&mut w, m, d, b, 1_000, 10);
    let resting = w.place(m, b, limit(Side::Bid, 950, 10)).unwrap();
    w.set_price(m, 950);
    assert!(w.equity(d) < w.initial_margin(d));
    w.now += 61;

    assert_eq!(w.place(m, d, ioc(Side::Ask, 950, 5)), Err(E::StalePrice));
    assert_eq!(w.place(m, b, limit(Side::Bid, 940, 1)), Err(E::StalePrice));
    let shrinking = w.place(m, d, reduce_only(ioc(Side::Ask, 950, 5))).unwrap();

    assert_eq!(shrinking.filled, 5);
    assert_eq!(w.slot(d, m).base, 5);
    assert_eq!(w.cancel(m, b, seq(&resting)), Ok(()));
}

#[test]
fn s9_a_stale_feed_blocks_withdrawals_only_for_a_trader_with_a_perp_position() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.deposit(a, Asset::Spot(QUOTE), 50).unwrap();
    w.now += 61;

    assert_eq!(w.withdraw(a, Asset::Collateral, 1), Err(E::StalePrice));
    assert_eq!(w.withdraw(a, Asset::Spot(QUOTE), 1), Err(E::StalePrice));
    assert_eq!(w.withdraw(c, Asset::Collateral, 1), Ok(()));
    assert_eq!(w.deposit(a, Asset::Collateral, 1), Ok(()));
}

#[test]
fn s9_a_stale_feed_on_another_market_blocks_decisions_that_depend_on_that_position() {
    let mut w = World::new(10, 8);
    let m0 = w.add_market(perp_params(0));
    let m1 = w.add_market(perp_params(1));
    let a = funded(&mut w, COLLATERAL);
    let b = funded(&mut w, COLLATERAL);
    go_long(&mut w, m1, a, b, 1_000, 10);
    w.now += 61;
    w.set_price(m0, MARK);

    assert_eq!(w.place(m0, a, limit(Side::Bid, 990, 1)), Err(E::StalePrice));
    assert_eq!(w.withdraw(a, Asset::Collateral, 1), Err(E::StalePrice));
    w.set_price(m1, MARK);
    assert!(w.place(m0, a, limit(Side::Bid, 990, 1)).is_ok());
}

#[test]
fn s2_reduce_only_skips_the_margin_check_while_worst_case_size_does_not_grow() {
    let Perp { mut w, m, b, .. } = perp();
    let d = funded(&mut w, 600);
    go_long(&mut w, m, d, b, 1_000, 5);
    w.place(m, d, limit(Side::Ask, 1_100, 8)).unwrap();
    w.place(m, b, limit(Side::Bid, 1_000, 5)).unwrap();
    assert_eq!(w.initial_margin(d), 500);

    let would_leave_bare_asks = w.place(m, d, reduce_only(ioc(Side::Ask, 1_000, 5)));
    assert_eq!(would_leave_bare_asks, Err(E::InsufficientMargin));

    w.cancel_all(m, d, 10).unwrap();
    let outcome = w
        .place(m, d, reduce_only(ioc(Side::Ask, 1_000, 5)))
        .unwrap();
    assert_eq!(outcome.filled, 5);
    assert_eq!(w.collateral(d), 600 - 15 - 15);
}

#[test]
fn s3_4_a_stale_feed_refuses_a_reduce_only_order_that_would_leave_resting_orders_bare() {
    let Perp { mut w, m, b, .. } = perp();
    let d = funded(&mut w, COLLATERAL);
    go_long(&mut w, m, d, b, 1_000, 5);
    w.place(m, d, limit(Side::Ask, 1_010, 8)).unwrap();
    w.place(m, b, limit(Side::Bid, 1_000, 5)).unwrap();
    w.now += 61;

    let would_leave_bare_asks = w.place(m, d, reduce_only(ioc(Side::Ask, 1_000, 5)));
    assert_eq!(would_leave_bare_asks, Err(E::StalePrice));

    w.cancel_all(m, d, 10).unwrap();
    let outcome = w
        .place(m, d, reduce_only(ioc(Side::Ask, 1_000, 5)))
        .unwrap();
    assert_eq!(outcome.filled, 5);
    assert_eq!(w.slot(d, m).base, 0);
}

#[test]
fn s3_7_a_refused_post_only_perp_order_does_not_even_settle_funding() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.place(m, c, limit(Side::Ask, 1_000, 1)).unwrap();
    w.markets[m].book.funding_index = 5;
    let before = w.bytes();

    let outcome = w.place(m, a, post_only(Side::Bid, 1_000, 1)).unwrap();

    assert_eq!(outcome.status, PlaceStatus::RefusedPostOnlyWouldMatch);
    assert!(before == w.bytes());
    assert_eq!(w.slot(a, m).funding_checkpoint, 0);
}

#[test]
fn s3_8_a_perp_remainder_cancelled_on_a_full_side_holds_no_margin() {
    let mut w = World::new(10, 1);
    let m = w.add_market(perp_params(0));
    let a = funded(&mut w, COLLATERAL);
    let c = funded(&mut w, COLLATERAL);
    w.place(m, c, limit(Side::Bid, 990, 1)).unwrap();

    let outcome = w.place(m, a, limit(Side::Bid, 990, 5)).unwrap();

    assert_eq!(outcome.status, PlaceStatus::RemainderCancelledBookFull);
    assert_eq!(sizes(&outcome), (0, 0, 5));
    assert_eq!(w.slot(a, m).open_bid_lots, 0);
    assert_eq!(w.initial_margin(a), 0);
    assert_eq!(w.markets[m].resting(Side::Bid)[0].seat, c);
}

#[test]
fn s3_8_a_perp_remainder_that_evicts_the_worst_bid_frees_its_owners_margin() {
    let mut w = World::new(10, 1);
    let m = w.add_market(perp_params(0));
    let a = funded(&mut w, COLLATERAL);
    let b = funded(&mut w, COLLATERAL);
    let c = funded(&mut w, COLLATERAL);
    w.place(m, b, limit(Side::Ask, 1_000, 2)).unwrap();
    w.place(m, c, limit(Side::Bid, 990, 1)).unwrap();
    assert_eq!(w.initial_margin(c), 100);
    let collateral = w.collateral(c);

    let outcome = w.place(m, a, limit(Side::Bid, 1_000, 5)).unwrap();

    assert_eq!(outcome.status, PlaceStatus::Rested);
    assert_eq!(sizes(&outcome), (2, 3, 0));
    assert_eq!(position(&w, a, m), (2, -2_000));
    assert_eq!(w.slot(a, m).open_bid_lots, 3);
    assert_eq!(w.initial_margin(a), 500);
    assert_eq!(w.markets[m].resting(Side::Bid)[0].seat, a);
    assert_eq!(w.slot(c, m).open_bid_lots, 0);
    assert_eq!(w.seat(c).open_orders()[m], 0);
    assert_eq!(w.initial_margin(c), 0);
    assert_eq!(w.collateral(c), collateral);
    assert_eq!(position(&w, c, m), (0, 0));
}

#[test]
fn s3_a_perp_error_never_depends_on_what_the_book_holds() {
    let orders = [
        reduce_only(ioc(Side::Ask, 1_000, 5)),
        reduce_only(market(Side::Ask, 900, 2)),
        limit(Side::Bid, 1_000, 1),
        limit(Side::Bid, 1_000, 100),
        post_only(Side::Ask, 990, 100),
        ioc(Side::Ask, 990, 3),
    ];
    for new_order in orders {
        let mut verdicts = Vec::new();
        for book_is_loaded in [false, true] {
            let Perp { mut w, m, b, c, .. } = perp();
            let d = funded(&mut w, 600);
            go_long(&mut w, m, d, b, 1_000, 5);
            w.place(m, d, limit(Side::Ask, 1_100, 8)).unwrap();
            if book_is_loaded {
                w.place(m, b, limit(Side::Bid, 1_000, 5)).unwrap();
                w.place(m, c, limit(Side::Bid, 990, 5)).unwrap();
                w.place(m, c, limit(Side::Ask, 1_010, 5)).unwrap();
            }
            verdicts.push(w.place(m, d, new_order).err());
        }
        assert_eq!(verdicts[0], verdicts[1], "{new_order:?}");
    }
}

#[test]
fn s3_1_a_reduce_only_market_accepts_only_orders_that_shrink_a_position_and_cancels() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    let resting = w.place(m, b, limit(Side::Bid, 1_000, 4)).unwrap();
    let other = w.place(m, b, limit(Side::Bid, 990, 4)).unwrap();
    w.markets[m].params.status = STATUS_REDUCE_ONLY;

    assert_eq!(
        w.place(m, a, limit(Side::Bid, 990, 1)),
        Err(E::MarketReduceOnly)
    );
    assert_eq!(
        w.place(m, a, ioc(Side::Ask, 1_000, 1)),
        Err(E::MarketReduceOnly)
    );
    let shrinking = w
        .place(m, a, reduce_only(ioc(Side::Ask, 1_000, 4)))
        .unwrap();

    assert_eq!(shrinking.filled, 4);
    assert_eq!(w.slot(a, m).base, 6);
    assert_eq!(w.cancel(m, b, seq(&resting)), Err(E::OrderNotFound));
    assert_eq!(w.cancel(m, b, seq(&other)), Ok(()));
}

/// One 3,600 s interval at the cap of 50 bps per 8 h and a mark of 1,000: 0.625 of an
/// atom per lot, in 1/65536 units. A 1-lot buy at 1,010 against 1 lot of open interest
/// lands exactly there.
const ONE_HOUR_AT_THE_CAP: i128 = 40_960;

fn traded(w: &World, m: usize) -> (i64, u64) {
    let book = &w.markets[m].book;
    (book.traded_premium, book.traded_size)
}

#[test]
fn s7_update_funding_does_nothing_until_the_interval_has_passed() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_010, 1);

    advance(&mut w, m, 3_599);
    assert_eq!(w.fund(m), Ok(false));
    assert_eq!(w.funding_units(m), 0);
    assert_eq!(w.markets[m].book.last_funding_time, START);

    advance(&mut w, m, 1);
    assert_eq!(w.fund(m), Ok(true));
    assert_eq!(w.funding_units(m), ONE_HOUR_AT_THE_CAP);
    assert_eq!(w.markets[m].book.funding_index, 0);
    assert_eq!(w.markets[m].book.last_funding_time, START + 3_600);
}

#[test]
fn s7_exactly_one_interval_is_applied_and_missed_intervals_are_not_caught_up() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_010, 1);

    advance(&mut w, m, 3 * 3_600 + 7);

    assert_eq!(w.fund(m), Ok(true));
    assert_eq!(w.funding_units(m), ONE_HOUR_AT_THE_CAP);
    assert_eq!(w.markets[m].book.last_funding_time, w.now);
    assert_eq!(w.fund(m), Ok(false));
    assert_eq!(w.funding_units(m), ONE_HOUR_AT_THE_CAP);
}

/// One interval of a whole period, every fill a buy, so open interest equals the
/// counted size and `K * OI * cap = 200 * V` outweighs `V * fee = 30 * V`: the step
/// is `P * 30 / (200 * V)` atoms per lot, in 1/65536 units rounded toward zero. Each
/// fill's premium is clamped to `price * 50 / 10000` rounded down, 5 at 1,003 and
/// above and 4 below 1,000.
#[test]
fn s7_the_step_is_the_premium_clamped_per_fill_and_scaled_down_by_open_interest() {
    let cases: [(&[(u64, u64)], i128); 11] = [
        (&[(1_010, 1)], 49_152),
        (&[(990, 1)], -39_321),
        (&[(1_005, 2)], 49_152),
        (&[(995, 2)], -39_321),
        (&[(1_003, 1)], 29_491),
        (&[(998, 4)], -19_660),
        (&[(1_001, 1), (1_004, 2)], 29_491),
        (&[(1_001, 1), (1_000, 1)], 4_915),
        (&[(999, 1), (1_000, 1)], -4_915),
        (&[(1_003, 1), (1_000, 1)], 14_745),
        (&[(997, 1), (1_000, 1)], -14_745),
    ];
    for (trades, expected) in cases {
        let mut params = perp_params(0);
        params.tick = 1;
        params.funding_interval = FUNDING_PERIOD;
        let Perp { mut w, m, a, b, .. } = perp_with(params);
        for (price, size) in trades {
            go_long(&mut w, m, a, b, *price, *size);
        }
        advance(&mut w, m, FUNDING_PERIOD);

        assert_eq!(w.fund(m), Ok(true));

        assert_eq!(w.funding_units(m), expected, "{trades:?}");
    }
}

/// Buys and sells the same 10 lots at 1,010: premium 5 per lot each way, open interest
/// back to 0, so the counted size alone sets the depth.
fn round_trip_at_1010(w: &mut World, m: usize, a: u32, b: u32) {
    go_long(w, m, a, b, 1_010, 10);
    go_short(w, m, a, b, 1_010, 10);
    assert_eq!(traded(w, m), (100, 20));
    assert_eq!(w.markets[m].book.open_interest, 0);
}

#[test]
fn s7_one_interval_charges_its_share_of_the_period() {
    for (interval, expected) in [(FUNDING_PERIOD, 327_680), (3_600, 40_960), (60, 682)] {
        let mut params = perp_params(0);
        params.funding_interval = interval;
        let Perp { mut w, m, a, b, .. } = perp_with(params);
        round_trip_at_1010(&mut w, m, a, b);
        advance(&mut w, m, interval);

        assert_eq!(w.fund(m), Ok(true));

        assert_eq!(w.funding_units(m), expected, "interval {interval}");
    }
}

#[test]
fn s7_the_step_is_clamped_at_the_mark_of_the_update_and_the_carry_keeps_the_rest() {
    let mut params = perp_params(0);
    params.funding_interval = FUNDING_PERIOD;
    let Perp { mut w, m, a, b, .. } = perp_with(params);
    round_trip_at_1010(&mut w, m, a, b);
    w.set_price(m, 900);
    advance(&mut w, m, FUNDING_PERIOD);

    assert_eq!(w.fund(m), Ok(true));

    assert_eq!(w.funding_units(m), 294_912, "4.5 atoms, 50 bps of 900");
    assert_eq!(w.markets[m].book.funding_index, 4);
    assert_eq!(w.markets[m].book.funding_carry, 32_768);

    w.set_price(m, MARK);
    round_trip_at_1010(&mut w, m, a, b);
    advance(&mut w, m, FUNDING_PERIOD);
    assert_eq!(w.fund(m), Ok(true));
    assert_eq!(w.funding_units(m), 294_912 + 327_680);
    assert_eq!(w.markets[m].book.funding_index, 9);
    assert_eq!(w.markets[m].book.funding_carry, 32_768);
}

#[test]
fn s7_the_premium_is_zero_when_nothing_traded_and_the_interval_is_still_consumed() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_010, 1);
    advance(&mut w, m, 3_600);
    assert_eq!(w.fund(m), Ok(true));
    w.place(m, c, limit(Side::Bid, 1_040, 1)).unwrap();
    advance(&mut w, m, 3_600);

    assert_eq!(w.fund(m), Ok(true));

    assert_eq!(w.funding_units(m), ONE_HOUR_AT_THE_CAP);
    assert_eq!(w.markets[m].book.last_funding_time, w.now);
    assert_eq!(w.fund(m), Ok(false));
}

#[test]
fn s7_a_stale_or_missing_mark_defers_the_update_and_keeps_the_totals() {
    let Perp { mut w, m, a, b, .. } = perp();
    let spot_market = w.add_market(spot_params(1));
    assert_eq!(w.fund(spot_market), Err(E::NotPerpMarket));
    go_long(&mut w, m, a, b, 1_010, 1);
    let totals = traded(&w, m);

    w.now += 3_600;
    assert_eq!(w.fund(m), Ok(false));
    w.set_price(m, 0);
    assert_eq!(w.fund(m), Ok(false));

    assert_eq!(traded(&w, m), totals);
    assert_eq!(w.funding_units(m), 0);
    assert_eq!(w.markets[m].book.last_funding_time, START);
    w.set_price(m, MARK);
    w.markets[m].params.status = STATUS_PAUSED;
    assert_eq!(w.fund(m), Err(E::MarketPaused));
    w.markets[m].params.status = STATUS_ACTIVE;
    w.paused = true;
    assert_eq!(w.fund(m), Err(E::ExchangePaused));
    w.paused = false;
    assert_eq!(w.fund(m), Ok(true));
    assert_eq!(w.funding_units(m), ONE_HOUR_AT_THE_CAP);
    assert_eq!(traded(&w, m), (0, 0));
}

#[test]
fn s7_an_interval_that_does_not_fit_moves_no_index_or_carry_but_clears_the_totals() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_010, 1);
    w.set_funding_index(m, i64::MAX);
    w.markets[m].book.funding_carry = 30_000;
    advance(&mut w, m, 3_600);
    const { assert!(30_000 + ONE_HOUR_AT_THE_CAP >= FUNDING_CARRY_SCALE) };

    assert_eq!(w.fund(m), Ok(true));

    assert_eq!(w.markets[m].book.funding_index, i64::MAX);
    assert_eq!(w.markets[m].book.funding_carry, 30_000);
    assert_eq!(traded(&w, m), (0, 0));
    assert_eq!(w.markets[m].book.last_funding_time, w.now);
    assert_eq!(w.fund(m), Ok(false));
}

#[test]
fn s7_a_fill_at_a_stale_mark_records_nothing_for_funding() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 2);
    w.place(m, c, limit(Side::Bid, 1_010, 1)).unwrap();
    let totals = traded(&w, m);
    w.now += 61;

    let closing = w
        .place(m, a, reduce_only(ioc(Side::Ask, 1_010, 1)))
        .unwrap();

    assert_eq!(closing.filled, 1);
    assert_eq!(traded(&w, m), totals);
}

#[test]
fn s7_longs_pay_and_shorts_receive_when_the_index_rose() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    let equity_before = (w.equity(a), w.equity(b));

    w.markets[m].book.funding_index = 5;
    w.check_invariants();

    assert_eq!(w.equity(a), equity_before.0 - 50);
    assert_eq!(w.equity(b), equity_before.1 + 50);
    w.withdraw(a, Asset::Collateral, 1).unwrap();
    w.withdraw(b, Asset::Collateral, 1).unwrap();
    assert_eq!(position(&w, a, m), (10, -10_050));
    assert_eq!(position(&w, b, m), (-10, 10_050));
    assert_eq!(w.slot(a, m).funding_checkpoint, 5);
    assert_eq!(w.equity(a), equity_before.0 - 50 - 1);
}

#[test]
fn s7_longs_receive_and_shorts_pay_when_the_index_fell() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);

    w.markets[m].book.funding_index = -3;
    w.withdraw(a, Asset::Collateral, 1).unwrap();
    w.withdraw(b, Asset::Collateral, 1).unwrap();

    assert_eq!(position(&w, a, m), (10, -9_970));
    assert_eq!(position(&w, b, m), (-10, 9_970));
}

#[test]
fn s7_funding_is_paid_once_per_seat_checkpoint() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.markets[m].book.funding_index = 5;

    w.withdraw(a, Asset::Collateral, 1).unwrap();
    w.withdraw(a, Asset::Collateral, 1).unwrap();
    w.place(m, a, limit(Side::Bid, 990, 1)).unwrap();

    assert_eq!(position(&w, a, m), (10, -10_050));
}

#[test]
fn s7_funding_keeps_the_right_sign_across_a_position_flip() {
    let Perp { mut w, m, a, b, .. } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    w.markets[m].book.funding_index = 5;

    go_short(&mut w, m, a, b, 1_000, 25);

    assert_eq!(position(&w, a, m), (-15, -10_050 + 25_000));
    assert_eq!(position(&w, b, m), (15, 10_050 - 25_000));
    assert_eq!(w.slot(a, m).funding_checkpoint, 5);
    assert_eq!(w.slot(b, m).funding_checkpoint, 5);

    w.markets[m].book.funding_index = 8;
    w.withdraw(a, Asset::Collateral, 1).unwrap();
    w.withdraw(b, Asset::Collateral, 1).unwrap();

    assert_eq!(position(&w, a, m), (-15, 14_950 + 45));
    assert_eq!(position(&w, b, m), (15, -14_950 - 45));
}

#[test]
fn s7_a_new_position_starts_at_the_current_index_and_owes_nothing_for_the_past() {
    let Perp { mut w, m, a, b, .. } = perp();
    w.markets[m].book.funding_index = 5;

    go_long(&mut w, m, a, b, 1_000, 10);

    assert_eq!(position(&w, a, m), (10, -10_000));
    assert_eq!(w.slot(a, m).funding_checkpoint, 5);
    assert_eq!(w.slot(b, m).funding_checkpoint, 5);
}

#[test]
fn s7_funding_sums_to_zero_across_all_seats() {
    let Perp { mut w, m, a, b, c } = perp();
    go_long(&mut w, m, a, b, 1_000, 10);
    go_long(&mut w, m, c, b, 1_000, 7);
    let total_before = w.equity(a) + w.equity(b) + w.equity(c);

    w.markets[m].book.funding_index = 13;
    for trader in [a, b, c] {
        w.deposit(trader, Asset::Collateral, 1).unwrap();
        w.withdraw(trader, Asset::Collateral, 1).unwrap();
    }

    assert_eq!(w.equity(a) + w.equity(b) + w.equity(c), total_before);
    assert_eq!(w.slot(b, m).quote, 17_000 + 17 * 13);
}

/// A trader with 1,070 of collateral left who is long 10 lots from 1,000.
fn thin_long(w: &mut World, m: usize, maker: u32) -> u32 {
    let d = funded(w, 1_100);
    go_long(w, m, d, maker, 1_000, 10);
    assert_eq!(w.collateral(d), 1_070);
    d
}

/// A trader with 1,070 of collateral left who is short 10 lots from 1,000.
fn thin_short(w: &mut World, m: usize, maker: u32) -> u32 {
    let d = funded(w, 1_100);
    go_short(w, m, d, maker, 1_000, 10);
    assert_eq!(w.collateral(d), 1_070);
    d
}

#[test]
fn s8_a_trader_at_or_above_maintenance_margin_cannot_be_liquidated() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 940);
    assert_eq!(w.equity(d), 470);
    assert_eq!(w.maintenance_margin(d), 470);

    assert!(!w.is_liquidatable(d, m));
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);
    assert_eq!(w.slot(d, m).base, 10);
}

#[test]
fn s8_liquidation_needs_a_fresh_price() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);
    assert!(w.is_liquidatable(d, m));

    w.now += 301;

    assert!(!w.is_liquidatable(d, m));
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    assert_eq!(w.slot(d, m).base, 10);
}

#[test]
fn s9_liquidation_holds_the_mark_to_the_same_age_as_orders() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);
    let max_age = w.markets[m].params.max_price_age;

    w.now += max_age;
    assert!(w.is_liquidatable(d, m), "exactly max_price_age old");
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);

    w.now += 1;
    assert_eq!(w.place(m, c, limit(Side::Bid, 900, 1)), Err(E::StalePrice));
    assert!(!w.is_liquidatable(d, m));
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
}

#[test]
fn s9_no_liquidation_while_the_market_is_dislocated_or_settling_and_it_resumes_when_healthy() {
    const SETTLE_WINDOW: i64 = MIN_SETTLE_WINDOW;
    let mut params = perp_params(0);
    params.settle_window = SETTLE_WINDOW;
    let Perp { mut w, m, b, c, .. } = perp_with(params);
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);
    assert!(w.is_liquidatable(d, m));
    let mut feed: PriceFeed = bytemuck::Zeroable::zeroed();
    feed.price = w.markets[m].price;
    let seen = |price: i64, publish_time: i64| Observation {
        price,
        publish_time,
    };

    w.now += 2;
    w.sync(m, &mut feed, seen(744, w.now)).unwrap();
    assert_eq!(w.markets[m].params.oracle_health, ORACLE_DISLOCATED);
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);

    w.now += 2;
    w.sync(m, &mut feed, seen(744, w.now)).unwrap();
    assert_eq!(w.markets[m].params.oracle_health, ORACLE_SETTLING);
    assert_eq!(w.markets[m].price.price, 744);
    assert!(!w.is_liquidatable(d, m), "settling");
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);

    let window_end = feed.incident.settle_until;
    assert_eq!(window_end, w.now + SETTLE_WINDOW);
    w.now = window_end - 1;
    w.sync(m, &mut feed, seen(745, w.now)).unwrap();
    assert_eq!(w.markets[m].params.oracle_health, ORACLE_SETTLING);
    assert!(
        !w.is_liquidatable(d, m),
        "one second before the window ends"
    );
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);

    w.now = window_end;
    w.sync(m, &mut feed, seen(746, w.now)).unwrap();
    assert_eq!(w.markets[m].params.oracle_health, ORACLE_HEALTHY);
    assert!(w.is_liquidatable(d, m), "healthy again");
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
}

fn liquidator_resting_on_a_second_market(rests: bool) -> (Perp, usize, u32) {
    let mut p = perp();
    let second = p.w.add_market(perp_params(1));
    let d = thin_long(&mut p.w, p.m, p.b);
    if rests {
        p.w.place(second, p.c, limit(Side::Bid, 900, 1)).unwrap();
    }
    p.w.now += 301;
    p.w.set_price(p.m, 930);
    (p, second, d)
}

#[test]
fn s9_a_liquidator_resting_orders_on_a_stale_market_is_refused_until_it_is_fresh() {
    let (Perp { mut w, m, c, .. }, second, d) = liquidator_resting_on_a_second_market(true);
    assert_eq!(w.slot(c, second).base, 0);

    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    assert_eq!(w.slot(d, m).base, 10);

    let range = RangeRequest {
        start: 0,
        count: 10,
        size: 1,
        worst_price: u64::MAX,
        max_takeovers: 1,
    };
    let swept = w.liquidate_range(m, c, &range).unwrap();
    assert_eq!(swept.stopped, Some(LiquidationStatus::StalePrice));
    assert_eq!(w.slot(d, m).base, 10);

    w.set_price(second, MARK);
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
}

#[test]
fn s9_a_liquidator_resting_orders_on_a_settling_market_is_refused_until_it_is_healthy() {
    let (Perp { mut w, m, c, .. }, second, d) = liquidator_resting_on_a_second_market(true);
    w.set_price(second, MARK);
    w.markets[second].params.oracle_health = ORACLE_SETTLING;

    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    assert_eq!(w.slot(d, m).base, 10);

    w.markets[second].params.oracle_health = ORACLE_HEALTHY;
    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
}

#[test]
fn s9_a_liquidator_with_no_orders_on_another_market_ignores_that_markets_state() {
    let (Perp { mut w, m, c, .. }, second, d) = liquidator_resting_on_a_second_market(false);
    w.markets[second].params.oracle_health = ORACLE_SETTLING;

    let outcome = w.liquidate(m, c, d, 1).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
}

#[test]
fn s8_a_long_is_taken_over_at_mark_less_the_penalty_up_to_the_requested_size() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);
    let liquidator_equity = w.equity(c);

    let outcome = w.liquidate(m, c, d, 2).unwrap();

    assert_eq!(
        outcome,
        LiquidationOutcome {
            status: LiquidationStatus::Liquidated,
            liquidated: 2,
            price: 920,
            orders_cancelled: 0,
            penalty_to_insurance: 0,
            insurance_paid: 0,
            fee_seat_paid: 0,
            uncovered: 0,
        }
    );
    assert_eq!(position(&w, d, m), (8, -10_000 + 2 * 920));
    assert_eq!(position(&w, c, m), (2, -2 * 920));
    assert_eq!(w.equity(c), liquidator_equity + 2 * 10);
    assert_eq!(w.collateral(d), 1_070);
}

#[test]
fn s8_a_short_is_taken_over_at_mark_plus_the_penalty() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = thin_short(&mut w, m, b);
    w.set_price(m, 1_070);
    assert_eq!(w.equity(d), 370);
    let liquidator_equity = w.equity(c);

    let outcome = w.liquidate(m, c, d, 4).unwrap();

    assert_eq!((outcome.liquidated, outcome.price), (4, 1_081));
    assert_eq!(position(&w, d, m), (-6, 10_000 - 4 * 1_081));
    assert_eq!(position(&w, c, m), (-4, 4 * 1_081));
    assert_eq!(w.equity(c), liquidator_equity + 4 * 11);
}

#[test]
fn s8_the_size_is_capped_to_the_position() {
    let Perp { mut w, m, b, c, .. } = perp();
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 100).unwrap();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 900);
    assert_eq!(w.equity(d), 70);

    let outcome = w.liquidate(m, c, d, u64::MAX).unwrap();

    // the full penalty is 9 a lot, 90 in all; the target can pay 70, so 7 a lot
    assert_eq!((outcome.liquidated, outcome.price), (10, 893));
    assert_eq!((outcome.insurance_paid, outcome.uncovered), (0, 0));
    assert_eq!(position(&w, d, m), (0, 0));
    assert_eq!(w.collateral(d), 0);
    assert_eq!(w.collateral(INSURANCE_SEAT), 100);
    assert_eq!(w.slot(c, m).base, 10);
    assert_eq!(w.markets[m].params.status, STATUS_ACTIVE);
}

#[test]
fn s8_liquidation_first_cancels_every_open_order_of_the_target_on_that_market() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = funded(&mut w, 2_000);
    go_long(&mut w, m, d, b, 1_000, 10);
    w.place(m, d, limit(Side::Bid, 900, 5)).unwrap();
    w.place(m, c, limit(Side::Bid, 890, 1)).unwrap();
    w.set_price(m, 840);
    assert!(w.is_liquidatable(d, m));

    let outcome = w.liquidate(m, c, d, 1).unwrap();

    assert_eq!(outcome.orders_cancelled, 1);
    assert_eq!(w.slot(d, m).open_bid_lots, 0);
    assert_eq!(w.seat(d).open_orders()[m], 0);
    let bids = w.markets[m].resting(Side::Bid);
    assert_eq!(bids.len(), 1);
    assert_eq!(bids[0].seat, c);
}

#[test]
fn s8_a_liquidation_that_stops_leaves_the_targets_orders_resting() {
    let Perp { mut w, m, b, c, .. } = perp();
    let d = funded(&mut w, 2_000);
    go_long(&mut w, m, d, b, 1_000, 10);
    w.place(m, d, limit(Side::Bid, 900, 5)).unwrap();
    let key = w.key(c);
    let request = |worst_price| LiquidationRequest {
        target: d,
        size: 1,
        worst_price,
    };

    let before = w.bytes();
    let healthy = w.liquidate_with(m, c, key, request(u64::MAX)).unwrap();
    assert_eq!(healthy.status, LiquidationStatus::NotLiquidatable);
    assert!(before == w.bytes());

    w.set_price(m, 840);
    assert!(w.is_liquidatable(d, m));
    let before = w.bytes();
    let too_dear = w.liquidate_with(m, c, key, request(830)).unwrap();
    assert_eq!(too_dear.status, LiquidationStatus::WorstPriceExceeded);
    assert!(before == w.bytes());
    assert_eq!(w.seat(d).open_orders()[m], 1);
    assert_eq!(w.slot(d, m).open_bid_lots, 5);
}

#[test]
fn s8_the_liquidator_must_meet_initial_margin_afterwards() {
    let Perp { mut w, m, b, .. } = perp();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);
    let poor = funded(&mut w, 100);

    let too_much = w.liquidate(m, poor, d, 10).unwrap();
    let short_of_margin = LiquidationStatus::LiquidatorMarginInsufficient;
    assert_eq!(too_much.status, short_of_margin);
    assert_eq!(w.slot(d, m).base, 10);

    let one_lot = w.liquidate(m, poor, d, 1).unwrap();
    assert_eq!((one_lot.liquidated, one_lot.price), (1, 920));
    assert_eq!(w.equity(poor), 100 + 10);
    assert_eq!(w.initial_margin(poor), 93);
}

/// The liquidator holds one lot long on a second market whose funding index stands at
/// its largest value. Settling that funding when the liquidator receives the position
/// overflows its quote: an arithmetic error inside the takeover, not a shortfall of the
/// liquidator's margin, so the call fails with it and changes nothing, where a status
/// would tell the keeper to add collateral.
#[test]
fn s8_a_takeover_that_overflows_fails_instead_of_reading_as_short_of_margin() {
    let mut w = World::new(10, 8);
    let m = w.add_market(perp_params(0));
    let other = w.add_market(perp_params(1));
    let a = funded(&mut w, COLLATERAL);
    let b = funded(&mut w, COLLATERAL);
    let d = thin_long(&mut w, m, b);
    let liquidator = funded(&mut w, COLLATERAL);
    go_long(&mut w, other, liquidator, a, 1_000, 1);
    w.markets[other].book.funding_index = i64::MAX;
    w.set_price(m, 930);
    assert!(w.is_liquidatable(d, m));

    let before = w.bytes();
    assert_eq!(w.liquidate(m, liquidator, d, 10), Err(E::MathOverflow));
    assert!(before == w.bytes());
    assert_eq!(w.slot(d, m).base, 10);
}

#[test]
fn s8_self_liquidation_and_a_market_without_a_position_are_refused() {
    let mut w = World::new(10, 8);
    let m0 = w.add_market(perp_params(0));
    let m1 = w.add_market(perp_params(1));
    let b = funded(&mut w, COLLATERAL);
    let c = funded(&mut w, COLLATERAL);
    let d = thin_long(&mut w, m0, b);
    w.set_price(m0, 930);

    assert_eq!(w.liquidate(m0, d, d, 1), Err(E::SelfLiquidation));
    assert_eq!(w.liquidate(m0, c, d, 0), Err(E::ZeroAmount));
    let elsewhere = w.liquidate(m1, c, d, 1).unwrap();
    assert_eq!(elsewhere.status, LiquidationStatus::NoPosition);
    let nobody = w.liquidate(m0, c, 99, 1).unwrap();
    assert_eq!(nobody.status, LiquidationStatus::TargetSeatNotOpen);
}

#[test]
fn s8_liquidation_is_refused_on_a_spot_market_and_while_paused() {
    let Perp { mut w, m, b, c, .. } = perp();
    let spot_market = w.add_market(spot_params(1));
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 930);

    assert_eq!(w.liquidate(spot_market, c, d, 1), Err(E::NotPerpMarket));
    w.paused = true;
    assert_eq!(w.liquidate(m, c, d, 1), Err(E::ExchangePaused));
    w.paused = false;
    w.markets[m].params.status = STATUS_PAUSED;
    assert_eq!(w.liquidate(m, c, d, 1), Err(E::MarketPaused));
}

#[test]
fn s8_a_flat_target_with_negative_equity_is_covered_by_the_insurance_seat() {
    let Perp { mut w, m, b, c, .. } = perp();
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 850);
    assert_eq!(w.equity(d), -430);
    let liquidator_equity = w.equity(c);

    let outcome = w.liquidate(m, c, d, 10).unwrap();

    assert_eq!(outcome.price, 850, "a bankrupt target pays no penalty");
    assert_eq!((outcome.insurance_paid, outcome.uncovered), (430, 0));
    assert_eq!(w.equity(c), liquidator_equity);
    assert_eq!(w.collateral(d), 0);
    assert_eq!(w.collateral(INSURANCE_SEAT), 570);
    assert_eq!(w.markets[m].params.status, STATUS_ACTIVE);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 0);
}

#[test]
fn s8_no_shortfall_is_settled_while_the_target_still_holds_a_position() {
    let Perp { mut w, m, b, c, .. } = perp();
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let d = thin_long(&mut w, m, b);
    w.set_price(m, 850);

    let outcome = w.liquidate(m, c, d, 4).unwrap();

    assert_eq!((outcome.insurance_paid, outcome.uncovered), (0, 0));
    assert_eq!(w.collateral(INSURANCE_SEAT), 1_000);
    assert_eq!(w.slot(d, m).base, 6);
}

#[test]
fn s8_exhausted_insurance_puts_the_market_in_reduce_only_and_records_the_uncovered_amount() {
    let Perp { mut w, m, b, c, .. } = perp();
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 200).unwrap();
    let d = thin_long(&mut w, m, b);
    let resting = w.place(m, b, limit(Side::Bid, 810, 3)).unwrap();
    w.set_price(m, 850);

    assert_eq!(
        w.collateral(FEE_SEAT),
        30,
        "the taker fee of the opening fill"
    );

    let outcome = w.liquidate(m, c, d, 10).unwrap();

    let paid = (
        outcome.insurance_paid,
        outcome.fee_seat_paid,
        outcome.uncovered,
    );
    assert_eq!(paid, (200, 30, 200));
    assert_eq!(w.collateral(INSURANCE_SEAT), 0);
    assert_eq!(w.collateral(FEE_SEAT), 0);
    assert_eq!(w.collateral(d), -200);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 200);
    assert_eq!(w.markets[m].params.status, STATUS_REDUCE_ONLY);

    assert_eq!(
        w.place(m, c, limit(Side::Bid, 840, 1)),
        Err(E::MarketReduceOnly)
    );
    let shrinking = w.place(m, c, reduce_only(ioc(Side::Ask, 810, 2))).unwrap();
    assert_eq!(shrinking.filled, 2);
    assert_eq!(w.cancel(m, b, seq(&resting)), Ok(()));
    assert_eq!(
        w.withdraw(d, Asset::Collateral, 1),
        Err(E::ShortfallOutstanding)
    );
    assert_eq!(w.close(d), Err(E::SeatNotEmpty));
}

#[test]
fn s8_a_second_uncovered_shortfall_adds_to_the_recorded_amount() {
    let Perp { mut w, m, b, c, .. } = perp();
    let first = thin_long(&mut w, m, b);
    let second = thin_long(&mut w, m, b);
    w.set_price(m, 850);

    let fees = w.collateral(FEE_SEAT);
    assert_eq!(fees, 60, "the taker fees of the two opening fills");

    w.liquidate(m, c, first, 10).unwrap();
    w.liquidate(m, c, second, 10).unwrap();

    assert_eq!(w.markets[m].params.uncovered_shortfall, 860 - 60);
    assert_eq!(w.collateral(first), -430 + 60);
    assert_eq!(w.collateral(second), -430);
    assert_eq!(w.collateral(FEE_SEAT), 0);
}

#[test]
fn s9_publish_time_must_be_later_than_the_previous_one() {
    let Perp { mut w, m, .. } = perp();
    w.now += 10;
    let earlier = w.publish(m, 1_010, START - 1);
    let same = w.publish(m, 1_010, START);

    assert_eq!(earlier, Err(E::PriceTimeWentBackwards));
    assert_eq!(same, Err(E::PriceTimeWentBackwards));
    assert_eq!(w.publish(m, 1_020, START + 5), Ok(()));
    assert_eq!(w.markets[m].price.price, 1_020);
    assert_eq!(w.markets[m].price.publish_time, START + 5);
}

#[test]
fn s9_a_price_that_moves_more_than_max_move_bps_is_rejected() {
    let Perp { mut w, m, .. } = perp();
    w.now += 10;

    assert_eq!(w.publish(m, 1_031, START + 1), Err(E::PriceMoveTooLarge));
    assert_eq!(w.publish(m, 969, START + 1), Err(E::PriceMoveTooLarge));
    assert_eq!(w.publish(m, 0, START + 1), Err(E::ZeroPrice));
    assert_eq!(w.publish(m, 1_030, START + 1), Ok(()));
    w.now += 1;
    assert_eq!(w.publish(m, 1_000, START + 2), Ok(()));
}

#[test]
fn s9_prices_stamped_in_the_past_wait_the_publish_gap_in_rollup_time() {
    let Perp { mut w, m, .. } = perp();
    w.now += 10;

    assert_eq!(w.publish(m, 1_030, START + 1), Ok(()));
    assert_eq!(w.markets[m].price.accepted_at, START + 10);
    assert_eq!(
        w.publish(m, 1_060, START + 2),
        Err(E::PricePublishedTooSoon)
    );
    w.now += 1;
    assert_eq!(w.publish(m, 1_060, START + 2), Ok(()));
    assert_eq!(w.markets[m].price.price, 1_060);
}

#[test]
fn s9_a_reset_is_never_stamped_in_the_future_and_counts_for_the_gap() {
    let Perp { mut w, m, .. } = perp();
    let before = w.markets[m].price;

    assert_eq!(w.reset(m, 900, w.now + 1), Err(E::PriceFromTheFuture));
    assert_eq!(w.markets[m].price, before);
    assert_eq!(w.markets[m].params.status, STATUS_ACTIVE);

    w.now += 10;
    assert_eq!(w.reset(m, 900, START - 1_000), Ok(()));
    assert_eq!(w.markets[m].price.publish_time, START - 1_000);
    assert_eq!(w.markets[m].price.accepted_at, w.now);
    assert_eq!(w.publish(m, 900, w.now), Err(E::PricePublishedTooSoon));
    w.now += 1;
    assert_eq!(w.publish(m, 900, w.now), Ok(()));
}

#[test]
fn s9_a_feed_takes_its_first_price_only_from_the_reset_and_stays_reduce_only() {
    let mut params = perp_params(0);
    params.min_publish_gap = 30;
    let empty = Price {
        price: 0,
        publish_time: 0,
        accepted_at: 0,
    };
    let mut feed = empty;

    for price in [123_450, 1, MAX_PRICE] {
        assert_eq!(
            publish_price(&mut feed, &params, price, 77, 77),
            Err(E::FeedNotSeeded)
        );
    }
    assert_eq!(
        reset_price(&mut feed, &mut params, 0, 78, 78),
        Err(E::ZeroPrice)
    );
    assert_eq!(feed, empty);
    assert_eq!(params.status, STATUS_ACTIVE);

    assert_eq!(reset_price(&mut feed, &mut params, 123_450, 77, 77), Ok(()));
    assert_eq!(feed.price, 123_450);
    assert_eq!(params.status, STATUS_REDUCE_ONLY);
    assert_eq!(
        publish_price(&mut feed, &params, 123_460, 106, 106),
        Err(E::PricePublishedTooSoon)
    );
    assert_eq!(publish_price(&mut feed, &params, 123_460, 107, 107), Ok(()));
    assert_eq!(params.status, STATUS_REDUCE_ONLY, "only resume opens it");
    assert_eq!(resume_market(&mut params, &[]), Ok(()));
    assert_eq!(params.status, STATUS_ACTIVE);
}

#[test]
fn s3_4_an_order_on_a_market_that_never_had_a_price_is_rejected() {
    let Perp { mut w, m, a, .. } = perp();
    w.markets[m].price.price = 0;

    assert_eq!(
        w.place(m, a, limit(Side::Bid, 1_000, 1)),
        Err(E::PriceUnavailable)
    );
}
