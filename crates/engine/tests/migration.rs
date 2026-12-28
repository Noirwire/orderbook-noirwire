//! The move from the current layout to the next
//! (docs/next-layout/06-cutover-gates-and-instruction-index.md, 9.6): the census over any
//! split of the seat table finds exactly what custody holds for the seats, whatever was
//! traded, funded, deposited and withdrawn before the freeze, with the open interest of
//! every book; a seat the next layout reads differently, a trigger left set or lots off by
//! one stop it; and the switch is refused with one account missing, a heap short, a sum
//! off by one atom or the exchange not paused.

mod common;
mod trigger_rig;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use trigger_rig::*;

const NO_FUNDING: FundingIndices = [None; MARKETS];

/// Every market of `w`, a bit per market id, as the root record step lists them.
fn markets_of(w: &World) -> u8 {
    w.markets
        .iter()
        .fold(0, |markets, state| markets | 1 << state.params.market_id)
}

fn funding_of(w: &World) -> FundingIndices {
    let mut funding = NO_FUNDING;
    for state in &w.markets {
        if state.params.kind == KIND_PERP {
            funding[usize::from(state.params.market_id)] = Some(state.book.funding_index);
        }
    }
    funding
}

fn open_interest_of(w: &World) -> OpenInterest {
    let mut held = [None; MARKETS];
    for state in &w.markets {
        if state.params.kind == KIND_PERP {
            held[usize::from(state.params.market_id)] = Some(state.book.open_interest);
        }
    }
    held
}

/// The census of every seat of `seats`, read in calls of the sizes `calls` gives in turn.
fn census_in_calls(
    seats: &[Seat],
    markets: u8,
    funding: &FundingIndices,
    calls: &[usize],
) -> Census {
    let mut census = Census::new(u32::try_from(seats.len()).unwrap());
    let mut sizes = calls.iter().copied().filter(|size| *size > 0).cycle();
    let mut at = 0;
    while at < seats.len() {
        let size = sizes.next().unwrap_or(seats.len());
        for seat in seats.iter().skip(at).take(size) {
            census.read(seat, markets, funding, 0).unwrap();
        }
        at += size;
    }
    census
}

fn census_of(seats: &[Seat], markets: u8, funding: &FundingIndices) -> Census {
    census_in_calls(seats, markets, funding, &[seats.len()])
}

fn trader(collateral: i64) -> Seat {
    Seat {
        owner: [7; 32],
        status: SEAT_OPEN,
        collateral,
        ..Seat::zeroed()
    }
}

fn holding(mut seat: Seat, slot: usize, market: u8, position: PerpSlot, orders: u8) -> Seat {
    seat.slot_markets[slot] = market + 1;
    seat.perp[slot] = position;
    seat.slot_orders[slot] = orders;
    seat
}

fn position(base: i64, quote: i64, funding_checkpoint: i64) -> PerpSlot {
    PerpSlot {
        base,
        quote,
        funding_checkpoint,
        ..PerpSlot::default()
    }
}

/// A small exchange as the live one stands: the fee and insurance seats, a long and a
/// short on the SOL market with funding owed both ways, a trader with a spot balance and
/// two resting orders and no position, and free seats.
fn small_exchange() -> Vec<Seat> {
    let mut seats = vec![Seat::zeroed(); 8];
    seats[FEE_SEAT as usize] = trader(1_234);
    seats[INSURANCE_SEAT as usize] = trader(50_000_000);
    seats[2] = holding(trader(10_000_000), 0, 0, position(5, -750_000, 100), 0);
    seats[3] = holding(trader(20_000_000), 0, 0, position(-5, 752_500, 90), 1);
    let mut spot = holding(trader(3_000_000), 0, 0, position(0, 0, 0), 2);
    spot.spot[0] = TokenBalance {
        available: 500,
        locked: 250,
    };
    seats[4] = spot;
    seats
}

/// The small exchange's one market, SOL at id 0.
const SOL: u8 = 0b1;

const SOL_FUNDING: FundingIndices = {
    let mut funding = NO_FUNDING;
    funding[0] = Some(130);
    funding
};

#[test]
fn the_small_exchange_owes_its_seats_what_each_balance_and_position_adds_up_to() {
    let seats = small_exchange();
    let mut census = census_of(&seats, SOL, &SOL_FUNDING);
    // 1,234 + 50,000,000 + 10,000,000 + (-750,000 - 5 * 30) + 20,000,000
    // + (752,500 + 5 * 40) + 3,000,000 + 500 + 250
    assert_eq!(census.owed(), 83_004_534);
    assert_eq!(census.collateral(), 83_001_234);
    assert_eq!((census.fees, census.insurance), (1_234, 50_000_000));
    assert_eq!((census.long[0], census.short[0]), (5, 5));
    assert_eq!(
        (census.open_seats, census.positions, census.orders),
        (5, 2, 3)
    );
    let mut held = [None; MARKETS];
    held[0] = Some(5);
    assert_eq!(census.finish(&held), Ok(83_004_534));
    assert!(census.is_finished());
}

