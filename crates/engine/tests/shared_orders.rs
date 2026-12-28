//! Shared-budget orders end to end through the matching engine
//! (`docs/next-layout/02-money-margin-and-liquidation.md`, 6): they rest beyond what plain
//! per-order margin allows, never count in the open lots, and every fill leaves the maker
//! at or above initial margin, however the fills arrive.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const BIG: u64 = 1 << 40;
const UNCAPPED: SharedLimits = SharedLimits { show_cap: u64::MAX };

fn place_shared(
    w: &mut World,
    market: usize,
    seat: u32,
    new_order: NewOrder,
    limits: SharedLimits,
) -> EngineResult<PlaceOutcome> {
    let before = w.bytes();
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: w.quote_ok,
        max_steps: w.max_steps,
        markets: &risks,
        hash: sha,
    };
    let key = w.key(seat);
    let state = &mut w.markets[market];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let result = place_shared_order(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader { seat, owner: &key },
        &new_order,
        limits,
        w.minimum,
        w.trading,
        &mut w.fills,
    );
    let refused = match &result {
        Ok(outcome) => outcome.status == PlaceStatus::RefusedPostOnlyWouldMatch,
        Err(_) => true,
    };
    if refused {
        assert!(before == w.bytes(), "a refused shared order changed state");
    }
    w.check_invariants();
    result
}

/// A world of `markets` perp markets with no fees, a house seat holding `budget` and a
/// taker that can take anything.
fn house_world(markets: u8, budget: u64) -> (World, u32, u32) {
    let mut w = World::new(10, 8);
    for id in 0..markets {
        let mut params = perp_params(id);
        params.taker_fee_bps = 0;
        params.funding_cap_bps = 0;
        params.max_open_orders = 8;
        w.add_market(params);
    }
    let house = funded(&mut w, budget);
    let taker = funded(&mut w, BIG);
    (w, house, taker)
}

fn house_meets_initial_margin(w: &World, house: u32) -> bool {
    let (equity, initial, _) = margins(&w.seats[house as usize], &w.risks());
    equity * 10_000 >= initial
}

fn house_open_lots(w: &World, house: u32) -> u64 {
    w.seats[house as usize]
        .perp()
        .iter()
        .map(|slot| slot.open_bid_lots + slot.open_ask_lots)
        .sum()
}

fn house_resting(w: &World, house: u32) -> usize {
    w.markets
        .iter()
        .flat_map(|m| m.live(Side::Bid).iter().chain(m.live(Side::Ask)))
        .filter(|order| order.seat == house)
        .count()
}

#[test]
fn shared_orders_rest_on_many_markets_beyond_what_plain_margin_allows() {
    let (mut w, house, _) = house_world(4, 10_000);
    let plain = w.place(0, house, post_only(Side::Bid, MARK, 101));
    assert_eq!(plain, Err(EngineError::InsufficientMargin));
    for market in 0..4 {
        let outcome = place_shared(
            &mut w,
            market,
            house,
            post_only(Side::Bid, MARK, 101),
            UNCAPPED,
        )
        .unwrap();
        assert_eq!(outcome.rested, 101);
        let resting = w.markets[market].resting(Side::Bid)[0];
        assert!(resting.is_shared());
        assert_eq!(resting.locked, 0);
    }
    assert_eq!(house_open_lots(&w, house), 0);
    assert_eq!(house_resting(&w, house), 4);
    assert_eq!(w.seats[house as usize].open_orders()[0], 1);
}

#[test]
fn a_shared_order_must_be_post_only_and_within_the_largest_notional() {
    let (mut w, house, _) = house_world(1, 10_000);
    let limits = SharedLimits {
        show_cap: 50 * MARK,
    };
    for refused in [
        limit(Side::Bid, MARK, 10),
        ioc(Side::Bid, MARK, 10),
        reduce_only(post_only(Side::Bid, MARK, 10)),
        post_only(Side::Bid, MARK, 51),
    ] {
        assert_eq!(
            place_shared(&mut w, 0, house, refused, limits),
            Err(EngineError::SharedOrderInvalid)
        );
    }
    assert_eq!(
        place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 50), limits)
            .unwrap()
            .rested,
        50
    );
}

#[test]
fn a_shared_order_needs_a_usable_mark_to_rest() {
    let (mut w, house, _) = house_world(1, 10_000);
    w.now += 61;
    assert_eq!(
        place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 10), UNCAPPED),
        Err(EngineError::StalePrice)
    );
}

