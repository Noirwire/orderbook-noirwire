//! RULES 8 and 8.6 over a range of seats: `liquidate_range` is the sequence of single
//! `liquidate` calls on the seats a call could take something from, and
//! `cover_shortfall_range` is the sum of single `cover_shortfall` calls.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

struct Staged {
    world: World,
    market: usize,
    liquidator: u32,
    /// Underwater longs at seats 4 to 7.
    targets: Vec<u32>,
    healthy: u32,
}

/// Four longs that a fall of the mark takes below maintenance margin, one long that
/// it does not, and a liquidator with room to take them all over. Insurance holds 300,
/// which covers part of the deficits and leaves the rest recorded on the market.
fn staged() -> Staged {
    let mut world = World::new(16, 8);
    let market = world.add_market(free_perp());
    let maker = funded(&mut world, 1_000_000);
    let liquidator = funded(&mut world, 10_000_000);
    let targets: Vec<u32> = (0..4).map(|_| funded(&mut world, 1_100)).collect();
    let healthy = funded(&mut world, 1_000_000);
    world
        .deposit(INSURANCE_SEAT, Asset::Collateral, 300)
        .unwrap();
    for target in &targets {
        buy_from(&mut world, market, *target, maker, 1_000, 10);
    }
    buy_from(&mut world, market, healthy, maker, 1_000, 1);
    world.set_price(market, 850);
    assert_eq!(targets, [4, 5, 6, 7]);
    for target in &targets {
        assert!(world.is_liquidatable(*target, market));
    }
    assert!(!world.is_liquidatable(healthy, market));
    Staged {
        world,
        market,
        liquidator,
        targets,
        healthy,
    }
}

fn sweep(start: u32, count: u16, max_takeovers: u8) -> RangeRequest {
    RangeRequest {
        start,
        count,
        size: 10,
        worst_price: u64::MAX,
        max_takeovers,
    }
}

/// A sweep's sums without its cursor, which single calls have no counterpart for.
fn sums(outcome: RangeOutcome) -> RangeOutcome {
    RangeOutcome {
        next_start: 0,
        ..outcome
    }
}

/// What the single calls over `seats` did, summed as a range sums them.
fn singles(staged: &mut Staged, seats: impl Iterator<Item = u32>) -> RangeOutcome {
    let mut total = RangeOutcome::default();
    for seat in seats {
        let Ok(outcome) = staged
            .world
            .liquidate(staged.market, staged.liquidator, seat, 10)
        else {
            continue;
        };
        if outcome.status != LiquidationStatus::Liquidated {
            continue;
        }
        total.taken += 1;
        total.lots += outcome.liquidated;
        total.notional += outcome.price * outcome.liquidated;
        total.paid += outcome.insurance_paid + outcome.fee_seat_paid;
        total.uncovered += outcome.uncovered;
        total.cancelled += u64::from(outcome.orders_cancelled);
    }
    total
}

#[test]
fn a_range_equals_the_single_calls_on_the_same_world() {
    let mut by_range = staged();
    let mut by_singles = staged();
    let table = u16::try_from(by_range.world.seats.len()).unwrap();

    let ranged = by_range
        .world
        .liquidate_range(by_range.market, by_range.liquidator, &sweep(0, table, 255))
        .unwrap();
    let one_by_one = singles(&mut by_singles, 0..u32::from(table));

    assert_eq!(sums(ranged), one_by_one);
    assert_eq!(ranged.next_start, u32::from(table));
    assert_eq!(ranged.taken, 4);
    assert_eq!(ranged.lots, 40);
    assert!(ranged.paid > 0 && ranged.uncovered > 0, "{ranged:?}");
    assert_eq!(ranged.stopped, None);
    assert_eq!(by_range.world.bytes(), by_singles.world.bytes());
    assert_eq!(by_range.world.slot(by_range.liquidator, 0).base, 40);
    assert_eq!(by_range.world.slot(by_range.healthy, 0).base, 1);
    for target in &by_range.targets {
        assert_eq!(by_range.world.slot(*target, 0).base, 0);
    }
}