/// A balance of a token other than the collateral is no money the meter books: the census
/// reads past it, refusing nothing and adding nothing, and leaves it on the seat, which
/// the next layout reads in place and `withdraw_v4` pays out from.
#[test]
fn a_balance_of_another_token_is_read_past_and_left_out_of_the_booked_sum() {
    let seats = small_exchange();
    let mut other = seats.clone();
    other[4].spot[1] = TokenBalance {
        available: 7_000,
        locked: 3_000,
    };
    let kept = other[4];
    let mut census = census_of(&other, SOL, &SOL_FUNDING);
    assert_eq!(census, census_of(&seats, SOL, &SOL_FUNDING));
    let mut held = [None; MARKETS];
    held[0] = Some(5);
    assert_eq!(census.finish(&held), Ok(83_004_534));
    assert_eq!(other[4], kept);
}

/// The booked sum of docs/next-layout/06-cutover-gates-and-instruction-index.md, 16, V2.
#[test]
fn the_contract_vector_books_one_million_seven_hundred_fifty_thousand() {
    let mut a = holding(trader(1_000_000), 0, 0, position(3, -3_000_000, 100), 0);
    a.spot[0] = TokenBalance {
        available: 200_000,
        locked: 50_000,
    };
    let b = holding(trader(500_000), 0, 0, position(-3, 3_000_000, 100), 0);
    let mut funding = NO_FUNDING;
    funding[0] = Some(110);
    let mut census = census_of(&[Seat::zeroed(), Seat::zeroed(), a, b], SOL, &funding);
    let mut held = [None; MARKETS];
    held[0] = Some(3);
    assert_eq!(census.finish(&held), Ok(1_750_000));
    let mut stale = NO_FUNDING;
    stale[0] = Some(100);
    let census = census_of(&[Seat::zeroed(), Seat::zeroed(), a, b], SOL, &stale);
    assert_eq!(census.owed(), 1_750_000, "the total hides a stale index");
}

#[test]
fn a_seat_with_every_slot_held_and_every_order_resting_is_read_whole() {
    let mut seat = trader(1_000_000);
    for slot in 0..SEAT_SLOTS {
        let market = u8::try_from(slot).unwrap();
        let base = if slot % 2 == 0 { 7 } else { -7 };
        seat = holding(
            seat,
            slot,
            market,
            position(base, -base * 1_000, 3),
            u8::try_from(MAX_OPEN_ORDERS).unwrap(),
        );
    }
    let mut funding = NO_FUNDING;
    for owed in funding.iter_mut().take(SEAT_SLOTS) {
        *owed = Some(10);
    }
    let census = census_of(&[seat], 0b1111, &funding);
    // Each slot owes `-base * 1,000 - base * 7`, and the bases cancel two by two.
    assert_eq!(census.owed(), 1_000_000);
    assert_eq!(census.positions, 4);
    assert_eq!(census.orders, 4 * u32::try_from(MAX_OPEN_ORDERS).unwrap());
    assert_eq!(census.long[..4], [7, 0, 7, 0]);
    assert_eq!(census.short[..4], [0, 7, 0, 7]);
}

#[test]
fn a_seat_the_next_layout_reads_differently_is_refused_and_the_census_does_not_move() {
    let seats = small_exchange();
    for poke in [
        |seat: &mut Seat| seat.overflow_count = 1,
        |seat: &mut Seat| seat.isolated = 1,
        |seat: &mut Seat| {
            seat.slot_markets[1] = 2;
            seat.perp[1].base = 1;
        },
        |seat: &mut Seat| {
            seat.slot_markets[1] = 2;
            seat.perp[1].quote = -1;
        },
        |seat: &mut Seat| seat.slot_markets[1] = u8::try_from(MARKETS).unwrap() + 1,
    ] {
        let mut census = Census::new(8);
        census.read(&seats[0], SOL, &SOL_FUNDING, 0).unwrap();
        let mut bad = seats[2];
        poke(&mut bad);
        let before = census;
        assert_eq!(
            census.read(&bad, SOL, &SOL_FUNDING, 0),
            Err(E::MigrationSeatUnconvertible)
        );
        assert_eq!(census, before);
        assert_eq!(
            require_convertible(&bad).is_ok(),
            bad.overflow_count == 0 && bad.isolated == 0
        );
    }
}

/// A slot tagged with a market id at which no market exists is refused though it holds
/// nothing, at every id below `MARKETS`; once the id names a market that is not a perp,
/// the same slot is a spot order's tag and only its orders are counted.
#[test]
fn a_tag_naming_no_market_is_refused_though_its_slot_holds_nothing() {
    let seats = small_exchange();
    for id in 1..u8::try_from(MARKETS).unwrap() {
        let mut tagged = seats[2];
        tagged.slot_markets[1] = id + 1;
        tagged.slot_orders[1] = 1;
        let mut census = Census::new(8);
        census.read(&seats[0], SOL, &SOL_FUNDING, 0).unwrap();
        let before = census;
        assert_eq!(
            census.read(&tagged, SOL, &SOL_FUNDING, 0),
            Err(E::MigrationSeatUnconvertible),
            "id {id}"
        );
        assert_eq!(census, before);
        census
            .read(&tagged, SOL | 1 << id, &SOL_FUNDING, 0)
            .unwrap();
        assert_eq!((census.orders, census.positions), (1, 1), "id {id}");
    }
}

