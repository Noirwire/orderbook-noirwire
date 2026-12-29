//! RULES 7: the funding index keeps whole atoms per lot and its carry the rest, so no step
//! makes or loses a fraction of an atom. A step's units plus the carry before it equal the
//! index's move in units plus the carry after it; the carry stays under one atom and
//! rounds toward zero; a total cut into parts leaves what the whole leaves; and what the
//! longs pay the short receives, however often each of them settles.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::cell::Cell;

const D: i128 = FUNDING_CARRY_SCALE;
const CARRY_MAX: i32 = 65_535;

/// The index and its carry as one number, in 1/`FUNDING_CARRY_SCALE` of an atom per lot.
fn units(state: (i64, i32)) -> i128 {
    i128::from(state.0) * D + i128::from(state.1)
}

/// The carry left from `total` units is under one atom and rounded toward zero: none, or
/// of the sign of `total`.
fn rounds_toward_zero(carry: i32, total: i128) -> bool {
    i128::from(carry).abs() < D && (carry == 0 || (carry > 0) == (total > 0))
}

/// A perp whose cap, fee and interval are drawn, with a move limit low enough that
/// RULES 12 holds for every draw.
fn market(cap: u16, fee: u16, interval: i64) -> MarketParams {
    let mut params = perp_params(0);
    params.tick = 1;
    params.funding_cap_bps = cap;
    params.taker_fee_bps = fee;
    params.funding_interval = interval;
    params.max_move_bps = 100;
    params.open_interest_cap = MAX_OPEN_INTEREST_CAP;
    assert!(params.check().is_ok(), "{params:?}");
    params
}

fn any_market() -> impl Strategy<Value = MarketParams> {
    let intervals = prop::sample::select(vec![1, 60, 600, 3_600, FUNDING_PERIOD]);
    (1u16..=100, 1u16..=100, intervals).prop_map(|(cap, fee, interval)| market(cap, fee, interval))
}

/// RULES 7 written a second time: one interval's step in carry units before the carry is
/// added, `P * interval * fee / max(V * fee * period, K * OI * cap * interval)` rounded
/// toward zero, clamped to `mark * cap * interval / (10000 * period)`.
fn rules_step(params: &MarketParams, totals: (i64, u64, u64), mark: u64) -> i128 {
    let (premium, size, open_interest) = totals;
    let fee = i128::from(params.taker_fee_bps);
    let cap = i128::from(params.funding_cap_bps);
    let interval = i128::from(params.funding_interval);
    let period = i128::from(FUNDING_PERIOD);
    let depth = (i128::from(size) * fee * period)
        .max(i128::from(open_interest) * FUNDING_FEE_MARGIN * cap * interval);
    let raw = if depth == 0 {
        0
    } else {
        i128::from(premium) * interval * fee * D / depth
    };
    let limit = i128::from(mark) * cap * interval * D / (10_000 * period);
    raw.clamp(-limit, limit)
}

/// One interval of `update_funding` over the totals (premium, size, open interest) at
/// `mark`, from the index and carry `start`.
fn interval_from(
    params: &MarketParams,
    totals: (i64, u64, u64),
    mark: u64,
    start: (i64, i32),
) -> (i64, i32) {
    let (premium, size, open_interest) = totals;
    let mut params = *params;
    let mut book = BookHeader {
        market_id: params.market_id,
        last_funding_time: START - params.funding_interval,
        funding_index: start.0,
        funding_carry: start.1,
        traded_premium: premium,
        traded_size: size,
        open_interest,
        ..bytemuck::Zeroable::zeroed()
    };
    let price = Price {
        price: mark,
        publish_time: START,
        accepted_at: START,
    };
    let mut view = MarketMut {
        params: &mut params,
        book: &mut book,
        bids: &mut [],
        asks: &mut [],
        price: &price,
    };
    let env = Env {
        now: START,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: &[],
        hash: sha,
    };
    let incident: Incident = bytemuck::Zeroable::zeroed();
    assert_eq!(update_funding(&mut view, &incident, &env), Ok(true));
    (book.funding_index, book.funding_carry)
}

/// The accruals one at a time, each a step of its own.
fn one_at_a_time(start: (i64, i32), accruals: &[i128]) -> (i64, i32) {
    accruals.iter().fold(start, |(index, carry), accrual| {
        apply_steps(index, carry, *accrual, 1)
    })
}

