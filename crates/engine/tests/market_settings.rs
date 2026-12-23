//! The settings a retail market runs with on the next layout: the minimum order, judged
//! at the order's own price and a market order at the mark, with a reduce-only order that
//! closes the whole position always let through; and leverage as the market's margins,
//! which change only while the market takes no opening order and judge the next opening
//! order at once while every position already held stays.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

/// One USDC of notional, the minimum a market takes at launch.
const MINIMUM: u64 = 1_000_000;
const PLENTY: u64 = 100_000_000;

/// A perp market priced to the atom (tick 1) whose orders are held to `MINIMUM` by `rule`.
fn minimum_world(rule: MinimumNotional) -> (World, usize) {
    let mut params = perp_params(0);
    params.tick = 1;
    params.min_notional = MINIMUM;
    let (mut w, m) = perp_world(params);
    w.minimum = rule;
    (w, m)
}

const BOTH_RULES: [MinimumNotional; 2] = [
    MinimumNotional::EveryOrderAtItsPrice,
    MinimumNotional::ClosingExempt,
];

#[test]
fn an_order_at_its_own_price_is_held_to_the_minimum_to_the_atom_under_either_rule() {
    for rule in BOTH_RULES {
        let (mut w, m) = minimum_world(rule);
        let seat = funded(&mut w, PLENTY);
        // 999 * 1,001 and 1,001 * 999 are 999,999; 1,000 * 1,000 is 1,000,000.
        assert_eq!(
            w.place(m, seat, post_only(Side::Bid, 999, 1_001)),
            Err(EngineError::NotionalTooSmall),
            "{rule:?}"
        );
        assert_eq!(
            w.place(m, seat, post_only(Side::Ask, 1_001, 999)),
            Err(EngineError::NotionalTooSmall),
            "{rule:?}"
        );
        let rested = w
            .place(m, seat, post_only(Side::Bid, 1_000, 1_000))
            .unwrap();
        assert_eq!(sizes(&rested), (0, 1_000, 0), "{rule:?}");
        let rested = w.place(m, seat, limit(Side::Ask, 1_001, 1_000)).unwrap();
        assert_eq!(sizes(&rested), (0, 1_000, 0), "{rule:?}");
    }
}

#[test]
fn a_market_order_is_held_to_the_minimum_at_the_mark_and_before_at_its_worst_price() {
    let (mut w, m) = minimum_world(MinimumNotional::ClosingExempt);
    let seat = funded(&mut w, PLENTY);
    // 333,333 * 3 is 999,999 and 250,000 * 4 is 1,000,000, whatever the worst price says.
    w.markets[m].price.price = 333_333;
    assert_eq!(
        w.place(m, seat, market(Side::Bid, 340_000, 3)),
        Err(EngineError::NotionalTooSmall)
    );
    w.markets[m].price.price = 250_000;
    let accepted = w.place(m, seat, market(Side::Bid, 250_000, 4)).unwrap();
    assert_eq!(sizes(&accepted), (0, 0, 4), "nothing fills or rests");
    // At a mark of 1,000: 999 lots are 999,000 at the mark though 1,038,960 at the worst
    // price of 1,040, and 1,000 lots sold no lower than 960 are 1,000,000 at the mark
    // though 960,000 at the worst price.
    w.markets[m].price.price = 1_000;
    let (bid, ask) = (market(Side::Bid, 1_040, 999), market(Side::Ask, 960, 1_000));
    assert_eq!(w.place(m, seat, bid), Err(EngineError::NotionalTooSmall));
    assert!(w.place(m, seat, ask).is_ok());

    let (mut before, m) = minimum_world(MinimumNotional::EveryOrderAtItsPrice);
    let seat = funded(&mut before, PLENTY);
    assert!(before.place(m, seat, bid).is_ok());
    assert_eq!(
        before.place(m, seat, ask),
        Err(EngineError::NotionalTooSmall)
    );
}

