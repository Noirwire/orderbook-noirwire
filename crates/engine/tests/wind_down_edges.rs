//! Edges of the dead-feed wind-down
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.9): the health of a
//! market with one lot or none left to settle, a price accepted after the start, a seat
//! bankrupt across several markets and a seat with nothing left.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

const DEAD_AFTER: u32 = 3_600;

fn world(markets: u8) -> World {
    let mut w = World::new(12, 16);
    for id in 0..markets {
        let mut params = free_perp();
        params.market_id = id;
        w.add_market(params);
    }
    w
}

/// Lets `m`'s feed, last marked at `mark`, fall silent for `DEAD_AFTER` and winds it down
/// at that mark.
fn wind_down(w: &mut World, m: usize, mark: u64) -> WindDown {
    w.set_price(m, mark);
    let marked = w.markets[m].price.publish_time;
    w.now += i64::from(DEAD_AFTER);
    let feed = DeadFeed {
        now: w.now,
        dead_after: DEAD_AFTER,
        source_publish_time: marked,
        observed_publish_time: Some(marked),
        incident_since: 0,
        session: SESSION_OPEN,
        session_changed_at: 0,
    };
    let mut record = WindDown::default();
    let mut view = w.markets[m].as_mut();
    start_wind_down(&mut view, &mut record, &feed, mark, Starter::Admin).unwrap();
    record
}

fn settle(
    w: &mut World,
    m: usize,
    record: &mut WindDown,
    seat: u32,
    room: Option<u64>,
) -> WindDownSettlement {
    let mut view = w.markets[m].as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    settle_wound_down(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        record,
        seat,
        room,
    )
    .unwrap()
    .unwrap()
}

fn health(w: &World, m: usize) -> u8 {
    w.markets[m].params.oracle_health
}

/// A collateral withdrawal without the world's invariant check, which does not hold while
/// one side of a wound-down position is settled and the other is not.
fn withdraw_mid_wind_down(w: &mut World, seat: u32, amount: u64) -> EngineResult<()> {
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: &risks,
        hash: sha,
    };
    let key = w.key(seat);
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    withdraw_held(
        &mut ledger,
        None,
        &env,
        Trader { seat, owner: &key },
        Asset::Collateral,
        amount,
        &Hold::default(),
    )
}

/// The one market with a long and a short of `lots` bought at 1,000 and a third seat
/// holding only collateral.
fn one_market(lots: u64) -> (World, u32, u32, u32) {
    let mut w = world(1);
    let long = funded(&mut w, 2_000);
    let short = funded(&mut w, 2_000);
    let bystander = funded(&mut w, 500);
    if lots > 0 {
        buy_from(&mut w, 0, long, short, MARK, lots);
    }
    (w, long, short, bystander)
}

#[test]
fn with_no_lot_open_the_market_is_healthy_and_collateral_leaves() {
    let (mut w, _, _, bystander) = one_market(0);

    let record = wind_down(&mut w, 0, MARK);

    assert_eq!(health(&w, 0), ORACLE_HEALTHY);
    assert_eq!(record.short_lots, 0);
    w.withdraw(bystander, Asset::Collateral, 500).unwrap();
}

#[test]
fn one_lot_keeps_the_market_settling_until_both_sides_of_it_are_settled() {
    for long_first in [true, false] {
        let (mut w, long, short, bystander) = one_market(1);
        let mut record = wind_down(&mut w, 0, MARK);
        let order = if long_first {
            [long, short]
        } else {
            [short, long]
        };

        assert_eq!(health(&w, 0), ORACLE_SETTLING, "long first: {long_first}");
        settle(&mut w, 0, &mut record, order[0], None);
        assert_eq!(health(&w, 0), ORACLE_SETTLING, "long first: {long_first}");
        assert_eq!(
            withdraw_mid_wind_down(&mut w, bystander, 500),
            Err(EngineError::OracleIncident),
            "one side of one lot is still held, long first: {long_first}"
        );
        settle(&mut w, 0, &mut record, order[1], None);
        assert_eq!(health(&w, 0), ORACLE_HEALTHY, "long first: {long_first}");
        w.withdraw(bystander, Asset::Collateral, 500).unwrap();
    }
}

#[test]
fn a_price_accepted_after_the_start_changes_no_settlement_and_allows_no_second_start() {
    let (mut w, long, short, _) = one_market(10);
    let mut record = wind_down(&mut w, 0, 900);
    let params = w.markets[0].params;
    let now = w.now;

    publish_price(&mut w.markets[0].price, &params, 920, now, now).unwrap();

    assert_eq!(w.markets[0].price.price, 920);
    assert_eq!(record.price, 900);
    assert_eq!(health(&w, 0), ORACLE_SETTLING);
    let silent_again = DeadFeed {
        now: now + i64::from(DEAD_AFTER),
        dead_after: DEAD_AFTER,
        source_publish_time: now,
        observed_publish_time: Some(now),
        incident_since: 0,
        session: SESSION_OPEN,
        session_changed_at: 0,
    };
    let before = w.bytes();
    let mut view = w.markets[0].as_mut();
    assert_eq!(
        start_wind_down(&mut view, &mut record, &silent_again, 920, Starter::Admin),
        Err(EngineError::WindDownState)
    );
    assert_eq!(w.bytes(), before);
    settle(&mut w, 0, &mut record, long, None);
    settle(&mut w, 0, &mut record, short, None);
    assert_eq!(w.collateral(long), 2_000 - 1_000);
    assert_eq!(w.collateral(short), 2_000 + 1_000);
}

