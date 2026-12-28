//! The shared budget's fill rule against the Lean model of it. The model is an executable
//! that reads one query per line from stdin and answers each with one line (protocol at
//! the top of `lean/SharedFillMain.lean`): `interval` is `max_fill_interval`, `passes` is
//! `shared_fill_passes` and `clip` is `shared_clip`, each on the same nine numbers of a
//! `SharedFillState`.
//!
//! The states are drawn so no product of the engine's leaves an `i128` (marks, prices and
//! lots below 2^40, equity and the other requirement below 2^90), so the engine never
//! refuses and every answer must equal the model's. Half of the states have their equity
//! set within a few atoms of the line where a chosen fill size stops passing, so the
//! interval's ends and the clip land on the edge `interval_exact`, `clip_passes` and
//! `clip_max` are about. The test is ignored so a plain `cargo test` needs no Lean;
//! `make lean` builds the model and runs it with `NOIRWIRE_LEAN_SHARED_FILL` set to the
//! executable.

mod common;

use common::lean::{lean_config, model_binary, LeanProcess};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_SHARED_FILL";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_shared_fill.txt";
const CASES: u32 = 6_000;
const BPS: i128 = 10_000;
const WIDE: u64 = 1 << 40;
const WIDE_BASE: i64 = 1 << 40;

#[derive(Clone, Debug)]
enum Query {
    Interval(SharedFillState, u64),
    Passes(SharedFillState, u64),
    Clip(SharedFillState, u64, u64, u64),
}

fn side_word(side: Side) -> &'static str {
    match side {
        Side::Bid => "bid",
        Side::Ask => "ask",
    }
}

fn state_words(s: &SharedFillState) -> String {
    format!(
        "{} {} {} {} {} {} {} {} {}",
        s.equity,
        s.other_requirement_times_bps,
        s.base,
        s.locked_bids,
        s.locked_asks,
        s.mark,
        s.price,
        side_word(s.side),
        s.im_bps
    )
}

impl Query {
    fn line(&self) -> String {
        match self {
            Query::Interval(s, want) => format!("interval {} {want}", state_words(s)),
            Query::Passes(s, lots) => format!("passes {} {lots}", state_words(s)),
            Query::Clip(s, maker, taker, step) => {
                format!("clip {} {maker} {taker} {step}", state_words(s))
            }
        }
    }

    fn engine(&self) -> String {
        match self {
            Query::Interval(s, want) => match max_fill_interval(s, *want) {
                Ok(FillInterval::Empty) => "interval empty".to_string(),
                Ok(FillInterval::Lots { lo, hi }) => format!("interval {lo} {hi}"),
                Err(error) => format!("engine error {error:?}"),
            },
            Query::Passes(s, lots) => match shared_fill_passes(s, *lots) {
                Ok(passes) => format!("passes {passes}"),
                Err(error) => format!("engine error {error:?}"),
            },
            Query::Clip(s, maker, taker, step) => match shared_clip(s, *maker, *taker, *step) {
                Ok(lots) => format!("clip {lots}"),
                Err(error) => format!("engine error {error:?}"),
            },
        }
    }
}

fn sigma(side: Side) -> i128 {
    match side {
        Side::Bid => 1,
        Side::Ask => -1,
    }
}

/// The equity at which a fill of `n` lots leaves the maker exactly meeting initial margin:
/// the smallest `E0` with `10,000 * (E0 + gain) >= R + worst * mark * im`.
fn threshold_equity(s: &SharedFillState, n: u64) -> i128 {
    let filled = sigma(s.side) * i128::from(n);
    let gain = filled * (i128::from(s.mark) - i128::from(s.price));
    let base = i128::from(s.base) + filled;
    let worst = (base + i128::from(s.locked_bids))
        .max(i128::from(s.locked_asks) - base)
        .max(0);
    let required =
        s.other_requirement_times_bps + worst * i128::from(s.mark) * i128::from(s.im_bps);
    required.div_euclid(BPS) + i128::from(required.rem_euclid(BPS) != 0) - gain
}

fn small_or_wide(small: u64) -> BoxedStrategy<u64> {
    prop_oneof![
        5 => 0..=small,
        1 => prop::sample::select(vec![0, 1, 2, WIDE - 1, WIDE]),
        1 => 0..=WIDE,
    ]
    .boxed()
}

fn any_state() -> impl Strategy<Value = SharedFillState> {
    let side = prop_oneof![Just(Side::Bid), Just(Side::Ask)];
    let mark = prop_oneof![5 => 1..=2_000u64, 1 => Just(0u64), 1 => 0..=WIDE];
    let im = prop_oneof![
        4 => 1..=5_000u16,
        1 => prop::sample::select(vec![0u16, 1, 10_000, u16::MAX]),
    ];
    let base = prop_oneof![
        5 => -50..=50i64,
        1 => -WIDE_BASE..=WIDE_BASE,
    ];
    let money = prop_oneof![
        4 => -1_000_000i128..=10_000_000,
        1 => -(1i128 << 90)..=(1i128 << 90),
        1 => prop::sample::select(vec![0i128, 1, -1]),
    ];
    (
        (money.clone(), money, base),
        (small_or_wide(40), small_or_wide(40)),
        (mark, 0..=2_000u64, side, im),
    )
        .prop_map(
            |((equity, other, base), (locked_bids, locked_asks), (mark, price, side, im))| {
                SharedFillState {
                    equity,
                    other_requirement_times_bps: other.abs(),
                    base,
                    locked_bids,
                    locked_asks,
                    mark,
                    price,
                    side,
                    im_bps: im,
                }
            },
        )
}