#[test]
fn a_fill_is_clipped_to_what_the_budget_margins_and_the_rest_is_cancelled() {
    let (mut w, house, taker) = house_world(1, 10_000);
    place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 200), UNCAPPED).unwrap();
    let outcome = w.place(0, taker, ioc(Side::Ask, MARK, 200)).unwrap();
    assert_eq!(outcome.filled, 100);
    let slot = w.seats[house as usize].perp()[0];
    assert_eq!(slot.base, 100);
    assert!(house_meets_initial_margin(&w, house));
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.seats[house as usize].open_orders()[0], 0);
}

#[test]
fn a_shared_order_the_budget_cannot_margin_at_all_is_released_with_no_fill() {
    let (mut w, house, taker) = house_world(2, 10_000);
    place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 100), UNCAPPED).unwrap();
    place_shared(&mut w, 1, house, post_only(Side::Bid, MARK, 100), UNCAPPED).unwrap();
    assert_eq!(
        w.place(0, taker, ioc(Side::Ask, MARK, 100)).unwrap().filled,
        100
    );
    let outcome = w.place(1, taker, ioc(Side::Ask, MARK, 100)).unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.seats[house as usize].perp()[1].base, 0);
    assert!(house_meets_initial_margin(&w, house));
}

#[test]
fn a_cancel_releases_a_shared_order_without_touching_the_open_lots() {
    let (mut w, house, _) = house_world(1, 10_000);
    let placed = place_shared(&mut w, 0, house, post_only(Side::Ask, MARK, 300), UNCAPPED).unwrap();
    let seq = placed.resting_order_seq.unwrap();
    w.cancel_as(0, house, w.key(house), seq).unwrap();
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.seats[house as usize].open_orders()[0], 0);
    assert_eq!(house_open_lots(&w, house), 0);
}

/// `house` buys `lots` on `market` at the mark from a fresh seat.
fn holding(w: &mut World, market: usize, house: u32, lots: u64) {
    let seller = funded(w, BIG);
    buy_from(w, market, house, seller, MARK, lots);
}

#[test]
fn a_shared_fill_takes_nothing_while_another_market_the_maker_holds_is_stale() {
    let (mut w, house, taker) = house_world(2, 10_000);
    holding(&mut w, 1, house, 10);
    place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 50), UNCAPPED).unwrap();
    w.now += 61;
    w.set_price(0, MARK);
    let outcome = w.place(0, taker, ioc(Side::Ask, MARK, 50)).unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.seats[house as usize].open_orders()[0], 0);
}

#[test]
fn a_shared_fill_takes_nothing_at_a_stale_mark_of_its_own_market() {
    let (mut w, house, taker) = house_world(1, 10_000);
    holding(&mut w, 0, taker, 30);
    place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 30), UNCAPPED).unwrap();
    w.now += 61;
    let outcome = w
        .place(0, taker, reduce_only(ioc(Side::Ask, MARK, 30)))
        .unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.slot(taker, 0).base, 30);
}

#[test]
fn a_shared_order_needs_equity_for_a_fill_of_its_market_s_smallest_size() {
    let (mut w, _, _) = house_world(1, 10_000);
    let empty = w.open();
    let short = funded(&mut w, 99);
    for seat in [empty, short] {
        assert_eq!(
            place_shared(&mut w, 0, seat, post_only(Side::Bid, MARK, 10), UNCAPPED),
            Err(EngineError::InsufficientMargin)
        );
    }
    let enough = funded(&mut w, 100);
    let rested = place_shared(&mut w, 0, enough, post_only(Side::Bid, MARK, 10), UNCAPPED);
    assert_eq!(rested.map(|outcome| outcome.rested), Ok(10));
}

#[test]
fn an_expired_shared_order_leaves_the_book_without_touching_the_open_lots() {
    let (mut w, house, taker) = house_world(1, 10_000);
    let order = expiring(post_only(Side::Bid, MARK, 20), w.now + 5);
    place_shared(&mut w, 0, house, order, UNCAPPED).unwrap();
    w.now += 6;
    w.set_price(0, MARK);
    let outcome = w.place(0, taker, ioc(Side::Ask, MARK, 20)).unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(house_resting(&w, house), 0);
    assert_eq!(w.seats[house as usize].open_orders()[0], 0);
    assert_eq!(house_open_lots(&w, house), 0);
}

