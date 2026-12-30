//! A target's resting order on another market, where it holds no position, adds nothing to
//! the equity its takeover is judged on, and stays on its book.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

#[test]
fn a_takeover_leaves_a_resting_order_on_a_flat_market_where_it_is() {
    let (mut w, a) = perp_world(free_perp());
    let mut other = free_perp();
    other.market_id = 1;
    let b = w.add_market(other);
    let target = funded(&mut w, 6_000);
    let seller = funded(&mut w, 100_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, a, target, seller, MARK, 50);
    w.place(b, target, limit(Side::Bid, MARK, 5)).unwrap();
    w.set_price(a, 890);

    let outcome = w.liquidate(a, keeper, target, u64::MAX).unwrap();

    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(outcome.liquidated > 0);
    assert_eq!(w.markets[b].resting(Side::Bid)[0].remaining, 5);
    assert_eq!(w.slot(target, b).open_bid_lots, 5);
}
