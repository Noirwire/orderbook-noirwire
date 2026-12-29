//! The account-wide sweep (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.8):
//! each seat is valued once for every market it holds, a seat under maintenance is taken
//! over on the market the call acts on by the single liquidation, and a seat due on
//! another market ends the call with that market named.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const MARKETS: usize = 3;
const PLENTY: u64 = 1_000_000_000;

fn world(seats: usize) -> World {
    let mut w = World::new(seats, 16);
    for id in 0..MARKETS {
        let mut params = free_perp();
        params.market_id = id as u8;
        w.add_market(params);
    }
    w
}

/// `seat` goes long (`lots` above zero) or short against `maker` at the mark.
fn open(w: &mut World, market: usize, seat: u32, maker: u32, lots: i64) {
    let size = lots.unsigned_abs();
    if lots > 0 {
        buy_from(w, market, seat, maker, MARK, size);
    } else {
        buy_from(w, market, maker, seat, MARK, size);
    }
}

fn base(w: &World, seat: u32, market: usize) -> i64 {
    w.slot(seat, market).base
}

fn asked(start: u32, count: u16, from_market: u8, max_takeovers: u8) -> AccountsRequest {
    AccountsRequest {
        range: RangeRequest {
            start,
            count,
            size: u64::MAX,
            worst_price: 0,
            max_takeovers,
        },
        from_market,
    }
}

/// One account-wide call acting on `acting`, valued from `risks`, its worst price the
/// acting market's mark, which accepts a long target and a short one alike. `afford`
/// meters it.
fn call_metered(
    w: &mut World,
    risks: &[MarketRisk],
    acting: usize,
    liquidator: u32,
    request: AccountsRequest,
    afford: &mut dyn FnMut(SeatWork) -> bool,
) -> EngineResult<AccountsOutcome> {
    let rules = LossRules::default();
    ruled_call(w, risks, acting, liquidator, request, &rules, afford).map(|(outcome, _)| outcome)
}

/// `call_metered` under `rules`, with what the insurance seat paid and the house took.
fn ruled_call(
    w: &mut World,
    risks: &[MarketRisk],
    acting: usize,
    liquidator: u32,
    request: AccountsRequest,
    rules: &LossRules,
    afford: &mut dyn FnMut(SeatWork) -> bool,
) -> EngineResult<(AccountsOutcome, LossTally)> {
    let env = Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    };
    let key = w.key(liquidator);
    let request = AccountsRequest {
        range: RangeRequest {
            worst_price: w.markets[acting].price.price,
            ..request.range
        },
        ..request
    };
    let state = &mut w.markets[acting];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let outcome = liquidate_accounts_metered(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: liquidator,
            owner: &key,
        },
        &request,
        rules,
        afford,
    );
    w.check_invariants();
    outcome
}

fn call(
    w: &mut World,
    acting: usize,
    liquidator: u32,
    request: AccountsRequest,
) -> AccountsOutcome {
    let risks = w.risks();
    call_metered(w, &risks, acting, liquidator, request, &mut |_| true).unwrap()
}

/// A whole pass as a keeper drives it: `count` seats a call from where the last ended,
/// acting on the market a call names, and stepping over a market its margin or slots
/// could not carry. Returns the calls it sent.
fn pass(w: &mut World, liquidator: u32, count: u16, max_takeovers: u8) -> usize {
    ruled_pass(w, liquidator, count, max_takeovers, &Ruled::default()).0
}

/// The loss rules of a pass: the house seat, and the room of the one group every market
/// of these worlds is in, which the calls of a pass share.
#[derive(Clone, Copy, Default)]
struct Ruled {
    house: Option<u32>,
    room: Option<u64>,
}

impl Ruled {
    /// The rules a call is sent under once the calls before it paid `spent`: the room
    /// left, as the program reads it from the rows' recorded spend.
    fn after(&self, spent: u64) -> LossRules {
        LossRules {
            insurance_room: self.room.map(|room| room.saturating_sub(spent)),
            house: self.house,
            ..LossRules::default()
        }
    }
}