#[test]
fn a_range_in_pieces_equals_the_range_whole() {
    let mut whole = staged();
    let mut pieces = staged();

    let all = whole
        .world
        .liquidate_range(whole.market, whole.liquidator, &sweep(0, 16, 255))
        .unwrap();
    let mut sum = RangeOutcome::default();
    for (start, count) in [(0u32, 5u16), (5, 1), (6, 10)] {
        let part = pieces
            .world
            .liquidate_range(pieces.market, pieces.liquidator, &sweep(start, count, 255))
            .unwrap();
        sum.taken += part.taken;
        sum.lots += part.lots;
        sum.notional += part.notional;
        sum.paid += part.paid;
        sum.uncovered += part.uncovered;
        sum.cancelled += part.cancelled;
    }

    assert_eq!(sum, sums(all));
    assert_eq!(whole.world.bytes(), pieces.world.bytes());
}

#[test]
fn a_range_stops_after_max_takeovers_and_leaves_the_rest() {
    let mut by_range = staged();
    let mut by_singles = staged();

    let ranged = by_range
        .world
        .liquidate_range(by_range.market, by_range.liquidator, &sweep(0, 16, 2))
        .unwrap();
    let first_two = singles(&mut by_singles, 4..6);

    assert_eq!(ranged.taken, 2);
    assert_eq!(sums(ranged), first_two);
    assert_eq!(ranged.next_start, 6);
    assert_eq!(ranged.stopped, None);
    assert_eq!(by_range.world.bytes(), by_singles.world.bytes());
    for target in &by_range.targets[2..] {
        assert_eq!(by_range.world.slot(*target, 0).base, 10, "seat {target}");
    }

    let none = by_range
        .world
        .liquidate_range(by_range.market, by_range.liquidator, &sweep(0, 16, 0))
        .unwrap();
    assert_eq!(sums(none), RangeOutcome::default());
    assert_eq!(none.next_start, 0);
    assert_eq!(by_range.world.bytes(), by_singles.world.bytes());
}

#[test]
fn an_early_stop_reports_the_first_seat_it_did_not_reach_and_the_next_call_takes_it() {
    let mut staged = staged();
    let first = staged
        .world
        .liquidate_range(staged.market, staged.liquidator, &sweep(4, 12, 2))
        .unwrap();
    assert_eq!(first.taken, 2);
    assert_eq!(first.next_start, staged.targets[2]);
    assert_eq!(staged.world.slot(staged.targets[2], 0).base, 10);

    let second = staged
        .world
        .liquidate_range(
            staged.market,
            staged.liquidator,
            &sweep(first.next_start, 12, 1),
        )
        .unwrap();
    assert_eq!(second.taken, 1);
    assert_eq!(second.next_start, staged.targets[3]);
    assert_eq!(staged.world.slot(staged.targets[2], 0).base, 0);
}

#[test]
fn a_liquidator_margin_stop_reports_the_seat_it_could_not_take() {
    let mut staged = staged();
    let poor = funded(&mut staged.world, 1_200);
    let outcome = staged
        .world
        .liquidate_range(staged.market, poor, &sweep(4, 4, 255))
        .unwrap();
    assert_eq!(
        outcome.stopped,
        Some(LiquidationStatus::LiquidatorMarginInsufficient)
    );
    assert_eq!(outcome.next_start, 4 + u32::from(outcome.taken));
}

/// A world with a flat seat at one end of the probed range and a seat holding a
/// position at the other, so a one-seat range reads either.
fn probe_staged() -> (Staged, u32, u32) {
    let mut staged = staged();
    let flat = funded(&mut staged.world, 1_000);
    (staged, flat, 4)
}

fn probe(
    prepare: impl Fn(&mut Staged),
    request: impl Fn(u32) -> RangeRequest,
) -> (EngineResult<RangeOutcome>, EngineResult<RangeOutcome>) {
    let (mut with_position, flat, held) = probe_staged();
    let (mut without, _, _) = probe_staged();
    prepare(&mut with_position);
    prepare(&mut without);
    let on_position = with_position.world.liquidate_range(
        with_position.market,
        with_position.liquidator,
        &request(held),
    );
    let on_flat = without
        .world
        .liquidate_range(without.market, without.liquidator, &request(flat));
    (on_position, on_flat)
}