#[test]
fn a_seat_that_withdraws_behind_its_shared_orders_has_them_clipped_to_nothing() {
    let (mut w, house, taker) = house_world(1, 10_000);
    place_shared(&mut w, 0, house, post_only(Side::Bid, MARK, 50), UNCAPPED).unwrap();
    w.withdraw(house, Asset::Collateral, 10_000).unwrap();
    let outcome = w.place(0, taker, ioc(Side::Ask, MARK, 50)).unwrap();
    assert_eq!(outcome.filled, 0);
    assert_eq!(house_resting(&w, house), 0);
}

#[derive(Clone, Debug)]
enum Event {
    Quote {
        market: usize,
        side: bool,
        offset: u64,
        size: u64,
    },
    Take {
        market: usize,
        side: bool,
        size: u64,
    },
    Move {
        market: usize,
        up: bool,
        ticks: u64,
    },
}

const MARKETS_USED: u8 = 4;
/// The lowest mark a move takes a market to: half the starting mark, so every order an
/// event prices off the mark stays well above zero.
const LOWEST_MOVED_MARK: u64 = MARK / 2;

fn event() -> impl Strategy<Value = Event> {
    let market = 0..usize::from(MARKETS_USED);
    prop_oneof![
        3 => (market.clone(), any::<bool>(), 0u64..3, 1u64..400)
            .prop_map(|(market, side, offset, size)| Event::Quote { market, side, offset, size }),
        4 => (market.clone(), any::<bool>(), 1u64..600)
            .prop_map(|(market, side, size)| Event::Take { market, side, size }),
        1 => (market, any::<bool>(), 1u64..3)
            .prop_map(|(market, up, ticks)| Event::Move { market, up, ticks }),
    ]
}