/// The accruals summed into groups, a group ending wherever `cuts` says, each group one
/// step.
fn grouped(start: (i64, i32), accruals: &[i128], cuts: &[bool]) -> (i64, i32) {
    let mut sums = vec![0i128];
    for (accrual, cut) in accruals
        .iter()
        .zip(cuts.iter().chain(std::iter::repeat(&false)))
    {
        *sums.last_mut().unwrap() += accrual;
        if *cut {
            sums.push(0);
        }
    }
    one_at_a_time(start, &sums)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// One interval: its step, as RULES 7 gives it, plus the carry before equals the move
    /// of the index in units plus the carry after, and that carry is under one atom and
    /// rounded toward zero, whatever the totals, the mark and the carry it starts from.
    #[test]
    fn an_interval_adds_its_step_to_the_carry_and_moves_the_index_by_the_whole_atoms(
        params in any_market(),
        premium in -1_000_000_000i64..=1_000_000_000,
        size in 0u64..=1_000_000,
        open_interest in 0u64..=1_000_000,
        mark in 1u64..=10_000_000,
        index in -1_000_000_000_000i64..=1_000_000_000_000,
        carry in -CARRY_MAX..=CARRY_MAX,
    ) {
        let totals = (premium, size, open_interest);
        let step = rules_step(&params, totals, mark);
        let after = interval_from(&params, totals, mark, (index, carry));
        let total = step + i128::from(carry);
        prop_assert_eq!(total, D * (i128::from(after.0) - i128::from(index)) + i128::from(after.1));
        prop_assert!(rounds_toward_zero(after.1, total), "carry {} from {}", after.1, total);
    }

    /// `count` steps written at once keep the same identity: their units plus the carry
    /// before equal the index's move in units plus the carry after.
    #[test]
    fn steps_in_closed_form_add_their_units_to_the_carry_and_move_the_index_by_the_whole_atoms(
        index in -1_000_000_000_000i64..=1_000_000_000_000,
        carry in -CARRY_MAX..=CARRY_MAX,
        step in -(1i128 << 40)..=(1i128 << 40),
        count in 0u64..=10_000,
    ) {
        let after = apply_steps(index, carry, step, count);
        let total = step * i128::from(count) + i128::from(carry);
        prop_assert_eq!(total, D * (i128::from(after.0) - i128::from(index)) + i128::from(after.1));
        prop_assert!(rounds_toward_zero(after.1, total), "carry {} from {}", after.1, total);
    }

    /// Steps written in two calls leave exactly the index and carry one call for all of
    /// them leaves, so a settle in between never changes what the steps add up to.
    #[test]
    fn steps_split_over_two_calls_leave_the_index_and_carry_of_one_call(
        index in -1_000_000_000_000i64..=1_000_000_000_000,
        carry in -CARRY_MAX..=CARRY_MAX,
        step in -(1i128 << 40)..=(1i128 << 40),
        first in 0u64..=5_000,
        rest in 0u64..=5_000,
    ) {
        let (middle_index, middle_carry) = apply_steps(index, carry, step, first);
        prop_assert_eq!(
            apply_steps(middle_index, middle_carry, step, rest),
            apply_steps(index, carry, step, first + rest)
        );
    }

    /// Accruals of either sign written one at a time leave the index and carry worth the
    /// start plus their sum, and so does any grouping of them into partial sums. Accruals
    /// of one sign, from a carry of that sign, leave the very same index and carry however
    /// they are grouped.
    #[test]
    fn splitting_an_accrual_into_parts_keeps_its_total(
        index in -1_000_000_000_000i64..=1_000_000_000_000,
        carry in -CARRY_MAX..=CARRY_MAX,
        accruals in prop::collection::vec(-(1i128 << 30)..=(1i128 << 30), 1..24),
        cuts in prop::collection::vec(any::<bool>(), 24),
    ) {
        let start = (index, carry);
        let sum: i128 = accruals.iter().sum();
        let worth = units(start) + sum;
        prop_assert_eq!(units(one_at_a_time(start, &accruals)), worth);
        prop_assert_eq!(units(grouped(start, &accruals, &cuts)), worth);
        prop_assert_eq!(units(one_at_a_time(start, &[sum])), worth);

        for sign in [1i128, -1] {
            let start = (index, (carry.abs() * sign as i32));
            let parts: Vec<i128> = accruals.iter().map(|accrual| accrual.abs() * sign).collect();
            let whole = one_at_a_time(start, &[parts.iter().sum()]);
            prop_assert_eq!(one_at_a_time(start, &parts), whole);
            prop_assert_eq!(grouped(start, &parts, &cuts), whole);
        }
    }
}

