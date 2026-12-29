//! A market whose session is closed: no order may open or grow a position, reduce-only
//! orders run and each of their fills may only shrink its maker, and cancels, withdrawals
//! of free collateral and liquidations work as in an open market, since none of them reads
//! the session. Funding stops entirely while closed: no base rate and no imbalance part,
//! and the reopening resumes it with no jump and no charge for the closed span.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;

const PLENTY: u64 = 100_000_000;
const STOCK: u8 = 1;

/// A long of 10 lots, a short of 10 lots, and a seat that holds nothing.
fn world() -> (World, usize, u32, u32, u32) {
    let (mut w, m) = perp_world(perp_params(0));
    let long = funded(&mut w, PLENTY);
    let short = funded(&mut w, PLENTY);
    let flat = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, short, MARK, 10);
    (w, m, long, short, flat)
}

fn base(w: &World, seat: u32, m: usize) -> i64 {
    w.slot(seat, m).base
}

fn closed(reduce_only: bool) -> EngineResult<Trading> {
    session_trading(SESSION_CLOSED, reduce_only, Trading::Open)
}

#[test]
fn an_order_that_is_not_reduce_only_is_refused_while_the_session_is_closed() {
    assert_eq!(closed(false), Err(E::SessionClosed));
    assert_eq!(
        session_trading(SESSION_CLOSED, false, Trading::Stopped),
        Err(E::SessionClosed)
    );
}

#[test]
fn an_open_session_leaves_the_order_as_it_would_run_and_an_unknown_one_is_refused() {
    for trading in [Trading::Open, Trading::Stopped] {
        for reduce_only in [false, true] {
            assert_eq!(
                session_trading(SESSION_OPEN, reduce_only, trading),
                Ok(trading)
            );
        }
    }
    assert_eq!(
        session_trading(SESSION_REOPENING, true, Trading::Open),
        Err(E::SessionTransitionInvalid)
    );
}

#[test]
fn a_reduce_only_sale_while_closed_skips_a_bid_that_would_open_a_position_and_fills_the_short() {
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let flat_seat = w.seats[flat as usize];
    w.trading = closed(true).unwrap();

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK - 10, 10)))
        .unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(
        w.seats[flat as usize], flat_seat,
        "the flat seat's bid would have opened a position and is skipped"
    );
    assert_eq!([base(&w, long, m), base(&w, short, m)], [0, 0]);
}

#[test]
fn a_reduce_only_fill_while_closed_stops_where_its_maker_is_flat() {
    let (mut w, m, long, short, _) = world();
    w.place(m, short, post_only(Side::Bid, MARK, 20)).unwrap();
    w.trading = closed(true).unwrap();

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK, 10)))
        .unwrap();

    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(
        base(&w, short, m),
        0,
        "the short closes and does not turn long"
    );
}

#[test]
fn cancels_and_withdrawals_of_free_collateral_work_while_closed() {
    let (mut w, m, long, _, flat) = world();
    let resting = w
        .place(m, flat, post_only(Side::Bid, MARK - 50, 3))
        .unwrap();
    w.trading = closed(true).unwrap();

    w.cancel(m, flat, seq(&resting)).unwrap();
    assert!(w.markets[m].resting(Side::Bid).is_empty());
    w.withdraw(flat, Asset::Collateral, PLENTY).unwrap();
    assert_eq!(w.collateral(flat), 0);
    w.withdraw(long, Asset::Collateral, 1_000).unwrap();
}

#[test]
fn a_seat_under_maintenance_is_liquidated_while_closed() {
    let (mut w, m) = perp_world(perp_params(0));
    let maker = funded(&mut w, PLENTY);
    let liquidator = funded(&mut w, PLENTY);
    let thin = funded(&mut w, 1_100);
    buy_from(&mut w, m, thin, maker, MARK, 10);
    w.trading = closed(true).unwrap();
    w.set_price(m, 930);
    assert!(w.is_liquidatable(thin, m));

    let outcome = w.liquidate(m, liquidator, thin, 10).unwrap();

    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(base(&w, thin, m) < 10);
}

