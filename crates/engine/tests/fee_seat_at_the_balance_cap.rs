//! A fill whose fee the fee seat cannot hold does not happen: the taker stops there and
//! the maker keeps its order.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

#[test]
fn a_fee_seat_at_the_balance_cap_stops_the_taker_before_any_money_moves() {
    let (mut w, m) = perp_world(perp_params(0));
    let maker = funded(&mut w, 1_000_000);
    let taker = funded(&mut w, 1_000_000);
    let cap = i64::try_from(BALANCE_CAP).unwrap();
    w.custody_collateral += i128::from(cap - w.collateral(FEE_SEAT));
    w.seats[FEE_SEAT as usize].collateral = cap;
    w.place(m, maker, limit(Side::Ask, MARK, 10)).unwrap();
    let held =
        |w: &World| [maker, taker, FEE_SEAT].map(|seat| (w.collateral(seat), w.seat(seat).perp()));
    let before = held(&w);
    let outcome = w.place(m, taker, ioc(Side::Bid, MARK, 10)).unwrap();
    assert_eq!((outcome.filled, outcome.fee_paid), (0, 0));
    assert_eq!(w.markets[m].resting(Side::Ask)[0].remaining, 10);
    assert_eq!(held(&w), before);
}