#[test]
fn a_market_order_with_no_mark_is_refused_for_the_mark_not_the_minimum() {
    let (mut w, m) = minimum_world(MinimumNotional::ClosingExempt);
    let seat = funded(&mut w, PLENTY);
    w.markets[m].price.price = 0;
    assert_eq!(
        w.place(m, seat, market(Side::Bid, 1_000, 1_000)),
        Err(EngineError::PriceUnavailable)
    );
}

/// `long` holds 5 lots bought from `short` at 1,000 (5,000 of notional, far below the
/// minimum, which the market takes on only once they are held), and `bidder` rests 1,000
/// lots at 1,000.
fn small_positions(rule: MinimumNotional) -> (World, usize, u32, u32) {
    let (mut w, m) = minimum_world(rule);
    w.markets[m].params.min_notional = 0;
    let long = funded(&mut w, PLENTY);
    let short = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, short, 1_000, 5);
    w.markets[m].params.min_notional = MINIMUM;
    let bidder = funded(&mut w, PLENTY);
    w.place(m, bidder, post_only(Side::Bid, 1_000, 1_000))
        .unwrap();
    (w, m, long, short)
}

#[test]
fn a_reduce_only_order_closing_a_small_position_passes_and_a_partial_one_does_not() {
    let (mut w, m, long, short) = small_positions(MinimumNotional::ClosingExempt);
    assert_eq!(
        w.place(m, long, reduce_only(ioc(Side::Ask, 1_000, 4))),
        Err(EngineError::NotionalTooSmall),
        "4 of 5 lots leave a position"
    );
    assert_eq!(
        w.place(m, long, reduce_only(ioc(Side::Bid, 1_000, 5))),
        Err(EngineError::NotionalTooSmall),
        "a bid does not close a long"
    );
    let closed = w
        .place(m, long, reduce_only(market(Side::Ask, 960, 5)))
        .unwrap();
    assert_eq!(closed.filled, 5);
    assert_eq!(w.seats[long as usize].slot(m).unwrap().base, 0);
    assert!(
        w.place(m, short, reduce_only(ioc(Side::Bid, 1_000, 7)))
            .is_ok(),
        "more than the position closes it too"
    );

    let (mut before, m, long, _) = small_positions(MinimumNotional::EveryOrderAtItsPrice);
    assert_eq!(
        before.place(m, long, reduce_only(market(Side::Ask, 960, 5))),
        Err(EngineError::NotionalTooSmall),
        "the current layout holds a closing order to the minimum too"
    );
}

/// A perp at five times leverage, 2,000 bps of initial margin, with no fees so a seat's
/// margin is its collateral to the atom.
fn five_times(status: u8) -> MarketParams {
    let mut params = free_perp();
    params.im_bps = 2_000;
    params.status = status;
    params
}

#[test]
fn margins_change_only_while_the_market_takes_no_opening_order() {
    let active = five_times(STATUS_ACTIVE);
    assert_eq!(active.check_leverage_change(2_000, 500), Ok(()));
    for (im_bps, mm_bps) in [(2_500, 500), (2_000, 600), (1_000, 400)] {
        assert_eq!(
            active.check_leverage_change(im_bps, mm_bps),
            Err(EngineError::LeverageChangeUnsafe),
            "{im_bps} {mm_bps}"
        );
    }
    for status in [STATUS_REDUCE_ONLY, STATUS_PAUSED] {
        let restricted = five_times(status);
        for (im_bps, mm_bps) in [(2_500, 500), (2_500, 600), (1_000, 100), (2_000, 500)] {
            assert_eq!(
                restricted.check_leverage_change(im_bps, mm_bps),
                Ok(()),
                "{status} {im_bps} {mm_bps}"
            );
        }
        assert_eq!(
            restricted.check_leverage_change(2_000, 500 + MAX_MM_RISE_BPS + 1),
            Err(EngineError::LeverageChangeUnsafe),
            "maintenance rises by {MAX_MM_RISE_BPS} bps at most"
        );
    }
}