fn one_seat(seat: u32, size: u64) -> RangeRequest {
    RangeRequest {
        start: seat,
        count: 1,
        size,
        worst_price: u64::MAX,
        max_takeovers: 255,
    }
}

#[test]
fn a_zero_size_is_refused_whether_the_seat_holds_a_position_or_not() {
    let (on_position, on_flat) = probe(|_| {}, |seat| one_seat(seat, 0));
    assert_eq!(on_position, Err(EngineError::ZeroAmount));
    assert_eq!(on_flat, Err(EngineError::ZeroAmount));
}

#[test]
fn a_paused_exchange_or_market_is_refused_whether_the_seat_holds_a_position_or_not() {
    let (on_position, on_flat) = probe(|s| s.world.paused = true, |seat| one_seat(seat, 10));
    assert_eq!(on_position, Err(EngineError::ExchangePaused));
    assert_eq!(on_flat, Err(EngineError::ExchangePaused));

    let (on_position, on_flat) = probe(
        |s| s.world.markets[s.market].params.status = STATUS_PAUSED,
        |seat| one_seat(seat, 10),
    );
    assert_eq!(on_position, Err(EngineError::MarketPaused));
    assert_eq!(on_flat, Err(EngineError::MarketPaused));
}

#[test]
fn a_blocked_liquidator_is_refused_whether_the_seat_holds_a_position_or_not() {
    let (on_position, on_flat) = probe(
        |s| s.world.seats[s.liquidator as usize].blocked = 1,
        |seat| one_seat(seat, 10),
    );
    assert_eq!(on_position, Err(EngineError::SeatBlocked));
    assert_eq!(on_flat, Err(EngineError::SeatBlocked));
}

#[test]
fn a_stale_price_reads_the_same_whether_the_seat_holds_a_position_or_not() {
    let (on_position, on_flat) = probe(|s| s.world.now += 1_000, |seat| one_seat(seat, 10));
    let stale = |seat: u32| RangeOutcome {
        stopped: Some(LiquidationStatus::StalePrice),
        next_start: seat,
        ..RangeOutcome::default()
    };
    assert_eq!(sums(on_position.unwrap()), sums(stale(0)));
    assert_eq!(sums(on_flat.unwrap()), sums(stale(0)));
}

#[test]
fn a_range_stops_at_a_stale_price_having_changed_nothing() {
    let mut staged = staged();
    let before = staged.world.bytes();
    staged.world.now += 1_000;

    let outcome = staged
        .world
        .liquidate_range(staged.market, staged.liquidator, &sweep(0, 16, 255))
        .unwrap();

    assert_eq!(outcome.taken, 0);
    assert_eq!(outcome.stopped, Some(LiquidationStatus::StalePrice));
    assert_eq!(
        sums(RangeOutcome {
            stopped: None,
            ..outcome
        }),
        RangeOutcome::default()
    );
    assert_eq!(outcome.next_start, 0);
    assert_eq!(staged.world.bytes(), before);
}

#[test]
fn a_range_past_the_end_of_the_table_is_cut_short_and_a_range_beyond_it_is_empty() {
    let mut by_range = staged();
    let mut by_singles = staged();

    let cut = by_range
        .world
        .liquidate_range(
            by_range.market,
            by_range.liquidator,
            &sweep(6, u16::MAX, 255),
        )
        .unwrap();
    let tail = singles(&mut by_singles, 6..16);
    assert_eq!(sums(cut), tail);
    assert_eq!(cut.taken, 2);

    for start in [16, 17, u32::MAX] {
        let empty = by_range
            .world
            .liquidate_range(
                by_range.market,
                by_range.liquidator,
                &sweep(start, 100, 255),
            )
            .unwrap();
        assert_eq!(sums(empty), RangeOutcome::default(), "start {start}");
    }
}