/// `pass` under `ruled`, with what the insurance seat paid over the whole pass.
fn ruled_pass(
    w: &mut World,
    liquidator: u32,
    count: u16,
    max_takeovers: u8,
    ruled: &Ruled,
) -> (usize, u64) {
    let table = w.seats.len() as u32;
    let (mut acting, mut start, mut from, mut spent) = (0usize, 0u32, 0u8, 0u64);
    let mut calls = 0;
    while start < table {
        calls += 1;
        assert!(calls < 10_000, "the pass never ends");
        let risks = w.risks();
        let (outcome, tally) = ruled_call(
            w,
            &risks,
            acting,
            liquidator,
            asked(start, count, from, max_takeovers),
            &ruled.after(spent),
            &mut |_| true,
        )
        .unwrap();
        spent += tally.insurance_spent;
        start = outcome.range.next_start;
        from = outcome.next_market;
        if outcome.named {
            acting = usize::from(outcome.next_market);
            continue;
        }
        match outcome.range.stopped {
            None => {}
            Some(LiquidationStatus::StalePrice) => panic!("every mark is fresh"),
            Some(_) => from += 1,
        }
    }
    (calls, spent)
}

/// The single calls seat by seat and, for each seat, market by rising id.
fn singles(w: &mut World, liquidator: u32) {
    let key = w.key(liquidator);
    for target in 0..w.seats.len() as u32 {
        for market in 0..MARKETS {
            let request = LiquidationRequest {
                target,
                size: u64::MAX,
                worst_price: w.markets[market].price.price,
            };
            let _ = w.liquidate_with(market, liquidator, key, request);
        }
    }
}

/// `singles` under `ruled`, each call under the room the calls before it left.
fn ruled_singles(w: &mut World, liquidator: u32, ruled: &Ruled) {
    let key = w.key(liquidator);
    let mut spent = 0u64;
    for target in 0..w.seats.len() as u32 {
        for market in 0..MARKETS {
            let risks = w.risks();
            let env = Env {
                now: w.now,
                exchange_paused: w.paused,
                quote_ok: true,
                max_steps: w.max_steps,
                markets: &risks,
                hash: sha,
            };
            let request = LiquidationRequest {
                target,
                size: u64::MAX,
                worst_price: w.markets[market].price.price,
            };
            let before = w.bytes();
            let state = &mut w.markets[market];
            let mut view = state.as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            let done = liquidate_with(
                &mut ledger,
                &mut view,
                &mut journal,
                None,
                &env,
                Trader {
                    seat: liquidator,
                    owner: &key,
                },
                &request,
                &ruled.after(spent),
            );
            match done {
                Ok((_, tally)) => spent += tally.insurance_spent,
                Err(_) => assert!(before == w.bytes(), "a refused call changed state"),
            }
            w.check_invariants();
        }
    }
}

/// The ranges market by market, each over the whole table.
fn ranges(w: &mut World, liquidator: u32) {
    for market in 0..MARKETS {
        let request = RangeRequest {
            start: 0,
            count: u16::MAX,
            size: u64::MAX,
            worst_price: w.markets[market].price.price,
            max_takeovers: u8::MAX,
        };
        let outcome = w.liquidate_range(market, liquidator, &request).unwrap();
        assert_eq!(outcome.stopped, None);
    }
}

struct Staged {
    w: World,
    maker: u32,
    liquidator: u32,
}

fn staged(seats: usize) -> Staged {
    let mut w = world(seats);
    let maker = funded(&mut w, PLENTY);
    let liquidator = funded(&mut w, PLENTY);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000_000)
        .unwrap();
    Staged {
        w,
        maker,
        liquidator,
    }
}

#[test]
fn a_sound_seat_is_valued_once_where_the_ranges_value_it_once_a_market() {
    let mut s = staged(8);
    let holder = funded(&mut s.w, 100_000);
    for market in 0..MARKETS {
        open(&mut s.w, market, holder, s.maker, 5);
    }
    let risks = s.w.risks();
    let mut valued = Vec::new();
    let outcome = call_metered(
        &mut s.w,
        &risks,
        0,
        s.liquidator,
        asked(holder, 1, 0, 4),
        &mut |work| {
            valued.push(work);
            true
        },
    )
    .unwrap();
    assert_eq!(
        valued,
        [SeatWork::Valued(MARKETS)],
        "one valuation of its three markets"
    );
    assert_eq!(outcome.range.taken, 0);
    assert_eq!(outcome.range.next_start, holder + 1);
    assert!(!outcome.named);
}