#[test]
fn a_raised_initial_margin_judges_the_next_opening_order_and_leaves_what_is_held() {
    let (mut w, m) = perp_world(five_times(STATUS_ACTIVE));
    let maker = funded(&mut w, PLENTY);
    w.place(m, maker, post_only(Side::Ask, 1_000, 3_000))
        .unwrap();
    // 1,000 lots at 1,000 is 1,000,000, and a fifth of it is 200,000: five times leverage.
    let first = funded(&mut w, 200_000);
    let opened = w.place(m, first, ioc(Side::Bid, 1_000, 1_000)).unwrap();
    assert_eq!(opened.filled, 1_000);

    w.markets[m].params.status = STATUS_REDUCE_ONLY;
    w.markets[m]
        .params
        .check_leverage_change(2_500, 500)
        .unwrap();
    w.markets[m].params.im_bps = 2_500;
    w.markets[m].params.status = STATUS_ACTIVE;

    let second = funded(&mut w, 200_000);
    assert_eq!(
        w.place(m, second, ioc(Side::Bid, 1_000, 1_000)),
        Err(EngineError::InsufficientMargin),
        "a quarter of 1,000,000 is 250,000"
    );
    let four_times = w.place(m, second, ioc(Side::Bid, 1_000, 800)).unwrap();
    assert_eq!(four_times.filled, 800, "a quarter of 800,000 is 200,000");
    assert_eq!(
        w.seats[first as usize].slot(m).unwrap().base,
        1_000,
        "the position opened at five times stays"
    );
}

/// Sets the margins as the next layout's market update does.
fn changed(params: &mut MarketParams, im_bps: u16, mm_bps: u16) -> EngineResult<()> {
    params.change_leverage(im_bps, mm_bps)?;
    params.im_bps = im_bps;
    params.mm_bps = mm_bps;
    Ok(())
}

#[test]
fn maintenance_rises_once_per_restriction_however_many_updates_it_holds() {
    let mut params = five_times(STATUS_REDUCE_ONLY);
    assert_eq!(changed(&mut params, 2_000, 600), Ok(()));
    assert_eq!(params.margin_risen, 1);
    for (im_bps, mm_bps) in [(2_000, 601), (2_000, 700)] {
        assert_eq!(
            changed(&mut params, im_bps, mm_bps),
            Err(EngineError::LeverageChangeUnsafe),
            "a second rise of the same restriction, to {mm_bps}"
        );
    }
    assert_eq!(params.mm_bps, 600);
    assert_eq!(
        changed(&mut params, 2_000, 550),
        Ok(()),
        "a fall is not limited"
    );
    assert_eq!(
        changed(&mut params, 2_000, 600),
        Err(EngineError::LeverageChangeUnsafe),
        "nor is rising back what fell"
    );
    assert_eq!(
        changed(&mut params, 2_500, 550),
        Ok(()),
        "initial margin moves alone"
    );
    params.status = STATUS_PAUSED;
    assert_eq!(
        changed(&mut params, 2_500, 560),
        Err(EngineError::LeverageChangeUnsafe),
        "pausing a reduce-only market is the same restriction"
    );
}

#[test]
fn resuming_ends_the_restriction_and_the_next_one_may_raise_maintenance_again() {
    let (mut w, m) = perp_world(five_times(STATUS_REDUCE_ONLY));
    assert_eq!(changed(&mut w.markets[m].params, 2_000, 600), Ok(()));
    assert_eq!(w.resume(m), Ok(()));
    assert_eq!(w.markets[m].params.margin_risen, 0);
    assert_eq!(
        changed(&mut w.markets[m].params, 2_000, 700),
        Err(EngineError::LeverageChangeUnsafe),
        "an active market takes no change"
    );
    w.markets[m].params.status = STATUS_PAUSED;
    assert_eq!(changed(&mut w.markets[m].params, 2_000, 700), Ok(()));
    assert_eq!(w.markets[m].params.mm_bps, 700);
}