/// A seat long 10 lots on two markets bought at 1,000 with 2,100 of collateral, which
/// falls of both marks to 850 leave owing 900.
fn long_on_two_markets(insurance: u64) -> (World, u32, u32) {
    let mut w = world(2);
    let holder = funded(&mut w, 2_100);
    let other = funded(&mut w, 100_000);
    for m in 0..2 {
        buy_from(&mut w, m, holder, other, MARK, 10);
    }
    if insurance > 0 {
        w.deposit(INSURANCE_SEAT, Asset::Collateral, insurance)
            .unwrap();
    }
    (w, holder, other)
}

#[test]
fn a_debt_over_several_markets_is_paid_only_by_the_settlement_that_leaves_the_seat_flat() {
    let (mut w, holder, _) = long_on_two_markets(10_000);
    let mut first = wind_down(&mut w, 0, 850);
    let mut second = wind_down(&mut w, 1, 850);

    let early = settle(&mut w, 0, &mut first, holder, None);
    assert_eq!(
        (early.insurance_paid, early.fee_seat_paid, early.uncovered),
        (0, 0, 0),
        "a leg is still held"
    );
    assert_eq!(w.collateral(holder), 600);

    let last = settle(&mut w, 1, &mut second, holder, None);
    assert_eq!((last.insurance_paid, last.uncovered), (900, 0));
    assert_eq!(w.collateral(holder), 0);
    assert_eq!(w.collateral(INSURANCE_SEAT), 9_100);
}

#[test]
fn the_room_covers_only_what_the_last_settlement_lost_and_the_rest_is_recorded_there() {
    let (mut w, holder, _) = long_on_two_markets(10_000);
    w.deposit(FEE_SEAT, Asset::Collateral, 100).unwrap();
    let mut first = wind_down(&mut w, 0, 850);
    let mut second = wind_down(&mut w, 1, 850);
    settle(&mut w, 0, &mut first, holder, Some(u64::MAX));

    let last = settle(&mut w, 1, &mut second, holder, Some(400));

    assert_eq!(
        (last.insurance_paid, last.fee_seat_paid, last.uncovered),
        (400, 100, 400)
    );
    assert_eq!(w.collateral(holder), -400);
    assert_eq!(w.markets[0].params.uncovered_shortfall, 0);
    assert_eq!(w.markets[1].params.uncovered_shortfall, 400);
}

#[test]
fn a_seat_left_in_debt_is_not_settled_or_charged_a_second_time() {
    let (mut w, long, short, _) = one_market(10);
    let mut record = wind_down(&mut w, 0, 750);
    let settled = settle(&mut w, 0, &mut record, long, None);
    assert_eq!(settled.uncovered, 500);
    settle(&mut w, 0, &mut record, short, None);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    let before = w.bytes();

    let again = settle(&mut w, 0, &mut record, long, None);

    assert_eq!(again, WindDownSettlement::default());
    assert_eq!(w.bytes(), before);
    assert_eq!(w.cover_shortfall(0, long).unwrap(), 500);
    assert_eq!(w.cover_shortfall(0, long).unwrap(), 0);
}

#[test]
fn a_seat_with_nothing_left_is_settled_as_nothing() {
    let mut w = world(1);
    let long = funded(&mut w, 1_000);
    let short = funded(&mut w, 2_000);
    let empty = w.open();
    buy_from(&mut w, 0, long, short, MARK, 10);
    let mut record = wind_down(&mut w, 0, 900);
    settle(&mut w, 0, &mut record, long, None);
    settle(&mut w, 0, &mut record, short, None);
    assert_eq!(w.collateral(long), 0, "the loss took all of it");

    for seat in [long, empty] {
        let before = w.bytes();
        assert_eq!(
            settle(&mut w, 0, &mut record, seat, None),
            WindDownSettlement::default()
        );
        assert_eq!(w.cover_shortfall(0, seat).unwrap(), 0);
        assert_eq!(w.bytes(), before, "seat {seat}");
    }
    w.close(long).unwrap();
    let before = w.bytes();
    assert_eq!(
        settle(&mut w, 0, &mut record, long, None),
        WindDownSettlement::default(),
        "a closed seat"
    );
    assert_eq!(w.bytes(), before);
}