#[test]
fn a_seat_under_maintenance_is_taken_over_on_the_market_the_call_acts_on() {
    let mut s = staged(8);
    let long = funded(&mut s.w, 1_100);
    open(&mut s.w, 0, long, s.maker, 10);
    s.w.set_price(0, 850);
    let before = s.w.clone();

    let outcome = call(&mut s.w, 0, s.liquidator, asked(0, 8, 0, 4));

    assert_eq!(outcome.range.taken, 1);
    assert_eq!(outcome.range.lots, 10);
    assert_eq!(outcome.range.stopped, None);
    assert_eq!((outcome.range.next_start, outcome.next_market), (8, 0));
    assert!(!outcome.named);
    assert_eq!(base(&s.w, long, 0), 0);
    assert_eq!(base(&s.w, s.liquidator, 0), 10);
    let mut by_single = before;
    singles(&mut by_single, s.liquidator);
    assert_eq!(s.w.bytes(), by_single.bytes());
}

#[test]
fn the_house_takes_a_bankrupt_seat_first_and_the_keeper_nothing_of_it_in_that_call() {
    let mut s = staged(8);
    let long = funded(&mut s.w, 1_100);
    open(&mut s.w, 0, long, s.maker, 10);
    s.w.set_price(0, 850);
    let insurance = s.w.seat(INSURANCE_SEAT).collateral;
    let risks = s.w.risks();
    let rules = LossRules {
        house: Some(s.maker),
        ..LossRules::default()
    };

    let (outcome, tally) = ruled_call(
        &mut s.w,
        &risks,
        0,
        s.liquidator,
        asked(0, 8, 0, 4),
        &rules,
        &mut |_| true,
    )
    .unwrap();

    assert_eq!(tally.house_lots, 10);
    assert_eq!((outcome.range.lots, outcome.range.paid), (0, 0));
    assert_eq!((base(&s.w, long, 0), base(&s.w, s.maker, 0)), (0, 0));
    assert_eq!(base(&s.w, s.liquidator, 0), 0);
    assert_eq!(s.w.seat(INSURANCE_SEAT).collateral, insurance);
}

#[test]
fn a_seat_due_on_another_market_ends_the_call_with_it_named_and_changes_nothing() {
    let mut s = staged(8);
    let short = funded(&mut s.w, 1_100);
    open(&mut s.w, 2, short, s.maker, -10);
    s.w.set_price(2, 1_150);
    let before = s.w.bytes();

    let named = call(&mut s.w, 0, s.liquidator, asked(0, 8, 0, 4));

    assert!(named.named);
    assert_eq!((named.range.next_start, named.next_market), (short, 2));
    assert_eq!(named.range.taken, 0);
    assert_eq!(named.range.stopped, None);
    assert_eq!(s.w.bytes(), before, "naming a seat takes nothing");

    let taken = call(&mut s.w, 2, s.liquidator, asked(short, 8, 2, 4));
    assert_eq!(taken.range.taken, 1);
    assert!(!taken.named);
    assert_eq!(base(&s.w, short, 2), 0);
    assert_eq!(base(&s.w, s.liquidator, 2), -10);
}

#[test]
fn a_resumed_call_tries_no_market_below_its_cursor_again() {
    let mut s = staged(8);
    let long = funded(&mut s.w, 2_200);
    open(&mut s.w, 0, long, s.maker, 10);
    open(&mut s.w, 1, long, s.maker, 10);
    s.w.set_price(0, 850);
    s.w.set_price(1, 850);

    let first = call(&mut s.w, 0, s.liquidator, asked(long, 1, 0, 1));
    assert_eq!(first.range.taken, 1, "its one takeover, on market 0");
    assert_eq!((first.range.next_start, first.next_market), (long, 1));
    assert!(!first.named, "it stopped at its limit before it looked on");

    let resumed = call(
        &mut s.w,
        0,
        s.liquidator,
        asked(first.range.next_start, 1, first.next_market, 1),
    );
    assert!(
        resumed.named,
        "market 1 is still due, and is not this call's"
    );
    assert_eq!((resumed.range.next_start, resumed.next_market), (long, 1));
    assert_eq!(resumed.range.taken, 0);

    let last = call(&mut s.w, 1, s.liquidator, asked(long, 1, 1, 1));
    assert_eq!(last.range.taken, 1);
    assert_eq!(base(&s.w, long, 0), 0);
    assert_eq!(base(&s.w, long, 1), 0);
}

