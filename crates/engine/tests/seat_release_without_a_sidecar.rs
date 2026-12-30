//! Before the sidecar exists, a sweep for empty seats gives back the ones that hold
//! nothing and leaves every other seat as it was.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

#[test]
fn a_sweep_without_a_sidecar_gives_back_only_the_empty_seats_it_may() {
    let mut w = World::new(8, 8);
    let funded_seat = funded(&mut w, 1);
    let kept = w.open();
    let empty = w.open();
    let fees_before = *w.seat(FEE_SEAT);
    let funded_before = *w.seat(funded_seat);

    let mut ledger = ledger(&mut w.header, &mut w.seats);
    release_empty_seats_listing(&mut ledger, 0, 8, None, |seat, _| seat == kept).unwrap();

    assert!(!w.seat(empty).is_open());
    assert!(w.seat(kept).is_open());
    assert_eq!(*w.seat(funded_seat), funded_before);
    assert_eq!(*w.seat(FEE_SEAT), fees_before);
    w.check_invariants();
    w.check_free_list();
}