#[test]
fn the_census_ends_once_after_its_last_seat_and_reads_nothing_after() {
    let seats = small_exchange();
    let mut census = Census::new(8);
    for seat in &seats[..7] {
        census.read(seat, SOL, &SOL_FUNDING, 0).unwrap();
    }
    let mut held = [None; MARKETS];
    held[0] = Some(5);
    assert_eq!(census.finish(&held), Err(E::MigrationStepOrder));
    census.read(&seats[7], SOL, &SOL_FUNDING, 0).unwrap();
    assert_eq!(
        census.read(&seats[7], SOL, &SOL_FUNDING, 0),
        Err(E::MigrationStepOrder),
        "a ninth seat of eight"
    );
    assert!(census.finish(&held).is_ok());
    assert_eq!(census.finish(&held), Err(E::MigrationStepOrder));
    assert_eq!(
        census.read(&seats[0], SOL, &SOL_FUNDING, 0),
        Err(E::MigrationStepOrder)
    );
}

#[test]
fn lots_one_off_a_book_or_a_side_and_a_negative_total_are_refused() {
    let seats = small_exchange();
    for (held, why) in [(4, "below the book"), (6, "above the book")] {
        let mut census = census_of(&seats, SOL, &SOL_FUNDING);
        let mut open_interest = [None; MARKETS];
        open_interest[0] = Some(held);
        assert_eq!(
            census.finish(&open_interest),
            Err(E::MigrationSumMismatch),
            "{why}"
        );
        assert!(!census.is_finished());
    }
    let mut lopsided = seats.clone();
    lopsided[3].perp[0].base = -4;
    let mut census = census_of(&lopsided, SOL, &SOL_FUNDING);
    let mut open_interest = [None; MARKETS];
    open_interest[0] = Some(5);
    assert_eq!(census.finish(&open_interest), Err(E::MigrationSumMismatch));

    let mut lots_on_a_spot_id = census_of(&seats, SOL, &SOL_FUNDING);
    assert_eq!(
        lots_on_a_spot_id.finish(&[None; MARKETS]),
        Err(E::MigrationSumMismatch)
    );

    let mut indebted = vec![trader(-10)];
    indebted.push(trader(3));
    let mut census = census_of(&indebted, 0, &NO_FUNDING);
    assert_eq!(
        census.finish(&[None; MARKETS]),
        Err(E::MigrationSumMismatch)
    );
}

#[derive(Clone, Debug)]
enum Op {
    Deposit(usize, u64),
    Trade {
        market: usize,
        buyer: usize,
        seller: usize,
        ticks: i64,
        size: u64,
    },
    Rest {
        market: usize,
        seat: usize,
        bid: bool,
        ticks: i64,
        size: u64,
    },
    Fund {
        market: usize,
        mark_ticks: i64,
    },
    Withdraw(usize, u64),
    SpotAsk {
        seat: usize,
        ticks: i64,
        size: u64,
    },
    CancelAll {
        market: usize,
        seat: usize,
    },
    Pause(bool),
}

const TRADERS: usize = 6;
const PERPS: usize = 2;
/// The spot market, after the perp markets: its resting asks and the slots they leave
/// tagged once cancelled are part of every traded exchange.
const SPOT: usize = PERPS;

fn op() -> impl Strategy<Value = Op> {
    let seat = 0..TRADERS;
    let market = 0..PERPS;
    prop_oneof![
        (seat.clone(), 1u64..5_000_000).prop_map(|(seat, amount)| Op::Deposit(seat, amount)),
        (
            market.clone(),
            seat.clone(),
            seat.clone(),
            -4i64..=4,
            1u64..40
        )
            .prop_map(|(market, buyer, seller, ticks, size)| Op::Trade {
                market,
                buyer,
                seller,
                ticks,
                size
            }),
        (
            market.clone(),
            seat.clone(),
            any::<bool>(),
            -4i64..=4,
            1u64..40
        )
            .prop_map(|(market, seat, bid, ticks, size)| Op::Rest {
                market,
                seat,
                bid,
                ticks,
                size
            }),
        (market.clone(), -3i64..=3)
            .prop_map(|(market, mark_ticks)| Op::Fund { market, mark_ticks }),
        (seat.clone(), 1u64..2_000_000).prop_map(|(seat, amount)| Op::Withdraw(seat, amount)),
        (seat.clone(), -4i64..=4, 1u64..40).prop_map(|(seat, ticks, size)| Op::SpotAsk {
            seat,
            ticks,
            size
        }),
        (0..=SPOT, seat).prop_map(|(market, seat)| Op::CancelAll { market, seat }),
        any::<bool>().prop_map(Op::Pause),
    ]
}

/// A mark high enough that one interval's funding moves the index by whole atoms.
const TRADED_MARK: i64 = 1_000_000;

fn price(ticks: i64) -> u64 {
    u64::try_from(TRADED_MARK + ticks * 1_000).unwrap()
}