#[test]
fn a_call_stops_where_its_meter_ends_and_goes_on_from_there() {
    let mut s = staged(10);
    let holders: Vec<u32> = (0..4).map(|_| funded(&mut s.w, 1_100)).collect();
    for holder in &holders {
        open(&mut s.w, 0, *holder, s.maker, 10);
    }
    s.w.set_price(0, 850);
    let risks = s.w.risks();
    let mut left = 3usize;
    let first = call_metered(
        &mut s.w,
        &risks,
        0,
        s.liquidator,
        asked(holders[0], 4, 0, 8),
        &mut |work| {
            if !matches!(work, SeatWork::Valued(_)) {
                return true;
            }
            left = left.saturating_sub(1);
            left > 0
        },
    )
    .unwrap();
    assert_eq!(
        first.range.taken, 1,
        "a valuation and an attempt, then no more"
    );
    assert_eq!(first.range.stopped, None);
    assert_eq!(
        (first.range.next_start, first.next_market),
        (holders[1], 0),
        "the first seat it could not pay for, untouched"
    );

    let rest = call(
        &mut s.w,
        0,
        s.liquidator,
        asked(first.range.next_start, 4, first.next_market, 8),
    );
    assert_eq!(rest.range.taken, 3);
    for holder in &holders {
        assert_eq!(base(&s.w, *holder, 0), 0);
    }
}

#[test]
fn a_takeover_the_liquidator_cannot_carry_stops_the_call_at_that_seat_and_market() {
    let mut s = staged(8);
    let poor = funded(&mut s.w, 50);
    let long = funded(&mut s.w, 1_100);
    open(&mut s.w, 1, long, s.maker, 10);
    s.w.set_price(1, 850);
    let before = s.w.bytes();

    let outcome = call(&mut s.w, 1, poor, asked(0, 8, 0, 4));

    assert_eq!(
        outcome.range.stopped,
        Some(LiquidationStatus::LiquidatorMarginInsufficient)
    );
    assert_eq!((outcome.range.next_start, outcome.next_market), (long, 1));
    assert!(!outcome.named);
    assert_eq!(s.w.bytes(), before);
}

#[test]
fn a_stale_acting_market_ends_the_call_at_its_start() {
    let mut s = staged(8);
    let long = funded(&mut s.w, 1_100);
    open(&mut s.w, 1, long, s.maker, 10);
    s.w.set_price(1, 850);
    s.w.now += 61;
    s.w.set_price(1, 850);
    let before = s.w.bytes();

    let outcome = call(&mut s.w, 0, s.liquidator, asked(3, 5, 2, 4));

    assert_eq!(outcome.range.stopped, Some(LiquidationStatus::StalePrice));
    assert_eq!((outcome.range.next_start, outcome.next_market), (3, 2));
    assert_eq!(s.w.bytes(), before);
}

#[test]
fn a_seat_costs_what_is_read_of_it_and_the_reserved_and_the_liquidators_own_nothing() {
    let mut s = staged(8);
    open(&mut s.w, 0, s.liquidator, s.maker, 10);
    let idle = funded(&mut s.w, 1_000);
    let risks = s.w.risks();
    let mut work = Vec::new();
    let outcome = call_metered(
        &mut s.w,
        &risks,
        0,
        s.liquidator,
        asked(0, 8, 0, 4),
        &mut |each| {
            work.push(each);
            true
        },
    )
    .unwrap();
    assert_eq!(outcome.range.taken, 0);
    assert_eq!((s.maker, s.liquidator, idle), (2, 3, 4));
    assert_eq!(
        work,
        [
            SeatWork::Skipped,
            SeatWork::Skipped,
            SeatWork::Valued(1),
            SeatWork::Skipped,
            SeatWork::Passed,
            SeatWork::Skipped,
            SeatWork::Skipped,
            SeatWork::Skipped,
        ],
        "the fee and insurance seats, the maker, the liquidator, an idle seat, three not open"
    );
}