#[test]
fn a_range_never_targets_the_reserved_seats_or_the_liquidators_own() {
    let mut staged = staged();
    let liquidator_before = *staged.world.seat(staged.liquidator);
    let reserved_before = [*staged.world.seat(0), *staged.world.seat(1)];

    let outcome = staged
        .world
        .liquidate_range(staged.market, staged.liquidator, &sweep(0, 4, 255))
        .unwrap();

    assert_eq!(sums(outcome), RangeOutcome::default());
    assert_eq!(*staged.world.seat(staged.liquidator), liquidator_before);
    assert_eq!(*staged.world.seat(0), reserved_before[0]);
    assert_eq!(*staged.world.seat(1), reserved_before[1]);
}

#[test]
fn a_range_refuses_a_liquidator_that_is_not_the_owner_of_its_seat() {
    let mut staged = staged();
    let before = staged.world.bytes();
    let thief = [0xEE; 32];
    let risks = staged.world.risks();
    let env = Env {
        now: staged.world.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: &risks,
        hash: sha,
    };
    let world = &mut staged.world;
    let mut market = world.markets[staged.market].as_mut();
    let mut ledger = ledger(&mut world.header, &mut world.seats);
    let mut journal = Journal::new(&mut world.journal);

    let refused = liquidate_range(
        &mut ledger,
        &mut market,
        &mut journal,
        None,
        &env,
        Trader {
            seat: staged.liquidator,
            owner: &thief,
        },
        &sweep(0, 16, 255),
    );

    assert_eq!(refused, Err(EngineError::NotSeatOwner));
    assert_eq!(world.bytes(), before);
}

#[test]
fn covering_a_range_equals_the_single_covers_summed() {
    let mut by_range = staged();
    let mut by_singles = staged();
    for staged in [&mut by_range, &mut by_singles] {
        let all = staged
            .world
            .liquidate_range(staged.market, staged.liquidator, &sweep(0, 16, 255))
            .unwrap();
        assert!(all.uncovered > 0);
        staged
            .world
            .deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
            .unwrap();
    }
    let recorded = by_range.world.markets[0].params.uncovered_shortfall;
    assert!(recorded > 0);

    let covered = by_range
        .world
        .cover_shortfall_range(by_range.market, 0, 16)
        .unwrap();
    let mut summed = 0;
    for seat in 0..16 {
        summed += by_singles
            .world
            .cover_shortfall(by_singles.market, seat)
            .unwrap();
    }

    assert_eq!(covered, summed);
    assert!(covered > 0);
    assert_eq!(by_range.world.bytes(), by_singles.world.bytes());
    let left = by_range.world.markets[0].params.uncovered_shortfall;
    assert_eq!(left, recorded - covered);
}

#[test]
fn covering_in_pieces_covers_what_the_whole_covers_and_stops_at_the_table() {
    let mut whole = staged();
    let mut pieces = staged();
    for staged in [&mut whole, &mut pieces] {
        staged
            .world
            .liquidate_range(staged.market, staged.liquidator, &sweep(0, 16, 255))
            .unwrap();
        staged
            .world
            .deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
            .unwrap();
    }

    let all = whole
        .world
        .cover_shortfall_range(whole.market, 0, u16::MAX)
        .unwrap();
    let first = pieces
        .world
        .cover_shortfall_range(pieces.market, 0, 6)
        .unwrap();
    let second = pieces
        .world
        .cover_shortfall_range(pieces.market, 6, 1_000)
        .unwrap();
    let beyond = pieces
        .world
        .cover_shortfall_range(pieces.market, 16, 10)
        .unwrap();

    assert_eq!(first + second, all);
    assert_eq!(beyond, 0);
    assert_eq!(whole.world.bytes(), pieces.world.bytes());
}