/// An exchange that ran `ops` from fresh seats on two perp markets, every refusal ignored:
/// the world checks after each call that a refused call changed nothing.
fn traded(ops: &[Op]) -> (World, Vec<u32>) {
    let mut w = World::new(12, 8);
    for id in 0..PERPS {
        let market = w.add_market(perp_params(u8::try_from(id).unwrap()));
        w.set_price(market, price(0));
    }
    let spot = w.add_market(spot_params(u8::try_from(SPOT).unwrap()));
    w.set_price(spot, price(0));
    let traders: Vec<u32> = (0..TRADERS)
        .map(|_| funded(&mut w, 1_000_000_000))
        .collect();
    for seat in &traders {
        w.deposit(*seat, Asset::Spot(BASE), 1_000_000).unwrap();
    }
    for op in ops {
        match *op {
            Op::Deposit(seat, amount) => {
                let _ = w.deposit(traders[seat], Asset::Collateral, amount);
            }
            Op::Trade {
                market,
                buyer,
                seller,
                ticks,
                size,
            } => {
                if buyer != seller {
                    let at = price(ticks);
                    let _ = w.place(market, traders[seller], limit(Side::Ask, at, size));
                    let _ = w.place(market, traders[buyer], ioc(Side::Bid, at, size));
                }
            }
            Op::Rest {
                market,
                seat,
                bid,
                ticks,
                size,
            } => {
                let side = if bid { Side::Bid } else { Side::Ask };
                let _ = w.place(market, traders[seat], post_only(side, price(ticks), size));
            }
            Op::Fund { market, mark_ticks } => {
                w.now += 3_600;
                let mark = price(mark_ticks);
                for state in &mut w.markets {
                    state.price.publish_time = w.now;
                    state.price.accepted_at = w.now;
                }
                w.markets[market].price.price = mark;
                let _ = w.fund(market);
            }
            Op::Withdraw(seat, amount) => {
                let _ = w.withdraw(traders[seat], Asset::Collateral, amount);
            }
            Op::SpotAsk { seat, ticks, size } => {
                let _ = w.place(
                    spot,
                    traders[seat],
                    post_only(Side::Ask, price(ticks), size),
                );
            }
            Op::CancelAll { market, seat } => {
                let _ = w.cancel_all(market, traders[seat], 32);
            }
            Op::Pause(paused) => w.paused = paused,
        }
    }
    w.check_invariants();
    (w, traders)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// Conservation, the core of the move: whatever ran before the freeze, the census
    /// finds exactly what custody holds for the seats, to the atom; that is what the
    /// meter's baseline becomes. Every split of the census gives the same sums, the lots
    /// agree with every book, and the next layout's reader sees each seat's positions as
    /// the current layout keeps them.
    #[test]
    fn the_census_over_any_split_finds_what_custody_holds_for_the_seats(
        ops in prop::collection::vec(op(), 0..60),
        calls in prop::collection::vec(1usize..7, 1..5),
    ) {
        let (w, _) = traded(&ops);
        let (markets, funding) = (markets_of(&w), funding_of(&w));
        let whole = census_of(&w.seats, markets, &funding);
        let split = census_in_calls(&w.seats, markets, &funding, &calls);
        prop_assert_eq!(split, whole);

        let mut census = whole;
        let booked = census.finish(&open_interest_of(&w));
        prop_assert_eq!(booked.map(i128::from), Ok(w.custody_collateral));
        prop_assert_eq!(
            census.collateral(),
            w.seats.iter().map(|seat| i128::from(seat.collateral)).sum::<i128>()
        );
        prop_assert_eq!(census.fees, w.seats[FEE_SEAT as usize].collateral);
        prop_assert_eq!(census.insurance, w.seats[INSURANCE_SEAT as usize].collateral);
        for state in &w.markets {
            let id = usize::from(state.params.market_id);
            prop_assert_eq!(census.long[id], state.book.open_interest);
        }
        for seat in &w.seats {
            prop_assert_eq!(require_convertible(seat), Ok(()));
            let wide = Wide::inline(*seat);
            let next: Vec<(usize, PerpSlot)> =
                wide.positions().map(|(market, slot)| (market, *slot)).collect();
            let current: Vec<(usize, PerpSlot)> = seat
                .slot_markets
                .iter()
                .zip(seat.perp.iter())
                .filter(|(tag, _)| **tag != 0)
                .map(|(tag, slot)| (usize::from(*tag - 1), *slot))
                .collect();
            prop_assert_eq!(next, current);
        }
    }
}

#[test]
fn the_traded_exchanges_hold_positions_resting_orders_and_funding_owed() {
    let ops = [
        Op::Trade {
            market: 0,
            buyer: 0,
            seller: 1,
            ticks: 0,
            size: 30,
        },
        Op::Trade {
            market: 1,
            buyer: 2,
            seller: 0,
            ticks: 2,
            size: 12,
        },
        Op::Rest {
            market: 0,
            seat: 3,
            bid: true,
            ticks: -3,
            size: 5,
        },
        Op::Fund {
            market: 0,
            mark_ticks: 3,
        },
        Op::Trade {
            market: 0,
            buyer: 4,
            seller: 0,
            ticks: 1,
            size: 10,
        },
        Op::Fund {
            market: 0,
            mark_ticks: -2,
        },
        Op::SpotAsk {
            seat: 5,
            ticks: 1,
            size: 3,
        },
        Op::SpotAsk {
            seat: 1,
            ticks: 2,
            size: 2,
        },
        Op::CancelAll {
            market: SPOT,
            seat: 1,
        },
    ];
    let (w, traders) = traded(&ops);
    assert_ne!(w.markets[0].book.funding_index, 0);
    assert_eq!(w.markets[0].book.open_interest, 30);
    let spot_tag = u8::try_from(SPOT + 1).unwrap();
    for trader in [traders[5], traders[1]] {
        assert!(
            w.seats[trader as usize].slot_markets.contains(&spot_tag),
            "a spot ask tags a slot, and the tag stays after its cancel"
        );
    }
    let census = census_of(&w.seats, markets_of(&w), &funding_of(&w));
    assert!(census.positions >= 4);
    assert_eq!(
        census.orders, 2,
        "the perp bid and the spot ask still resting"
    );
    let mut finished = census;
    assert_eq!(
        finished.finish(&open_interest_of(&w)).map(i128::from),
        Ok(w.custody_collateral)
    );
    let unsettled = w.seats.iter().any(|seat| {
        seat.perp.iter().any(|slot| {
            slot.base != 0 && slot.funding_checkpoint != w.markets[0].book.funding_index
        })
    });
    assert!(unsettled, "some position still owes or is owed funding");
}