#[test]
fn zero_takeovers_takes_none_and_keeps_its_place() {
    let mut s = staged(8);
    let long = funded(&mut s.w, 1_100);
    open(&mut s.w, 0, long, s.maker, 10);
    s.w.set_price(0, 850);
    let outcome = call(&mut s.w, 0, s.liquidator, asked(2, 6, 1, 0));
    assert_eq!(outcome.range.taken, 0);
    assert_eq!((outcome.range.next_start, outcome.next_market), (2, 1));
    assert_eq!(base(&s.w, long, 0), 10);
}

/// A long of 50 lots on market 0 and 2 on market 1, whose feed then falls silent for
/// ten minutes while market 0 falls to 880, and the rows with market 1 closed.
fn long_beside_a_closed_market() -> (Staged, u32, Vec<MarketRisk>) {
    let mut s = staged(8);
    let long = funded(&mut s.w, 6_000);
    open(&mut s.w, 0, long, s.maker, 50);
    open(&mut s.w, 1, long, s.maker, 2);
    let silent_since = s.w.markets[1].price.publish_time;
    s.w.now += 600;
    s.w.set_price(0, 880);
    s.w.set_price(2, MARK);
    let mut rows = s.w.risks();
    rows[1].session = SESSION_CLOSED;
    rows[1].session_changed_at = silent_since + 30;
    (s, long, rows)
}

#[test]
fn a_closed_leg_counts_at_its_frozen_mark_whichever_market_the_call_acts_on() {
    let (mut s, long, rows) = long_beside_a_closed_market();

    let named = call_metered(
        &mut s.w,
        &rows,
        2,
        s.liquidator,
        asked(0, 8, 0, 4),
        &mut |_| true,
    )
    .unwrap();
    assert!(named.named);
    assert_eq!(
        (named.range.next_start, named.next_market),
        (long, 0),
        "the open market is named, never the closed one"
    );

    let taken = call_metered(
        &mut s.w,
        &rows,
        0,
        s.liquidator,
        asked(long, 8, 0, 4),
        &mut |_| true,
    )
    .unwrap();
    assert_eq!(taken.range.taken, 1);
    assert!(!taken.named, "the closed market is no candidate");
    assert_eq!(taken.range.next_start, 8);
    assert!(base(&s.w, long, 0) < 50);
    assert_eq!(base(&s.w, long, 1), 2, "the closed leg is left as it was");
}

#[test]
fn a_silent_leg_on_an_open_market_never_shields_the_seat_from_the_sweep() {
    let (mut s, long, mut rows) = long_beside_a_closed_market();
    rows[1].session = SESSION_OPEN;
    let outcome = call_metered(
        &mut s.w,
        &rows,
        0,
        s.liquidator,
        asked(0, 8, 0, 4),
        &mut |_| true,
    )
    .unwrap();
    assert_eq!(outcome.range.taken, 1);
    assert!(!outcome.named, "the silent market is no candidate");
    assert_eq!(base(&s.w, long, 0), 0);
    assert_eq!(base(&s.w, long, 1), 2, "the silent leg is left as it was");
}

/// What a trader holds before the marks move: collateral above its initial margin and a
/// position on each market, zero for none.
#[derive(Clone, Debug)]
struct Holder {
    spare: u64,
    lots: [i64; MARKETS],
}

fn holder() -> impl Strategy<Value = Holder> {
    (0u64..400, prop::array::uniform3(-10i64..=10)).prop_map(|(spare, lots)| Holder { spare, lots })
}

/// The marks after the move, in ticks of ten around 1,000.
fn marks() -> impl Strategy<Value = [u64; MARKETS]> {
    prop::array::uniform3((70u64..=130).prop_map(|ticks| ticks * 10))
}

