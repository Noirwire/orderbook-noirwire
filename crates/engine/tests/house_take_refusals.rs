//! The house takes nothing of a bankrupt position when it cannot: its seat is not open, it
//! is already under maintenance, or no positive price closes the target's deficit.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

fn liquidate_offering(
    w: &mut World,
    m: usize,
    keeper: u32,
    target: u32,
    house: u32,
) -> (LiquidationOutcome, LossTally) {
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.key(keeper);
    let long = w.seat(target).perp[m].base > 0;
    let request = LiquidationRequest {
        target,
        size: u64::MAX,
        worst_price: if long { u64::MAX } else { 0 },
    };
    let rules = LossRules {
        insurance_room: None,
        house: Some(house),
        settling: false,
        paused: 0,
        debt_marks: None,
    };
    let state = &mut w.markets[m];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    liquidate_with(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: keeper,
            owner: &key,
        },
        &request,
        &rules,
    )
    .unwrap()
}

fn bankrupt_long() -> (World, usize, u32, u32) {
    let (mut w, m) = perp_world(free_perp());
    let long = funded(&mut w, 6_000);
    let short = funded(&mut w, 6_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, m, long, short, MARK, 50);
    w.set_price(m, 850);
    (w, m, long, keeper)
}

#[test]
fn a_house_seat_that_is_not_open_leaves_the_position_to_the_keeper() {
    let (mut w, m, long, keeper) = bankrupt_long();
    let never_taken = 9;
    let (outcome, tally) = liquidate_offering(&mut w, m, keeper, long, never_taken);
    assert_eq!((tally.house_lots, outcome.liquidated), (0, 50));
    w.check_invariants();
}

#[test]
fn a_house_already_under_maintenance_takes_nothing() {
    let (mut w, a) = perp_world(free_perp());
    let mut other = free_perp();
    other.market_id = 1;
    let b = w.add_market(other);
    let long = funded(&mut w, 6_000);
    let house = funded(&mut w, 20_000);
    let seller = funded(&mut w, 50_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, a, long, house, MARK, 50);
    buy_from(&mut w, b, house, seller, MARK, 100);
    w.set_price(b, 500);
    w.set_price(a, 850);
    let house_before = *w.seat(house);
    let (outcome, tally) = liquidate_offering(&mut w, a, keeper, long, house);
    assert_eq!((tally.house_lots, outcome.liquidated), (0, 50));
    assert_eq!(*w.seat(house), house_before);
}

#[test]
fn a_short_no_positive_price_closes_is_not_offset_against_the_house() {
    let (mut w, m) = perp_world(free_perp());
    let short = funded(&mut w, 6_000);
    let house = funded(&mut w, 50_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, m, house, short, MARK, 50);
    w.seats[short as usize].collateral = -60_000;
    let house_before = *w.seat(house);
    let (_, tally) = liquidate_offering(&mut w, m, keeper, short, house);
    assert_eq!(tally.house_lots, 0);
    assert_eq!(*w.seat(house), house_before);
}