/// A liquidator short 10 at 1,000, and two longs a fall of the mark to 850 takes below
/// maintenance: `closing`, long 10, whose takeover brings the liquidator back to flat and
/// adds its profit to collateral, and `reducing`, long 5, whose takeover does not.
fn longs_under_a_short_liquidator() -> (World, usize, u32, u32, u32) {
    let mut world = World::new(16, 8);
    let market = world.add_market(free_perp());
    let maker = funded(&mut world, 1_000_000);
    let liquidator = funded(&mut world, 10_000_000);
    let closing = funded(&mut world, 1_100);
    let reducing = funded(&mut world, 600);
    buy_from(&mut world, market, closing, maker, 1_000, 10);
    buy_from(&mut world, market, reducing, maker, 1_000, 5);
    buy_from(&mut world, market, maker, liquidator, 1_000, 10);
    world.set_price(market, 850);
    assert!(world.is_liquidatable(closing, market));
    assert!(world.is_liquidatable(reducing, market));
    (world, market, liquidator, closing, reducing)
}

/// `longs_under_a_short_liquidator` with the liquidator's collateral set in place where
/// the profit of closing no longer fits in a signed 64-bit balance, so the first takeover
/// fails inside the engine and the second does not. No deposit reaches that collateral,
/// so the calls below go to the engine without the harness's checks.
fn one_takeover_fails_inside() -> (World, usize, u32, u32, u32) {
    let (mut world, market, liquidator, closing, reducing) = longs_under_a_short_liquidator();
    world.seats[liquidator as usize].collateral = i64::MAX - 1_000;
    (world, market, liquidator, closing, reducing)
}

/// `call` on the engine with the world's accounts, as the program makes it.
fn on_the_engine<T>(
    world: &mut World,
    market: usize,
    liquidator: u32,
    call: impl FnOnce(
        &mut LedgerMut<'_>,
        &mut MarketMut<'_>,
        &mut Journal<'_>,
        &Env<'_>,
        Trader<'_>,
    ) -> T,
) -> T {
    let key = world.key(liquidator);
    let risks = world.risks();
    let env = Env {
        now: world.now,
        exchange_paused: world.paused,
        quote_ok: world.quote_ok,
        max_steps: world.max_steps,
        markets: &risks,
        hash: sha,
    };
    let mut view = world.markets[market].as_mut();
    let mut ledger = ledger(&mut world.header, &mut world.seats);
    let mut journal = Journal::new(&mut world.journal);
    let trader = Trader {
        seat: liquidator,
        owner: &key,
    };
    call(&mut ledger, &mut view, &mut journal, &env, trader)
}

#[test]
fn a_takeover_that_fails_inside_the_engine_fails_a_single_call() {
    let (mut world, market, liquidator, closing, _) = one_takeover_fails_inside();
    let before = world.bytes();

    let single = on_the_engine(
        &mut world,
        market,
        liquidator,
        |ledger, view, journal, env, trader| {
            let request = LiquidationRequest {
                target: closing,
                size: 10,
                worst_price: u64::MAX,
            };
            liquidate(ledger, view, journal, None, env, trader, &request)
        },
    );

    assert!(single.is_err(), "{single:?}");
    assert_eq!(world.bytes(), before);
}

#[test]
fn a_range_passes_over_a_seat_whose_takeover_fails_inside_the_engine_and_takes_the_next() {
    let (mut world, market, liquidator, closing, reducing) = one_takeover_fails_inside();
    let passed_over = world.seats[closing as usize];

    let swept = on_the_engine(
        &mut world,
        market,
        liquidator,
        |ledger, view, journal, env, trader| {
            liquidate_range(
                ledger,
                view,
                journal,
                None,
                env,
                trader,
                &sweep(closing, 2, 255),
            )
        },
    )
    .unwrap();

    assert_eq!(
        (swept.taken, swept.lots, swept.stopped, swept.next_start),
        (1, 5, None, reducing + 1)
    );
    assert_eq!(
        world.seats[closing as usize], passed_over,
        "the seat passed over is as it was"
    );
    assert_eq!(world.slot(reducing, market).base, 0);
    assert_eq!(world.slot(liquidator, market).base, -5);
}

#[test]
fn a_takeover_whose_profit_would_carry_the_liquidator_past_the_collateral_cap_fails_the_call() {
    let (mut world, market, liquidator, closing, _) = longs_under_a_short_liquidator();
    let near_cap = BALANCE_CAP as i64 - 100;
    world.custody_collateral += i128::from(near_cap) - i128::from(world.collateral(liquidator));
    world.seats[liquidator as usize].collateral = near_cap;

    let single = world.liquidate(market, liquidator, closing, 10);

    assert!(single.is_err(), "{single:?}");
    assert_eq!(world.collateral(liquidator), near_cap);
    assert_eq!(world.slot(closing, market).base, 10);
    assert_eq!(world.slot(liquidator, market).base, -10);
}