fn random_world(
    holders: &[Holder],
    marks: [u64; MARKETS],
    insurance: u64,
    keeper: u64,
) -> (World, u32, u32) {
    let mut w = world(holders.len() + 4);
    let maker = funded(&mut w, PLENTY);
    let liquidator = funded(&mut w, keeper);
    if insurance > 0 {
        w.deposit(INSURANCE_SEAT, Asset::Collateral, insurance)
            .unwrap();
    }
    for each in holders {
        let lots: u64 = each.lots.iter().map(|lots| lots.unsigned_abs()).sum();
        let seat = funded(&mut w, lots * MARK / 10 + each.spare + 1);
        for (market, lots) in each.lots.iter().enumerate() {
            if *lots != 0 {
                open(&mut w, market, seat, maker, *lots);
            }
        }
    }
    for (market, mark) in marks.iter().enumerate() {
        w.set_price(market, *mark);
    }
    (w, liquidator, maker)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Whatever the accounts, the marks, the insurance and the keeper's own margin, and
    /// however the pass is cut into calls, it leaves every byte as the single calls do
    /// when sent seat by seat and market by rising id.
    #[test]
    fn an_account_wide_pass_equals_the_single_calls_seat_by_seat(
        holders in prop::collection::vec(holder(), 1..7),
        marks in marks(),
        insurance in prop_oneof![Just(0u64), 0u64..3_000, Just(PLENTY)],
        keeper in prop_oneof![Just(PLENTY), 500u64..20_000],
        count in 1u16..12,
        max_takeovers in 1u8..5,
    ) {
        let (mut by_pass, liquidator, _) = random_world(&holders, marks, insurance, keeper);
        let mut by_singles = by_pass.clone();

        pass(&mut by_pass, liquidator, count, max_takeovers);
        singles(&mut by_singles, liquidator);

        prop_assert!(by_pass.bytes() == by_singles.bytes());
    }

    /// The same under the loss rules: the maker of every position is the house, which
    /// takes a bankrupt position over before the keeper, and the insurance seat pays at
    /// most what the calls before left of one group's room, every market here being in
    /// one group. The pass and the single calls leave every byte alike.
    #[test]
    fn an_account_wide_pass_equals_the_single_calls_under_the_house_and_the_group_room(
        holders in prop::collection::vec(holder(), 1..7),
        marks in marks(),
        insurance in prop_oneof![Just(0u64), 0u64..3_000, Just(PLENTY)],
        room in prop_oneof![Just(None), (0u64..3_000).prop_map(Some), Just(Some(u64::MAX))],
        house_first in any::<bool>(),
        keeper in prop_oneof![Just(PLENTY), 500u64..20_000],
        count in 1u16..12,
        max_takeovers in 1u8..5,
    ) {
        let (mut by_pass, liquidator, maker) = random_world(&holders, marks, insurance, keeper);
        let ruled = Ruled {
            house: house_first.then_some(maker),
            room,
        };
        let mut by_singles = by_pass.clone();

        let (_, spent) = ruled_pass(&mut by_pass, liquidator, count, max_takeovers, &ruled);
        ruled_singles(&mut by_singles, liquidator, &ruled);

        prop_assert!(by_pass.bytes() == by_singles.bytes());
        prop_assert!(spent <= room.unwrap_or(u64::MAX), "the pass spent {} of the group's room", spent);
    }

    /// With a keeper and an insurance seat that never run out, the pass leaves every
    /// target, the fund and every market's record as the ranges sent market by market do.
    #[test]
    fn an_account_wide_pass_equals_the_per_market_ranges_when_nothing_runs_out(
        holders in prop::collection::vec(holder(), 1..7),
        marks in marks(),
        count in 1u16..12,
        max_takeovers in 1u8..5,
    ) {
        let (mut by_pass, liquidator, _) = random_world(&holders, marks, PLENTY, PLENTY);
        let mut by_ranges = by_pass.clone();

        pass(&mut by_pass, liquidator, count, max_takeovers);
        ranges(&mut by_ranges, liquidator);

        for seat in 0..by_pass.seats.len() as u32 {
            if seat == liquidator {
                prop_assert_eq!(by_pass.equity(seat), by_ranges.equity(seat));
                for market in 0..MARKETS {
                    prop_assert_eq!(base(&by_pass, seat, market), base(&by_ranges, seat, market));
                }
                continue;
            }
            let mut passed = *by_pass.seat(seat);
            passed.version = by_ranges.seat(seat).version;
            prop_assert!(passed == *by_ranges.seat(seat), "seat {}", seat);
        }
        for market in 0..MARKETS {
            prop_assert_eq!(
                by_pass.markets[market].params.uncovered_shortfall,
                by_ranges.markets[market].params.uncovered_shortfall
            );
            prop_assert_eq!(
                by_pass.markets[market].book.open_interest,
                by_ranges.markets[market].book.open_interest
            );
        }
    }
}
