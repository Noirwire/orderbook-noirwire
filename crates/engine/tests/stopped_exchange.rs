//! Reduce-only orders while the next layout stops new risk (the exchange paused or its
//! core switch closed): a fill may take neither side further from flat. A resting order
//! whose maker such a fill would grow is never filled; matching stops in front of it, it
//! stays on the book as it was, and the rest of the reduce-only order is cancelled.
//! While the exchange takes new risk the same order fills it as before.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

const PLENTY: u64 = 100_000_000;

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
    w.seats[seat as usize].slot(m).unwrap().base
}

#[test]
fn under_a_stop_a_reduce_only_sale_stops_at_a_bid_that_would_grow_its_maker_and_leaves_it_resting()
{
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let bids = w.markets[m].resting(Side::Bid);
    let seats = w.seats.clone();
    w.trading = Trading::Stopped;

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK - 10, 10)))
        .unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (0, 0, 10));
    assert_eq!(sold.fee_paid, 0);
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        bids,
        "the bid of the flat seat stays on top, whole, and the short's behind it"
    );
    for seat in [long, short, flat] {
        assert_eq!(w.seats[seat as usize], seats[seat as usize], "seat {seat}");
    }
}

#[test]
fn under_a_stop_a_reduce_only_sale_fills_the_bids_that_shrink_their_makers_and_stops_at_the_first_that_grows(
) {
    let (mut w, m, long, short, flat) = world();
    w.place(m, short, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, flat, post_only(Side::Bid, MARK - 10, 6))
        .unwrap();
    w.trading = Trading::Stopped;

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK - 10, 10)))
        .unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (4, 0, 6));
    assert_eq!(sold.filled_notional, 4 * MARK);
    assert_eq!(
        [base(&w, long, m), base(&w, short, m), base(&w, flat, m)],
        [6, -6, 0],
        "the short bought 4 of its 10 back and the flat seat bought nothing"
    );
    let bids = w.markets[m].resting(Side::Bid);
    assert_eq!(bids.len(), 1);
    assert_eq!(
        (bids[0].seat, bids[0].price, bids[0].remaining),
        (flat, MARK - 10, 6)
    );
}

#[test]
fn under_a_stop_a_bid_that_takes_its_short_maker_exactly_flat_fills() {
    let (mut w, m, long, short, _) = world();
    w.place(m, short, post_only(Side::Bid, MARK, 10)).unwrap();
    w.trading = Trading::Stopped;

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK, 10)))
        .unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!([base(&w, long, m), base(&w, short, m)], [0, 0]);
}

#[test]
fn while_the_exchange_takes_new_risk_the_same_sale_fills_the_bid_that_grows_its_maker() {
    let (mut w, m, long, _, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    assert_eq!(w.trading, Trading::Open);

    let sold = w
        .place(m, long, reduce_only(ioc(Side::Ask, MARK - 10, 10)))
        .unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (4, 0, 6));
    assert_eq!([base(&w, long, m), base(&w, flat, m)], [6, 4]);
}