/// `liquidate_range_metered` over the whole table from `start`, whose `afford` pays for
/// every seat passed over and for `budget` seats valued, with the markets it was asked
/// about for each seat it valued or refused.
fn metered(staged: &mut Staged, start: u32, budget: usize) -> (RangeOutcome, Vec<usize>) {
    let table = u16::try_from(staged.world.seats.len()).unwrap();
    let mut valued = Vec::new();
    let swept = on_the_engine(
        &mut staged.world,
        staged.market,
        staged.liquidator,
        |ledger, view, journal, env, trader| {
            liquidate_range_metered(
                ledger,
                view,
                journal,
                None,
                env,
                trader,
                &sweep(start, table, 255),
                &LossRules::default(),
                &mut |markets| {
                    if markets == 0 {
                        return true;
                    }
                    valued.push(markets);
                    valued.len() <= budget
                },
            )
        },
    )
    .unwrap()
    .0;
    (swept, valued)
}

#[test]
fn a_metered_sweep_stops_where_its_room_ends_and_the_next_call_from_there_finishes_it_as_one_call_would(
) {
    let mut whole = staged();
    let mut metered_world = staged();
    let table = u16::try_from(whole.world.seats.len()).unwrap();
    let all = whole
        .world
        .liquidate_range(whole.market, whole.liquidator, &sweep(0, table, 255))
        .unwrap();

    let (first, valued) = metered(&mut metered_world, 0, 3);
    assert_eq!(
        valued,
        [1, 1, 1, 1],
        "asked before each seat it values, with the one market each holds: the maker and three targets"
    );
    assert_eq!(
        (first.taken, first.stopped, first.next_start),
        (2, None, metered_world.targets[2]),
        "the holder it had no room for is the next seat to try"
    );
    assert_eq!(
        metered_world.world.slot(metered_world.targets[2], 0).base,
        10
    );

    let (second, _) = metered(&mut metered_world, first.next_start, usize::MAX);
    assert_eq!(second.taken, 2);
    assert_eq!(second.next_start, u32::from(table));
    assert_eq!(metered_world.world.bytes(), whole.world.bytes());
    assert_eq!(first.lots + second.lots, all.lots);
    assert_eq!(first.uncovered + second.uncovered, all.uncovered);
}

#[test]
fn a_metered_sweep_with_no_room_tries_nothing_and_starts_where_it_was_asked() {
    let mut staged = staged();
    let before = staged.world.bytes();
    let (swept, valued) = metered(&mut staged, 2, 0);
    assert_eq!(valued, [1], "the maker at seat 2, refused");
    assert_eq!(sums(swept), RangeOutcome::default());
    assert_eq!(swept.next_start, 2);
    assert_eq!(staged.world.bytes(), before);
}

#[test]
fn a_metered_sweep_is_asked_with_zero_for_each_seat_it_passes_over_and_stops_there_when_refused() {
    let mut staged = staged();
    let before = staged.world.bytes();
    let table = u16::try_from(staged.world.seats.len()).unwrap();
    let mut asked = Vec::new();
    let swept = on_the_engine(
        &mut staged.world,
        staged.market,
        staged.liquidator,
        |ledger, view, journal, env, trader| {
            liquidate_range_metered(
                ledger,
                view,
                journal,
                None,
                env,
                trader,
                &sweep(0, table, 255),
                &LossRules::default(),
                &mut |markets| {
                    asked.push(markets);
                    asked.len() <= 2
                },
            )
        },
    )
    .unwrap()
    .0;
    assert_eq!(
        asked,
        [0, 0, 1],
        "the two reserved seats passed over, then the maker refused"
    );
    assert_eq!(sums(swept), RangeOutcome::default());
    assert_eq!(swept.next_start, 2);
    assert_eq!(staged.world.bytes(), before);
}