#[test]
fn a_take_profit_or_stop_loss_left_set_stops_the_count_on_its_seat_only() {
    let mut r = Rig::new();
    r.open_long(100);
    r.set(stop(950, 900)).unwrap();
    let (a, maker) = (r.a, r.maker);
    let book = r.book();
    assert_eq!(require_no_trigger(&book, a), Err(E::MigrationTriggersLive));
    assert_eq!(require_no_trigger(&book, maker), Ok(()));
    assert_eq!(require_no_trigger(&book, 9), Ok(()));
}

/// `a` long with a take profit and a stop loss set, the other seats with none.
fn armed() -> Rig {
    let mut r = Rig::new();
    r.open_long(100);
    r.set(take(1_100, 1_050)).unwrap();
    r.set(stop(950, 900)).unwrap();
    r
}

#[test]
fn the_clearing_step_drops_each_record_as_its_owner_cancelling_it_would_and_moves_no_money() {
    let mut cleared = armed();
    let a = cleared.a;
    let seats = cleared.w.seats.clone();
    let (markets, funding) = (markets_of(&cleared.w), funding_of(&cleared.w));
    let owed = census_of(&seats, markets, &funding).owed();
    assert_eq!(clear_triggers(&mut cleared.book(), 0, SEATS + 100), Ok(2));
    assert_eq!(cleared.w.seats, seats, "no seat is read or written");
    assert_eq!(census_of(&cleared.w.seats, markets, &funding).owed(), owed);
    {
        let book = cleared.book();
        assert_eq!(book.check_invariants(), Ok(()));
        assert_eq!(book.active_records(), 0);
        for heap in [ABOVE_HEAP, BELOW_HEAP, TIME_HEAP] {
            assert_eq!(book.heap_len(heap), 0);
        }
        assert_eq!(require_no_trigger(&book, a), Ok(()));
    }

    let mut cancelled = armed();
    let stored = cancelled.stored(a);
    let key = cancelled.w.key(a);
    let now = cancelled.w.now;
    for kind in [Kind::TakeProfit, Kind::StopLoss] {
        let trader = Trader {
            seat: a,
            owner: &key,
        };
        assert_eq!(
            cancelled.book().cancel_trigger(trader, &stored, kind, now),
            Ok(true)
        );
    }
    assert_eq!(cleared.bytes(), cancelled.bytes());
    assert_eq!(
        clear_triggers(&mut cleared.book(), 0, SEATS),
        Ok(0),
        "sent again"
    );
    assert_eq!(cleared.bytes(), cancelled.bytes());
}

#[test]
fn a_record_whose_position_has_ended_is_dropped_too_and_its_seat_is_then_counted() {
    let mut r = Rig::new();
    r.open_long(100);
    r.set(stop(950, 900)).unwrap();
    r.close_a();
    let a = r.a;
    assert!(
        r.record(a, Kind::StopLoss).is_some(),
        "left until a sweep reconciles it"
    );
    assert_eq!(
        require_no_trigger(&r.book(), a),
        Err(E::MigrationTriggersLive)
    );
    assert_eq!(clear_triggers(&mut r.book(), a, a + 1), Ok(1));
    assert_eq!(require_no_trigger(&r.book(), a), Ok(()));
    assert_eq!(r.book().check_invariants(), Ok(()));
}

#[test]
fn the_clearing_step_walks_each_perp_market_in_windows_and_the_census_waits_for_every_one() {
    let mut record = Migration::zeroed().freeze(100, 0b101).unwrap();
    assert_eq!(record.require_cleared(), Err(E::MigrationStepOrder));
    assert_eq!(record.clear_window(1), Err(E::MigrationMarketMismatch));
    assert_eq!(
        record.record_cleared(1, 100),
        Err(E::MigrationMarketMismatch)
    );
    let mut windows = Vec::new();
    while let Some((from, to)) = record.clear_window(0).unwrap() {
        windows.push((from, to));
        record.record_cleared(0, to).unwrap();
    }
    assert_eq!(windows, [(0, 32), (32, 64), (64, 96), (96, 100)]);
    assert_eq!(record.clear_window(0), Ok(None), "sent again");
    assert_eq!(
        record.require_cleared(),
        Err(E::MigrationStepOrder),
        "market 2 is left"
    );
    record.record_cleared(2, 100).unwrap();
    assert_eq!(record.require_cleared(), Ok(()));
    let refrozen = record.freeze(100, 0b101).unwrap();
    assert_eq!((refrozen.cleared, refrozen.cleared_to[0]), (0, 0));
}

