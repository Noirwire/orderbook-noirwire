//! The view's result ring. Every order-key instruction (place, cancel, cancel all,
//! sync, liquidate, transfer) ends in `push_result`, so its counter must never run
//! out: nothing resets it.

use bytemuck::Zeroable;
use noirwire_orderbook::state::{OrderResult, ViewData};
use noirwire_orderbook::view::push_result;

#[test]
fn the_result_counter_keeps_accepting_results_past_u32_max() {
    let mut view = ViewData::zeroed();
    view.results_written = u64::from(u32::MAX);

    let pushed = push_result(&mut view, OrderResult::default());

    assert!(
        pushed.is_ok(),
        "a ring buffer must keep accepting results: after {} order-key instructions the \
         counter overflows and push_result fails ({:?}), so this seat can never again \
         place, cancel, cancel_all or sync; funds locked in its resting orders stay \
         locked and the seat cannot be closed",
        u32::MAX,
        pushed.err(),
    );
}
