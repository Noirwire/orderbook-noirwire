//! A withdrawal that values positions at frozen marks still holds back the initial margin
//! of orders resting on a market where the seat has no position, at that market's mark.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

fn withdraw_valued(w: &mut World, seat: u32, amount: u64) -> EngineResult<()> {
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.key(seat);
    let groups = [0u8; MARKETS];
    let hold = Hold {
        groups: &groups,
        valuation_marks: true,
        ..Hold::default()
    };
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    withdraw_held(
        &mut ledger,
        None,
        &env,
        Trader { seat, owner: &key },
        Asset::Collateral,
        amount,
        &hold,
    )
}

#[test]
fn a_resting_order_alone_keeps_its_initial_margin_on_the_seat() {
    let (mut w, m) = perp_world(perp_params(0));
    let seat = funded(&mut w, 5_000);
    w.place(m, seat, limit(Side::Bid, MARK, 10)).unwrap();
    w.now += 1_000;
    let before = *w.seat(seat);
    assert_eq!(
        withdraw_valued(&mut w, seat, 4_001),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(*w.seat(seat), before);
    assert_eq!(withdraw_valued(&mut w, seat, 4_000), Ok(()));
    assert_eq!(w.collateral(seat), 1_000);
}

#[test]
fn a_slot_left_empty_by_an_order_that_filled_nothing_holds_nothing_back() {
    let (mut w, m) = perp_world(perp_params(0));
    let seat = funded(&mut w, 5_000);
    let outcome = w.place(m, seat, ioc(Side::Bid, MARK, 10)).unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(withdraw_valued(&mut w, seat, 5_000), Ok(()));
    assert_eq!(w.collateral(seat), 0);
}