#[test]
fn a_slot_a_spot_order_left_tagged_is_read_with_no_lots_and_only_its_orders_counted() {
    let mut w = World::new(10, 8);
    w.add_market(perp_params(0));
    let spot = w.add_market(spot_params(1));
    let seat = funded(&mut w, 1_000_000);
    w.deposit(seat, Asset::Spot(BASE), 10_000).unwrap();
    w.place(spot, seat, post_only(Side::Ask, MARK, 1)).unwrap();
    let tagged = w.seats[seat as usize];
    let at = tagged
        .slot_markets
        .iter()
        .position(|tag| *tag == 2)
        .expect("the resting spot order tags a slot");
    assert_eq!(tagged.perp[at], PerpSlot::zeroed());
    let (markets, funding) = (markets_of(&w), funding_of(&w));
    let resting = census_of(&w.seats, markets, &funding);
    assert_eq!(
        (resting.orders, resting.long[1], resting.short[1]),
        (1, 0, 0)
    );

    assert_eq!(w.cancel_all(spot, seat, 4), Ok(1));
    assert_eq!(w.seats[seat as usize].slot_markets[at], 2, "the tag stays");
    let mut census = census_of(&w.seats, markets, &funding);
    assert_eq!(census.orders, 0);
    assert_eq!(
        census.finish(&open_interest_of(&w)).map(i128::from),
        Ok(w.custody_collateral + w.custody_spot[usize::from(QUOTE)] as i128)
    );
}