fn side_of(bid: bool) -> Side {
    if bid {
        Side::Bid
    } else {
        Side::Ask
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// However the fills arrive, in any order and on any markets, every fill of a shared
    /// order leaves the house at or above initial margin, the house's open lots never count
    /// a shared order, and a shared order that would breach its budget is shrunk or
    /// released at its fill.
    #[test]
    fn every_shared_fill_leaves_the_house_fully_margined(
        budget in 2_000u64..40_000,
        events in prop::collection::vec(event(), 1..40),
    ) {
        let (mut w, house, taker) = house_world(MARKETS_USED, budget);
        for step in events {
            match step {
                Event::Quote { market, side, offset, size } => {
                    let side = side_of(side);
                    let mark = w.markets[market].price.price;
                    let price = match side {
                        Side::Bid => mark - 10 * offset,
                        Side::Ask => mark + 10 * offset,
                    };
                    let _ = place_shared(&mut w, market, house, post_only(side, price, size), UNCAPPED);
                }
                Event::Take { market, side, size } => {
                    let side = side_of(side);
                    let mark = w.markets[market].price.price;
                    let worst = match side {
                        Side::Bid => mark + 40,
                        Side::Ask => mark - 40,
                    };
                    let before = w.seats[house as usize];
                    let outcome = w.place(market, taker, ioc(side, worst, size));
                    let house_filled = w.seats[house as usize].perp() != before.perp();
                    if outcome.is_ok() && house_filled {
                        prop_assert!(house_meets_initial_margin(&w, house));
                    }
                }
                Event::Move { market, up, ticks } => {
                    let price = &mut w.markets[market].price;
                    price.price = if up {
                        price.price + 10 * ticks
                    } else {
                        price.price.saturating_sub(10 * ticks).max(LOWEST_MOVED_MARK)
                    };
                }
            }
            prop_assert_eq!(house_open_lots(&w, house), 0);
            let counted: usize = w.seats[house as usize]
                .open_orders()
                .iter()
                .map(|count| usize::from(*count))
                .sum();
            prop_assert_eq!(counted, house_resting(&w, house));
        }
    }
}

#[derive(Clone, Debug)]
enum HouseEvent {
    SharedQuote {
        market: usize,
        bid: bool,
        size: u64,
    },
    HouseOrder {
        market: usize,
        bid: bool,
        take: bool,
        size: u64,
    },
    UserOrder {
        market: usize,
        bid: bool,
        take: bool,
        size: u64,
    },
    Liquidate {
        market: usize,
        size: u64,
    },
    Move {
        market: usize,
        up: bool,
        ticks: u64,
    },
}

fn house_event() -> impl Strategy<Value = HouseEvent> {
    let market = 0..usize::from(MARKETS_USED);
    prop_oneof![
        2 => (market.clone(), any::<bool>(), 1u64..200)
            .prop_map(|(market, bid, size)| HouseEvent::SharedQuote { market, bid, size }),
        2 => (market.clone(), any::<bool>(), any::<bool>(), 1u64..200)
            .prop_map(|(market, bid, take, size)| HouseEvent::HouseOrder { market, bid, take, size }),
        3 => (market.clone(), any::<bool>(), any::<bool>(), 1u64..300)
            .prop_map(|(market, bid, take, size)| HouseEvent::UserOrder { market, bid, take, size }),
        1 => (market.clone(), 1u64..200)
            .prop_map(|(market, size)| HouseEvent::Liquidate { market, size }),
        1 => (market, any::<bool>(), 1u64..40)
            .prop_map(|(market, up, ticks)| HouseEvent::Move { market, up, ticks }),
    ]
}

/// The house seat's base on `market` read straight from its slots.
fn house_base(w: &World, house: u32, market: usize) -> i64 {
    w.seats[house as usize].perp()[market].base
}

/// Readies one way for the house's shared quote to end without resting and returns the quote.
type EarlyEnd = fn(&mut World, u32, u32) -> NewOrder;

/// Every way a shared quote of a house holding 5 lots ends without resting: a full side, a
/// quote that would match a user or the house's own order, a price outside the band, a
/// fill the house cannot margin and a step limit above the largest. The house count stays
/// the seat's position, and nothing changes but, on the full side, the one order sequence
/// a call that reaches matching takes
/// (`docs/next-layout/07-orders-seats-and-trader-calls.md`, O17).
#[test]
fn a_shared_quote_that_does_not_rest_moves_no_position_and_takes_a_sequence_only_on_a_full_side() {
    let cases: [(EarlyEnd, Result<PlaceStatus, EngineError>, u64); 6] = [
        (
            |w, _, taker| {
                for _ in 0..w.book_capacity {
                    w.place(0, taker, limit(Side::Bid, MARK - 10, 1)).unwrap();
                }
                post_only(Side::Bid, MARK - 10, 1)
            },
            Ok(PlaceStatus::RemainderCancelledBookFull),
            1,
        ),
        (
            |w, _, taker| {
                w.place(0, taker, limit(Side::Ask, MARK, 1)).unwrap();
                post_only(Side::Bid, MARK, 1)
            },
            Ok(PlaceStatus::RefusedPostOnlyWouldMatch),
            0,
        ),
        (
            |w, house, _| {
                w.place(0, house, limit(Side::Ask, MARK + 10, 1)).unwrap();
                post_only(Side::Bid, MARK + 10, 1)
            },
            Ok(PlaceStatus::RefusedPostOnlyWouldMatch),
            0,
        ),
        (
            |_, _, _| post_only(Side::Bid, MARK + 100, 1),
            Err(EngineError::PriceOutsideBand),
            0,
        ),
        (
            |w, house, _| {
                w.withdraw(house, Asset::Collateral, 9_500).unwrap();
                post_only(Side::Bid, MARK, 1)
            },
            Err(EngineError::InsufficientMargin),
            0,
        ),
        (
            |w, _, _| {
                w.max_steps = MAX_FILLS as u32 + 1;
                post_only(Side::Bid, MARK - 10, 1)
            },
            Err(EngineError::StepLimitTooLarge),
            0,
        ),
    ];
    for (early_end, expected, sequences_taken) in cases {
        let (mut w, house, taker) = house_world(1, 10_000);
        holding(&mut w, 0, house, 5);
        let quote = early_end(&mut w, house, taker);
        let record = HouseSeat::of(house, &w.key(house)).unwrap();
        let lots_before = house_lots(&w.seats, None, record, 0).unwrap();
        let before = w.bytes();
        let sequence = w.markets[0].book.next_order_seq;
        let result = place_shared(&mut w, 0, house, quote, UNCAPPED);
        assert_eq!(
            result.map(|outcome| (outcome.status, outcome.rested)),
            expected.map(|status| (status, 0))
        );
        let house_net_lots = 5 + house_lots(&w.seats, None, record, 0).unwrap() - lots_before;
        assert_eq!(house_net_lots, house_base(&w, house, 0));
        assert_eq!(house_net_lots, 5);
        assert_eq!(w.markets[0].book.next_order_seq, sequence + sequences_taken);
        w.markets[0].book.next_order_seq = sequence;
        assert!(
            before == w.bytes(),
            "a shared quote that did not rest changed more than its sequence: {expected:?}"
        );
    }
}

#[test]
fn the_house_record_counts_its_seat_only_while_the_owner_it_was_given_to_holds_it() {
    let (mut w, house, taker) = house_world(1, 1_000_000);
    let record = HouseSeat::of(house, &w.key(house)).unwrap();
    w.place(0, taker, limit(Side::Ask, MARK, 30)).unwrap();
    w.place(0, house, ioc(Side::Bid, MARK, 30)).unwrap();
    assert_eq!(house_lots(&w.seats, None, record, 0), Ok(30));
    assert_eq!(house_lots(&w.seats, None, HouseSeat::default(), 0), Ok(0));
    w.seats[house as usize].owner = [0x55; 32];
    assert_eq!(
        house_lots(&w.seats, None, record, 0),
        Ok(0),
        "a seat held by another owner is not the house's"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Every fill path moves `house_net_lots` by the house seat's base after the call less
    /// its base before (`house_lots`), so whatever moves the house seat's position, its
    /// shared quotes filled, its own orders taking or resting and filled, a user's order
    /// against it or its liquidation, the clock's figure stays the sum of the positions of
    /// the seat holding the shared budget, on every market, after every call.
    #[test]
    fn house_net_lots_equals_the_house_seat_position_after_every_call(
        budget in 2_000u64..200_000,
        events in prop::collection::vec(house_event(), 1..48),
    ) {
        let (mut w, house, taker) = house_world(MARKETS_USED, budget);
        let liquidator = funded(&mut w, BIG);
        let record = HouseSeat::of(house, &w.key(house)).unwrap();
        let mut house_net_lots = [0i64; MARKETS_USED as usize];
        for step in events {
            let touched = match &step {
                HouseEvent::SharedQuote { market, .. }
                | HouseEvent::HouseOrder { market, .. }
                | HouseEvent::UserOrder { market, .. }
                | HouseEvent::Liquidate { market, .. }
                | HouseEvent::Move { market, .. } => *market,
            };
            let before = house_lots(&w.seats, None, record, touched as u8).unwrap();
            let mark = w.markets[touched].price.price;
            match step {
                HouseEvent::SharedQuote { market, bid, size } => {
                    let price = if bid { mark - 10 } else { mark + 10 };
                    let _ = place_shared(&mut w, market, house, post_only(side_of(bid), price, size), UNCAPPED);
                }
                HouseEvent::HouseOrder { market, bid, take, size } => {
                    let order = match (take, bid) {
                        (true, true) => ioc(Side::Bid, mark + 40, size),
                        (true, false) => ioc(Side::Ask, mark - 40, size),
                        (false, true) => limit(Side::Bid, mark - 20, size),
                        (false, false) => limit(Side::Ask, mark + 20, size),
                    };
                    let _ = w.place(market, house, order);
                }
                HouseEvent::UserOrder { market, bid, take, size } => {
                    let order = match (take, bid) {
                        (true, true) => ioc(Side::Bid, mark + 40, size),
                        (true, false) => ioc(Side::Ask, mark - 40, size),
                        (false, true) => limit(Side::Bid, mark - 20, size),
                        (false, false) => limit(Side::Ask, mark + 20, size),
                    };
                    let _ = w.place(market, taker, order);
                }
                HouseEvent::Liquidate { market, size } => {
                    let _ = w.liquidate(market, liquidator, house, size);
                }
                HouseEvent::Move { market, up, ticks } => {
                    let price = &mut w.markets[market].price;
                    price.price = if up {
                        price.price + 10 * ticks
                    } else {
                        price.price.saturating_sub(10 * ticks).max(LOWEST_MOVED_MARK)
                    };
                }
            }
            let after = house_lots(&w.seats, None, record, touched as u8).unwrap();
            house_net_lots[touched] += after - before;
            for (market, counted) in house_net_lots
                .iter()
                .enumerate()
                .take(usize::from(MARKETS_USED))
            {
                prop_assert_eq!(*counted, house_base(&w, house, market));
            }
        }
    }
}