#[test]
fn funding_stops_while_closed_and_resumes_after_the_reopening_with_no_jump_and_no_back_charge() {
    let (mut w, m, long, _, _) = world();
    let interval = w.markets[m].params.funding_interval;
    let at_start = w.now - w.now.rem_euclid(interval);
    w.markets[m].params.max_price_age = 100 * interval;
    let rate = FundingRateParams {
        base_micro_bp: 1_000_000,
        skew_max_micro_bp: 10_000_000,
        scale_atoms: 10_000,
        mult_ppm: 500_000,
        cap_bps: 25,
    };
    let inputs = |w: &World| StepInputs {
        interval,
        mark: w.markets[m].price.price,
        publish_time: w.markets[m].price.publish_time,
        max_price_age: w.markets[m].params.max_price_age,
        healthy: true,
        market_paused: false,
        exchange_paused: false,
        pauses: PauseRecord::default(),
        rate,
    };
    let mut clock = FundingClock::zeroed();
    start_clock(&mut clock, interval, at_start).unwrap();
    let held = inputs(&w);
    house_moved(
        &mut clock,
        &mut w.markets[m].book,
        &held,
        at_start,
        true,
        -10,
    )
    .unwrap();
    let settle = |w: &mut World, clock: &mut FundingClock, now: i64| {
        let held = inputs(w);
        touch_clock(clock, &mut w.markets[m].book, &held, now, true).unwrap();
    };

    settle(&mut w, &mut clock, at_start + interval);
    let open_hour = w.funding_units(m);
    assert!(open_hour > 0, "an open hour charges the long");

    let at_close = at_start + interval;
    let held = inputs(&w);
    change_session(
        &mut clock,
        &mut w.markets[m].book,
        &held,
        at_close,
        true,
        STOCK,
        SESSION_CLOSED,
    )
    .unwrap();
    let equity_closed = w.equity(long);
    for hours in 1..=5 {
        settle(&mut w, &mut clock, at_close + hours * interval);
        assert_eq!(
            w.funding_units(m),
            open_hour,
            "no base rate and no imbalance part"
        );
        assert_eq!(clock.rate, 0);
    }
    assert_eq!(
        w.equity(long),
        equity_closed,
        "the long pays nothing while closed"
    );

    let at_reopen = at_close + 5 * interval + interval / 2;
    settle(&mut w, &mut clock, at_reopen);
    let held = inputs(&w);
    change_session(
        &mut clock,
        &mut w.markets[m].book,
        &held,
        at_reopen,
        true,
        STOCK,
        SESSION_OPEN,
    )
    .unwrap();
    assert_eq!(w.funding_units(m), open_hour, "the reopening moves nothing");

    settle(&mut w, &mut clock, at_close + 6 * interval);
    let half_hour = w.funding_units(m) - open_hour;
    assert!(half_hour > 0);
    assert!(
        half_hour * 2 <= open_hour + 1,
        "the first step after the reopening charges its open half hour, not the closed span"
    );
}

const CLOSE_AT: i64 = 1_000_000;

fn closable_market() -> (MarketParams, Price) {
    let params = MarketParams {
        max_price_age: 10,
        ..perp_params(0)
    };
    let price = Price {
        price: MARK,
        publish_time: CLOSE_AT,
        accepted_at: CLOSE_AT,
    };
    (params, price)
}

#[test]
fn a_stale_close_is_refused() {
    let (params, price) = closable_market();
    assert_eq!(require_closable(&params, &price, CLOSE_AT + 10), Ok(()));
    assert_eq!(
        require_closable(&params, &price, CLOSE_AT + 11),
        Err(E::SessionTransitionInvalid)
    );
    assert_eq!(
        require_closable(&params, &price, CLOSE_AT - 1),
        Err(E::SessionTransitionInvalid),
        "a mark dated after the clock is not fresh"
    );
}

#[test]
fn a_close_on_a_paused_dislocated_or_settling_market_is_refused() {
    let (params, price) = closable_market();
    let paused = MarketParams {
        status: STATUS_PAUSED,
        ..params
    };
    assert_eq!(
        require_closable(&paused, &price, CLOSE_AT),
        Err(E::SessionTransitionInvalid)
    );
    for health in [ORACLE_DISLOCATED, ORACLE_SETTLING] {
        let unhealthy = MarketParams {
            oracle_health: health,
            ..params
        };
        assert_eq!(
            require_closable(&unhealthy, &price, CLOSE_AT),
            Err(E::SessionTransitionInvalid)
        );
    }
    let reduce_only = MarketParams {
        status: STATUS_REDUCE_ONLY,
        ..params
    };
    assert_eq!(require_closable(&reduce_only, &price, CLOSE_AT), Ok(()));
}

#[test]
fn a_close_with_no_mark_is_refused() {
    let (params, price) = closable_market();
    let unpriced = Price { price: 0, ..price };
    assert_eq!(
        require_closable(&params, &unpriced, CLOSE_AT),
        Err(E::SessionTransitionInvalid)
    );
}