#[test]
fn the_cursor_starts_at_the_inbox_first_record_while_the_ring_holds_it() {
    let mut bytes = vec![0u8; INBOX_LEN];
    Inbox::init(&mut bytes, 1).unwrap();
    let fresh = InboxView::new(&bytes).unwrap();
    assert_eq!(Cursor::starting_at(&fresh), Ok(Cursor::new()));

    for (at, value) in [(16, 6u64), (32, 3), (56, 700), (72, 400)] {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    let moved = InboxView::new(&bytes).unwrap();
    let cursor = Cursor::starting_at(&moved).unwrap();
    assert_eq!(
        cursor,
        Cursor::new(),
        "records 1 to 3 were marked before the cursor existed, and it still decides them"
    );
    let mut written = vec![0u8; CURSOR_LEN];
    cursor.write(&mut written).unwrap();
    assert_eq!(Cursor::read(&written), Ok(cursor));

    bytes[24..32].copy_from_slice(&1u64.to_le_bytes());
    bytes[40..48].copy_from_slice(&1u64.to_le_bytes());
    let released = InboxView::new(&bytes).unwrap();
    assert_eq!(
        Cursor::starting_at(&released),
        Ok(Cursor::new()),
        "record 1 is released, and its slot still holds it"
    );
    for (at, value) in [(16, 200u64), (24, 71), (32, 71), (40, 71)] {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    assert_eq!(
        Cursor::starting_at(&InboxView::new(&bytes).unwrap()),
        Ok(Cursor::new()),
        "records bound for credit left the ring with no cursor to credit them: it starts behind it"
    );
    for at in [56, 72] {
        bytes[at..at + 8].copy_from_slice(&0u64.to_le_bytes());
    }
    let refunds_only = Cursor::starting_at(&InboxView::new(&bytes).unwrap()).unwrap();
    assert_eq!(
        refunds_only.next_seq(),
        72,
        "only refunds left the ring: the cursor starts at the oldest record it holds"
    );
    for (at, value) in [(16, 6u64), (24, 0), (32, 3), (40, 0), (56, 700)] {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[72..80].copy_from_slice(&701u64.to_le_bytes());
    let swept_past = InboxView::new(&bytes).unwrap();
    assert_eq!(Cursor::starting_at(&swept_past), Err(InboxRefusal::Corrupt));
}

#[test]
fn each_page_reserves_one_slot_for_every_seat_it_is_home_to() {
    for seats in [0u32, 1, 7, 8, 9, 2_048, 2_050, 34_492] {
        let reserves: Vec<u32> = (1..=8)
            .map(|page| homed_seats(page, seats).unwrap())
            .collect();
        assert_eq!(reserves.iter().sum::<u32>(), seats);
        for (at, reserve) in reserves.iter().enumerate() {
            let page = u32::try_from(at).unwrap() + 1;
            let homed = (0..seats).filter(|seat| 1 + seat % 8 == page).count();
            assert_eq!(*reserve as usize, homed);
        }
    }
    assert_eq!(homed_seats(1, 2_048), Ok(256));
    assert_eq!(
        (homed_seats(2, 2_050), homed_seats(3, 2_050)),
        (Ok(257), Ok(256))
    );
    assert_eq!(homed_seats(0, 2_048), Err(E::MigrationReserveShort));
    assert_eq!(homed_seats(9, 2_048), Err(E::MigrationReserveShort));
    assert_eq!(heap_entries_needed(2_048), 4_096);
}

#[test]
fn the_next_statistics_hold_the_current_ones_column_for_column_and_nothing_past_them() {
    let volume = [5u64, 0, 0, 0, 0, 0, 0, 9];
    let open_interest = [3u64, 0, 0, 0, 0, 0, 0, 0];
    let current = Counters {
        orders: 11,
        fills: 4,
        volume: &volume,
        open_interest: &open_interest,
    };
    let mut next_volume = [0u64; MARKET_IDS];
    let mut next_interest = [0u64; MARKET_IDS];
    next_volume[..8].copy_from_slice(&volume);
    next_interest[..8].copy_from_slice(&open_interest);
    let next = |volume: &'static [u64], interest: &'static [u64], orders: u64| Counters {
        orders,
        fills: 4,
        volume,
        open_interest: interest,
    };
    let leak = |columns: [u64; MARKET_IDS]| -> &'static [u64] { Box::leak(Box::new(columns)) };
    assert_eq!(
        require_stats_carried(&current, &next(leak(next_volume), leak(next_interest), 11)),
        Ok(())
    );
    assert_eq!(
        require_stats_carried(&current, &next(leak(next_volume), leak(next_interest), 12)),
        Err(E::MigrationSumMismatch)
    );
    let mut off = next_interest;
    off[0] += 1;
    assert_eq!(
        require_stats_carried(&current, &next(leak(next_volume), leak(off), 11)),
        Err(E::MigrationSumMismatch),
        "open interest one lot off"
    );
    let mut past = next_volume;
    past[8] = 1;
    assert_eq!(
        require_stats_carried(&current, &next(leak(past), leak(next_interest), 11)),
        Err(E::MigrationSumMismatch),
        "a column past the current layout's"
    );
}

const SEATS: u32 = 2_048;
const BOOKED: u64 = 83_004_534;

/// The record of a move whose every step is done for a ledger of `SEATS` seats with one
/// perp market, SOL, and the facts of the switch that go with it.
fn ready() -> (Migration, Meter) {
    ready_for(SEATS, 4_115)
}

/// `ready` for a ledger of `ledger` seats whose SOL heap holds `heap` entries.
fn ready_for(ledger: u32, heap: u32) -> (Migration, Meter) {
    let mut record = Migration::zeroed().freeze(ledger, 0b1).unwrap();
    record.markets = 0b1;
    record.steps = STEPS_ALL;
    record.risk_pages = RISK_PAGES_ALL;
    record.exts = 0b1;
    record.sidecar_rows = ledger;
    record.record_heap(0, heap).unwrap();
    for page in 1..=8 {
        record
            .record_page(page, 4_400, homed_seats(page, ledger).unwrap())
            .unwrap();
    }
    record.record_cleared(0, ledger).unwrap();
    let mut seats = small_exchange();
    seats.resize(ledger as usize, Seat::zeroed());
    let mut census = census_of(&seats, SOL, &SOL_FUNDING);
    let mut held = [None; MARKETS];
    held[0] = Some(5);
    assert_eq!(record.finish_census(&mut census, &held), Ok(BOOKED));
    (record, meter_at_switch(BOOKED, 1 << 40).unwrap())
}

#[test]
fn the_switch_takes_a_ledger_of_8192_seats_and_of_the_most_seats_with_their_heaps() {
    for (ledger, heap) in [(8_192, 16_463), (34_492, 68_991)] {
        let (record, meter) = ready_for(ledger, heap);
        let mut at = switch(&meter);
        at.seats = ledger;
        at.published_heaps[0] = heap;
        assert_eq!(record.require_switch(&at), Ok(()), "{ledger} seats");
        let (short, meter) = ready_for(ledger, heap - 196);
        let mut at = switch(&meter);
        at.seats = ledger;
        at.published_heaps[0] = heap - 196;
        assert_eq!(
            short.require_switch(&at),
            Err(E::MigrationHeapShort),
            "{ledger} seats, a step short"
        );
    }
}

fn switch(meter: &Meter) -> Switch<'_> {
    let mut published_heaps = [0; MARKETS];
    published_heaps[0] = 4_115;
    Switch {
        paused: true,
        seats: SEATS,
        perps: 0b1,
        created_mask: 0b1,
        perp_mask: 0b1,
        market_ext_mask: 0b1,
        gates: 0,
        pool_on: true,
        published_heaps,
        meter,
        custody: BOOKED,
    }
}

#[test]
fn the_switch_passes_once_every_step_is_done_and_the_sums_agree() {
    let (record, meter) = ready();
    assert_eq!(record.require_switch(&switch(&meter)), Ok(()));
    assert_eq!(record.freezes, 1);
}

#[test]
fn the_switch_is_refused_with_one_account_missing() {
    let (record, meter) = ready();
    let at = switch(&meter);
    let mut cases: Vec<(&str, Migration)> = Vec::new();
    for step in [
        STEP_ROOT4,
        STEP_STATS4,
        STEP_CURSOR,
        STEP_SIDECAR,
        STEP_METER,
    ] {
        cases.push((
            "a global step",
            Migration {
                steps: STEPS_ALL & !step,
                ..record
            },
        ));
    }
    for page in 0..7 {
        cases.push((
            "a risk page",
            Migration {
                risk_pages: RISK_PAGES_ALL & !(1 << page),
                ..record
            },
        ));
    }
    for page in 1..=8 {
        cases.push((
            "a pool page",
            Migration {
                pool_pages: POOL_PAGES_ALL & !(1 << page),
                ..record
            },
        ));
    }
    cases.push(("the extension", Migration { exts: 0, ..record }));
    cases.push((
        "a sidecar row",
        Migration {
            sidecar_rows: SEATS - 1,
            ..record
        },
    ));
    cases.push((
        "the census",
        Migration {
            finished: 0,
            ..record
        },
    ));
    cases.push((
        "a seat not counted",
        Migration {
            counted: SEATS - 1,
            ..record
        },
    ));
    cases.push((
        "a trigger book",
        Migration {
            cleared: 0,
            ..record
        },
    ));
    for (what, case) in cases {
        assert_eq!(
            case.require_switch(&at),
            Err(E::MigrationIncomplete),
            "{what}"
        );
    }
    for at in [
        Switch {
            pool_on: false,
            ..at
        },
        Switch { gates: 1, ..at },
        Switch {
            market_ext_mask: 0,
            ..at
        },
    ] {
        assert_eq!(record.require_switch(&at), Err(E::MigrationIncomplete));
    }
    let no_heap = Migration {
        heaps: 0,
        heap_capacity: [0; MARKETS],
        ..record
    };
    let unpublished = Switch {
        published_heaps: [0; MARKETS],
        ..at
    };
    assert_eq!(
        no_heap.require_switch(&unpublished),
        Err(E::MigrationIncomplete),
        "the heap step, a step missing before any heap is judged short"
    );
}

#[test]
fn the_switch_is_refused_with_one_heap_short_by_one_entry() {
    let (mut record, meter) = ready();
    record.record_heap(0, 4_095).unwrap();
    assert_eq!(record.heaps, 0);
    let mut at = switch(&meter);
    at.published_heaps[0] = 4_095;
    assert_eq!(record.require_switch(&at), Err(E::MigrationHeapShort));
    record.record_heap(0, 4_096).unwrap();
    at.published_heaps[0] = 4_096;
    assert_eq!(record.require_switch(&at), Ok(()));
    let mut unpublished = switch(&meter);
    unpublished.published_heaps[0] = 4_096 - 196;
    assert_eq!(
        record.require_switch(&unpublished),
        Err(E::MigrationMarketMismatch),
        "the root record publishes another heap than the one recorded"
    );
}

#[test]
fn the_switch_is_refused_with_one_sum_off_by_one_atom() {
    let (record, meter) = ready();
    let off = [
        Meter {
            booked: BOOKED + 1,
            ..meter
        },
        Meter {
            booked: BOOKED - 1,
            ..meter
        },
        Meter {
            baseline: BOOKED + 1,
            ..meter
        },
        Meter {
            high_water: BOOKED + 1,
            ..meter
        },
        Meter {
            inflow_total: 1,
            ..meter
        },
        Meter {
            outflow_total: 1,
            ..meter
        },
        Meter {
            sweep_surplus: 1,
            ..meter
        },
    ];
    for meter in &off {
        assert_eq!(
            record.require_switch(&switch(meter)),
            Err(E::MigrationSumMismatch),
            "{meter:?}"
        );
    }
    let low_cap = Meter {
        cap: BOOKED - 1,
        ..meter
    };
    assert_eq!(
        record.require_switch(&switch(&low_cap)),
        Err(E::MigrationCapBelowBooked)
    );
    let short = Switch {
        custody: BOOKED - 1,
        ..switch(&meter)
    };
    assert_eq!(record.require_switch(&short), Err(E::MigrationCustodyShort));
    let over = Switch {
        custody: BOOKED + 1,
        ..switch(&meter)
    };
    assert_eq!(
        record.require_switch(&over),
        Ok(()),
        "custody may hold more"
    );
}

#[test]
fn the_switch_is_refused_while_the_exchange_is_not_paused_or_the_ledger_or_markets_moved() {
    let (record, meter) = ready();
    let at = switch(&meter);
    assert_eq!(
        record.require_switch(&Switch {
            paused: false,
            ..at
        }),
        Err(E::MigrationNotPaused)
    );
    for moved in [
        Switch {
            seats: SEATS + 8,
            ..at
        },
        Switch { perps: 0b11, ..at },
        Switch {
            created_mask: 0b11,
            ..at
        },
        Switch { perp_mask: 0, ..at },
    ] {
        assert_eq!(
            record.require_switch(&moved),
            Err(E::MigrationMarketMismatch)
        );
    }
}

#[test]
fn a_page_whose_reserve_is_not_one_slot_a_homed_seat_is_not_recorded() {
    let (mut record, _) = ready();
    let before = record;
    let homed = homed_seats(1, SEATS).unwrap();
    for (capacity, reserve) in [(4_400, homed - 1), (4_400, homed + 1), (homed - 1, homed)] {
        assert_eq!(
            record.record_page(1, capacity, reserve),
            Err(E::MigrationReserveShort)
        );
        assert_eq!(record, before);
    }
    assert_eq!(
        record.record_heap(1, 4_115),
        Err(E::MigrationMarketMismatch),
        "not a perp"
    );
    assert_eq!(
        record.record_heap(8, 4_115),
        Err(E::MigrationMarketMismatch),
        "no such id"
    );
}

#[test]
fn a_freeze_clears_every_step_found_before_it_and_counts_itself() {
    let (record, meter) = ready();
    let refrozen = record.freeze(SEATS, 0b1).unwrap();
    assert_eq!(refrozen.freezes, 2);
    assert_eq!(
        Migration {
            freezes: 1,
            ..refrozen
        },
        Migration::zeroed().freeze(SEATS, 0b1).unwrap()
    );
    assert_eq!(
        refrozen.require_steps(STEP_ROOT4),
        Err(E::MigrationStepOrder)
    );
    assert_eq!(
        refrozen.require_switch(&switch(&meter)),
        Err(E::MigrationMarketMismatch)
    );
    assert_eq!(record.require_steps(STEPS_ALL), Ok(()));
}

#[test]
fn the_meter_the_move_writes_starts_its_flows_at_the_census() {
    let meter = meter_at_switch(BOOKED, BOOKED).unwrap();
    assert_eq!(
        (meter.booked, meter.baseline, meter.high_water, meter.cap),
        (BOOKED, BOOKED, BOOKED, BOOKED)
    );
    assert_eq!(
        (meter.inflow_total, meter.outflow_total, meter.stage),
        (0, 0, 0)
    );
    assert_eq!(
        meter_at_switch(BOOKED, BOOKED - 1),
        Err(E::MigrationCapBelowBooked)
    );
}