const HOUR: i64 = 3_600;
const FUNDING_MARK: u64 = 100_000;

/// A perp funded hourly at a mark of `FUNDING_MARK`, whose price never grows too old,
/// where seats 0 and 1 bought `longs` lots from seat 2 at the mark.
fn holders(longs: (u64, u64)) -> (World, [u32; 3]) {
    let mut params = perp_params(0);
    params.funding_interval = HOUR;
    params.max_price_age = 1 << 40;
    let (mut w, m) = perp_world(params);
    w.set_price(m, FUNDING_MARK);
    let seats = [0, 1, 2].map(|_| funded(&mut w, 1 << 40));
    buy_from(&mut w, m, seats[0], seats[2], FUNDING_MARK, longs.0);
    buy_from(&mut w, m, seats[1], seats[2], FUNDING_MARK, longs.1);
    (w, seats)
}

/// One funding interval over the totals `premium` and `size`.
fn funding_interval(w: &mut World, premium: i64, size: u64) {
    w.markets[0].book.traded_premium = premium;
    w.markets[0].book.traded_size = size;
    w.now += HOUR;
    w.set_price(0, FUNDING_MARK);
    assert_eq!(w.fund(0), Ok(true));
}

/// Settles every position of `seat` into its quote, by withdrawing one atom.
fn settle(w: &mut World, seat: u32) {
    w.withdraw(seat, Asset::Collateral, 1).unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Interval { premium: i64, size: u64 },
    Settle(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        2 => (-60_000i64..=60_000, 0u64..=2_000)
            .prop_map(|(premium, size)| Step::Interval { premium, size }),
        1 => (0usize..3).prop_map(Step::Settle),
    ]
}

/// Two longs and the short they bought from, the index moved by real intervals that
/// carry fractions of an atom, and each seat settled whenever the run says. Every seat
/// pays exactly its base times the index's move, whatever its schedule; a seat settled at
/// every chance pays what one settled once at the end pays; and what the longs pay is
/// what the short receives.
#[test]
fn what_the_longs_pay_the_short_receives_however_often_each_settles() {
    let case = ((1u64..=40, 1u64..=40), prop::collection::vec(step(), 1..40));
    let moved_runs = Cell::new(0u32);
    let config = Config {
        cases: 128,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[11; 32]);
    TestRunner::new_with_rng(config, rng)
        .run(&case, |(longs, steps)| {
            let (mut settled, seats) = holders(longs);
            let mut untouched = settled.clone();
            let start = seats.map(|seat| i128::from(settled.slot(seat, 0).quote));
            let start_index = settled.markets[0].book.funding_index;
            for step in &steps {
                match *step {
                    Step::Interval { premium, size } => {
                        funding_interval(&mut settled, premium, size);
                        funding_interval(&mut untouched, premium, size);
                    }
                    Step::Settle(at) => settle(&mut settled, seats[at]),
                }
            }
            let book = settled.markets[0].book;
            prop_assert_eq!(
                (book.funding_index, book.funding_carry),
                (
                    untouched.markets[0].book.funding_index,
                    untouched.markets[0].book.funding_carry
                ),
                "settling moves neither the index nor its carry"
            );
            let moved = i128::from(book.funding_index) - i128::from(start_index);
            for w in [&mut settled, &mut untouched] {
                for seat in seats {
                    settle(w, seat);
                }
            }
            let paid = |w: &World| -> [i128; 3] {
                let mut paid = [0; 3];
                for (at, seat) in seats.iter().enumerate() {
                    paid[at] = start[at] - i128::from(w.slot(*seat, 0).quote);
                }
                paid
            };
            let by_settled = paid(&settled);
            prop_assert_eq!(by_settled, paid(&untouched));
            let bases = [
                i128::from(longs.0),
                i128::from(longs.1),
                -i128::from(longs.0 + longs.1),
            ];
            for (paid, base) in by_settled.iter().zip(bases) {
                prop_assert_eq!(*paid, base * moved);
            }
            prop_assert_eq!(by_settled.iter().sum::<i128>(), 0);
            moved_runs.set(moved_runs.get() + u32::from(moved != 0));
            Ok(())
        })
        .unwrap();
    assert!(
        moved_runs.get() > 64,
        "only {} runs moved the index",
        moved_runs.get()
    );
}
