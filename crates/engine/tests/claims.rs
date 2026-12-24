//! docs/next-layout/07-orders-seats-and-trader-calls.md 3.4.1: an order may claim a
//! market slot, and so needs the `new_claims` gate, exactly when the matching would give
//! the seat a slot it does not hold.

mod common;

use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;

fn may_claim(w: &World, seat: u32, market: usize, reduce_only: bool) -> EngineResult<bool> {
    order_may_claim(&w.seats, None, seat, &w.markets[market].params, reduce_only)
}

/// Whether placing the order changed the seat's slots, the thing the gate stands for.
fn claimed_by_placing(w: &mut World, seat: u32, market: usize, reduce_only: bool) -> bool {
    let before = w.wide(seat);
    let mut order = limit(Side::Bid, 1_000, 1);
    order.reduce_only = reduce_only;
    let _ = w.place(market, seat, order);
    let after = w.wide(seat);
    let held = |wide: &Wide| wide.holds_slot(market).unwrap();
    !held(&before) && held(&after)
}

#[test]
fn a_seat_with_no_slot_of_the_market_may_claim_and_one_that_holds_it_may_not() {
    let (mut w, m) = perp_world(perp_params(0));
    let maker = funded(&mut w, 1_000_000);
    let holder = funded(&mut w, 1_000_000);
    assert_eq!(may_claim(&w, holder, m, false), Ok(true));
    buy_from(&mut w, m, holder, maker, 1_000, 1);
    assert_eq!(
        may_claim(&w, holder, m, false),
        Ok(false),
        "a position holds it"
    );

    let seat = funded(&mut w, 1_000_000);
    assert_eq!(may_claim(&w, seat, m, false), Ok(true));
    assert!(claimed_by_placing(&mut w, seat, m, false));
    assert_eq!(
        may_claim(&w, seat, m, false),
        Ok(false),
        "a resting order holds it"
    );
}

#[test]
fn a_reduce_only_order_never_claims() {
    let (mut w, m) = perp_world(perp_params(0));
    let seat = funded(&mut w, 1_000_000);
    assert_eq!(may_claim(&w, seat, m, true), Ok(false));
    assert!(!claimed_by_placing(&mut w, seat, m, true));
}

#[test]
fn a_spot_order_claims_no_slot() {
    let mut w = World::new(8, 8);
    let m = w.add_market(spot_params(0));
    let seat = funded(&mut w, 1_000_000);
    assert_eq!(may_claim(&w, seat, m, false), Ok(false));
}

#[test]
fn a_seat_that_is_not_open_or_holds_pool_positions_unread_is_refused() {
    let (mut w, m) = perp_world(perp_params(0));
    let free = w.open();
    w.close(free).unwrap();
    assert_eq!(may_claim(&w, free, m, false), Err(E::SeatNotOpen));
    assert_eq!(may_claim(&w, 10_000, m, false), Err(E::SeatOutOfRange));

    let pooled = funded(&mut w, 1_000_000);
    w.seats[pooled as usize].overflow_count = 1;
    assert_eq!(
        may_claim(&w, pooled, m, false),
        Err(E::ChainIncomplete),
        "leaving the pool out never hides a slot"
    );
}