/// A state whose equity sits `delta` atoms from where a fill of `n` lots stops passing.
fn edge_state() -> impl Strategy<Value = SharedFillState> {
    (any_state(), 0..=60u64, -2..=2i128).prop_map(|(mut s, n, delta)| {
        s.equity = threshold_equity(&s, n) + delta;
        s
    })
}

fn size() -> impl Strategy<Value = u64> {
    prop_oneof![
        6 => 0..=80u64,
        1 => prop::sample::select(vec![0u64, 1, u64::MAX, WIDE]),
        1 => any::<u64>(),
    ]
}

fn any_query() -> impl Strategy<Value = Query> {
    let state = prop_oneof![1 => any_state(), 1 => edge_state()];
    (state, size(), size(), size(), 0..3u8).prop_map(|(s, a, b, c, which)| match which {
        0 => Query::Interval(s, a),
        1 => Query::Passes(s, a),
        _ => Query::Clip(s, a, b, c),
    })
}

/// A state from its money `(equity, other requirement)`, its position `(base, locked
/// bids, locked asks)` and its prices `(mark, price)`.
fn state(
    money: (i128, i128),
    position: (i64, u64, u64),
    prices: (u64, u64),
    side: Side,
    im_bps: u16,
) -> SharedFillState {
    SharedFillState {
        equity: money.0,
        other_requirement_times_bps: money.1,
        base: position.0,
        locked_bids: position.1,
        locked_asks: position.2,
        mark: prices.0,
        price: prices.1,
        side,
        im_bps,
    }
}

/// Named states for the edges the model's theorems single out.
fn vectors() -> Vec<(&'static str, Query)> {
    let flat = (0, 0, 0);
    let flat_bid = state((1_000, 0), flat, (100, 100), Side::Bid, 1_000);
    let deep_loss = state((10, 0), flat, (100, 200), Side::Bid, 1_000);
    let line = threshold_equity(&flat_bid, 7);
    let exact = state((line, 0), flat, (100, 100), Side::Bid, 1_000);
    let one_short = state((line - 1, 0), flat, (100, 100), Side::Bid, 1_000);
    let short_seller = state((500, 0), (30, 0, 0), (100, 90), Side::Ask, 2_000);
    let locked = state((5_000, 40_000), (-5, 20, 7), (50, 55), Side::Ask, 500);
    let zero_margin = state((0, 0), flat, (0, 0), Side::Bid, 0);
    let underwater = state((-1, 0), flat, (100, 100), Side::Bid, 1_000);
    let above_mark = state((0, 0), flat, (100, 99), Side::Bid, 0);
    vec![
        ("want zero is empty", Query::Interval(flat_bid, 0)),
        ("flat bid interval", Query::Interval(flat_bid, 1_000)),
        (
            "a fill at a loss passes nothing",
            Query::Interval(deep_loss, 50),
        ),
        ("exactly at the line passes", Query::Passes(exact, 7)),
        ("one atom short fails", Query::Passes(one_short, 7)),
        ("clip lands on the line", Query::Clip(exact, 50, 30, 20)),
        ("clip one atom short", Query::Clip(one_short, 50, 30, 20)),
        ("clip by the step", Query::Clip(flat_bid, 1_000, 1_000, 3)),
        ("clip by the maker", Query::Clip(flat_bid, 2, 1_000, 1_000)),
        (
            "clip of zero wanted",
            Query::Clip(flat_bid, 0, 1_000, 1_000),
        ),
        (
            "a short reduced by an ask",
            Query::Interval(short_seller, 100),
        ),
        ("locked lots on both sides", Query::Interval(locked, 1_000)),
        ("passes zero lots", Query::Passes(locked, 0)),
        ("no margin at all", Query::Clip(zero_margin, 9, 9, 9)),
        ("negative equity", Query::Interval(underwater, 10)),
        (
            "a fill below the mark gains",
            Query::Clip(above_mark, u64::MAX, u64::MAX, u64::MAX),
        ),
    ]
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<String, String> {
        self.send_line(line)?;
        self.read_line()
    }
}

fn compare(model: &mut LeanProcess, query: &Query) -> Result<(), String> {
    let line = query.line();
    let reply = model.ask(&line)?;
    let ours = query.engine();
    if ours == reply {
        Ok(())
    } else {
        Err(format!("{line}: engine {ours:?}, model {reply:?}"))
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_shared_fill_rule_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "shared fill");
    let mut model = LeanProcess::start(&binary).unwrap();
    for (name, query) in vectors() {
        compare(&mut model, &query).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_shared_fill_rule_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "shared fill");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    let model = std::cell::RefCell::new(LeanProcess::start(&binary).unwrap());
    TestRunner::new(config)
        .run(&any_query(), |query| {
            compare(&mut model.borrow_mut(), &query).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}
