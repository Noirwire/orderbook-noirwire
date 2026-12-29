//! Funding settlement, the liquidation size and the liquidation penalty against the Lean
//! model of them (`lean/NoirWire/Perp.lean`). The model is an executable that reads one
//! query per line from stdin and answers each with one line (protocol at the top of
//! `lean/PerpMain.lean`).
//!
//! The engine side is a whole `World`: positions are opened by trades, funding indexes and
//! marks are moved as a test may move them, and the engine is asked only through its public
//! calls. A withdrawal of one atom settles every position the seat holds (`settle_slot`),
//! whose stored quote and checkpoint are read back and must be the model's `settle`; a
//! slot the engine cannot settle within `i64` must be one whose settled quote the model
//! puts outside it. Once every seat has settled, the quotes on a market must sum to the
//! model's total claim, which `funding_zero_sum` says no move of the index changes. A
//! liquidation (`liquidate`) reports the lots it took and its price, whose distance from the
//! mark is the penalty per lot: the lots must be `liquidationSize` and the penalty
//! `penaltyPerLot` of the target's counted equity shared over its whole position, both read
//! from the seat as the engine holds it just before the call, a leg whose mark is stale
//! counted at its edge across `MIN_GAP_BPS`. A target the model cannot liquidate must be one
//! the engine refuses as not liquidatable.
//!
//! Not covered: the funding index update, settling through any call but a withdrawal, the
//! liquidation price's worst-price check, the target's resting orders, the insurance split
//! and the payment of a shortfall, a liquidation under a group's insurance room, and a
//! wound-down or settling leg.
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_PERP` set to the executable.

mod common;

use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::cell::RefCell;

const VARIABLE: &str = "NOIRWIRE_LEAN_PERP";
const FUNDING_REGRESSIONS: &str = "proptest-regressions/lean_perp_funding.txt";
const LIQUIDATION_REGRESSIONS: &str = "proptest-regressions/lean_perp_liquidation.txt";
const CASES: u32 = 400;
const TRADERS: usize = 4;
const RICH: u64 = 1_000_000_000_000;
const TICK: u64 = 10;

/// Settlements the model and the engine agree on, ones the engine refused because a settled
/// quote leaves `i64` and the model says so, ones refused for margin after funding ate the
/// equity, markets whose settled quotes summed to the model's total claim, liquidations
/// sized by the restoring lots, by the request, by the whole position and by the minimum-size
/// rule, penalties in full, capped by equity and nothing, targets the model and the engine
/// both find healthy, and liquidations beside a leg whose mark is stale.
static REACHED: ClassCounts<14> = ClassCounts::new();
const SETTLED: usize = 0;
const SETTLE_OVERFLOW: usize = 1;
const SETTLE_MARGIN: usize = 2;
const ZERO_SUM: usize = 3;
const SIZE_RESTORES: usize = 4;
const SIZE_REQUESTED: usize = 5;
const SIZE_WHOLE: usize = 6;
const SIZE_NO_DUST: usize = 7;
const PENALTY_FULL: usize = 8;
const PENALTY_CAPPED: usize = 9;
const PENALTY_NONE: usize = 10;
const HEALTHY: usize = 11;
const BESIDE_STALE: usize = 12;
const SECOND_CALL: usize = 13;

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<Vec<String>, String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("the model did not read {line:?}"));
        }
        Ok(reply.split(' ').skip(1).map(str::to_string).collect())
    }
}

fn number(words: &[String], at: usize) -> Result<i128, String> {
    words
        .get(at)
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| format!("the model's answer {words:?} has no number at {at}"))
}

/// A perp with no fee and no funding rate of its own, so every figure is position and
/// funding arithmetic the test sets.
fn quiet_perp(id: u8) -> MarketParams {
    MarketParams {
        taker_fee_bps: 0,
        funding_cap_bps: 0,
        ..perp_params(id)
    }
}

/// `buyer` takes `lots` from `seller` at `price`; false when the engine refused either
/// order. Nothing is left resting either way.
fn trade(w: &mut World, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) -> bool {
    let rested = w.place(m, seller, limit(Side::Ask, price, lots)).is_ok();
    let filled = rested
        && w.place(m, buyer, ioc(Side::Bid, price, lots))
            .is_ok_and(|outcome| outcome.filled == lots);
    w.cancel_all(m, seller, 8).unwrap();
    filled
}

/// The markets on which `seat` holds lots, with its slot there.
fn held(w: &World, seat: u32) -> Vec<(usize, PerpSlot)> {
    (0..w.markets.len())
        .map(|m| (m, w.slot(seat, m)))
        .filter(|(_, slot)| slot.base != 0)
        .collect()
}

#[derive(Clone, Debug)]
enum FundingStep {
    Trade {
        market: usize,
        buyer: usize,
        seller: usize,
        lots: u64,
        ticks: i64,
    },
    Index {
        market: usize,
        index: i64,
    },
    Settle {
        seat: usize,
    },
}

#[derive(Clone, Debug)]
struct FundingCase {
    markets: usize,
    steps: Vec<FundingStep>,
}

fn any_index() -> impl Strategy<Value = i64> {
    prop_oneof![
        6 => -5_000i64..=5_000,
        2 => -(1i64 << 40)..=(1i64 << 40),
        1 => prop::sample::select(vec![
            i64::MAX,
            i64::MIN,
            i64::MAX / 3,
            i64::MIN / 3,
            1 << 62,
            -(1 << 62),
        ]),
    ]
}

fn any_funding_case() -> impl Strategy<Value = FundingCase> {
    (1..=2usize).prop_flat_map(|markets| {
        let pair = (0..TRADERS, 1..TRADERS).prop_map(|(a, d)| (a, (a + d) % TRADERS));
        let step = prop_oneof![
            4 => (0..markets, pair, 1..=40u64, -3i64..=3).prop_map(
                |(market, (buyer, seller), lots, ticks)| FundingStep::Trade {
                    market,
                    buyer,
                    seller,
                    lots,
                    ticks,
                }
            ),
            3 => (0..markets, any_index())
                .prop_map(|(market, index)| FundingStep::Index { market, index }),
            3 => (0..TRADERS).prop_map(|seat| FundingStep::Settle { seat }),
        ];
        prop::collection::vec(step, 1..=24).prop_map(move |steps| FundingCase { markets, steps })
    })
}

/// Settles `seat` by a withdrawal of one atom and holds what became of each of its slots to
/// the model, adding the class of the outcome to `reached`. `Ok(true)` when the engine
/// settled it.
fn settle_seat(
    model: &mut LeanProcess,
    w: &mut World,
    seat: u32,
    reached: &mut Vec<usize>,
) -> Result<bool, String> {
    let before = held(w, seat);
    let mut answers = Vec::new();
    for (m, slot) in &before {
        let index = w.markets[*m].book.funding_index;
        let line = format!(
            "settle {} {} {} {index}",
            slot.base, slot.quote, slot.funding_checkpoint
        );
        let words = model.ask(&line)?;
        let (quote, checkpoint) = (number(&words, 0)?, number(&words, 1)?);
        if number(&words, 2)? != number(&words, 3)? {
            return Err(format!("{line}: the model's claim moved: {words:?}"));
        }
        answers.push((*m, quote, checkpoint));
    }
    let fits = answers
        .iter()
        .all(|(_, quote, _)| i64::try_from(*quote).is_ok());
    let untouched: Vec<(usize, PerpSlot)> = (0..w.markets.len())
        .map(|m| (m, w.slot(seat, m)))
        .filter(|(_, slot)| slot.base == 0)
        .collect();
    match w.withdraw(seat, Asset::Collateral, 1) {
        Ok(()) => {
            if !fits {
                return Err(format!(
                    "seat {seat}: the engine settled {before:?} though the model puts a quote past i64: {answers:?}"
                ));
            }
            for (m, quote, checkpoint) in answers {
                let slot = w.slot(seat, m);
                let got = (i128::from(slot.quote), i128::from(slot.funding_checkpoint));
                if got != (quote, checkpoint) {
                    return Err(format!(
                        "seat {seat} market {m}: the engine settled to {got:?}, the model to {:?}",
                        (quote, checkpoint)
                    ));
                }
            }
            for (m, slot) in untouched {
                if w.slot(seat, m) != slot {
                    return Err(format!("seat {seat} market {m}: a flat slot changed"));
                }
            }
            reached.push(SETTLED);
            Ok(true)
        }
        Err(EngineError::MathOverflow) if !fits => {
            reached.push(SETTLE_OVERFLOW);
            Ok(false)
        }
        Err(EngineError::InsufficientMargin) if fits => {
            reached.push(SETTLE_MARGIN);
            Ok(false)
        }
        Err(error) => Err(format!(
            "seat {seat}: the engine refused {error:?}; the model's settled slots {answers:?}"
        )),
    }
}

/// Runs a funding case and returns the classes of what it reached.
fn run_funding_case(model: &mut LeanProcess, case: &FundingCase) -> Result<Vec<usize>, String> {
    let mut w = World::new(8, 8);
    for id in 0..case.markets {
        w.add_market(quiet_perp(id as u8));
    }
    let seats: Vec<u32> = (0..TRADERS)
        .map(|_| funded(&mut w, 1_000_000_000))
        .collect();
    let mut reached = Vec::new();
    for (at, step) in case.steps.iter().enumerate() {
        match *step {
            FundingStep::Trade {
                market,
                buyer,
                seller,
                lots,
                ticks,
            } => {
                let price = MARK.saturating_add_signed(ticks * TICK as i64);
                trade(&mut w, market, seats[buyer], seats[seller], price, lots);
            }
            FundingStep::Index { market, index } => {
                w.set_funding_index(market, index);
            }
            FundingStep::Settle { seat } => {
                settle_seat(model, &mut w, seats[seat], &mut reached)
                    .map_err(|why| format!("step {at}: {why}"))?;
            }
        }
    }
    zero_sum(model, &mut w, &seats, &mut reached)?;
    Ok(reached)
}

/// Settles every seat and holds each market's sum of settled quotes to the model's total
/// claim at the market's index and at index zero, which must be equal.
fn zero_sum(
    model: &mut LeanProcess,
    w: &mut World,
    seats: &[u32],
    reached: &mut Vec<usize>,
) -> Result<(), String> {
    let markets = w.markets.len();
    let slots: Vec<Vec<PerpSlot>> = (0..markets)
        .map(|m| seats.iter().map(|seat| w.slot(*seat, m)).collect())
        .collect();
    for seat in seats {
        if !settle_seat(model, w, *seat, reached)? {
            return Ok(());
        }
    }
    for (m, slots) in slots.iter().enumerate() {
        let listed: Vec<String> = slots
            .iter()
            .map(|s| format!("{} {} {}", s.base, s.quote, s.funding_checkpoint))
            .collect();
        let index = w.markets[m].book.funding_index;
        let at = |index: i64| format!("claims {index} {} {}", slots.len(), listed.join(" "));
        let now = model.ask(&at(index))?;
        let origin = model.ask(&at(0))?;
        if number(&now, 1)? != 0 || number(&now, 0)? != number(&origin, 0)? {
            return Err(format!(
                "market {m}: the model's total claim moved with the index: {now:?} {origin:?}"
            ));
        }
        let settled: i128 = seats
            .iter()
            .map(|seat| i128::from(w.slot(*seat, m).quote))
            .sum();
        if settled != number(&now, 0)? {
            return Err(format!(
                "market {m}: the settled quotes sum to {settled}, the model's total claim is {now:?}"
            ));
        }
        reached.push(ZERO_SUM);
    }
    Ok(())
}

/// One market of a liquidation case: the target's position on it, opened at `ticks` from
/// the mark, the funding index set after, the mark it is valued at, and its settings.
#[derive(Clone, Debug)]
struct Leg {
    lots: i64,
    ticks: i64,
    index: i64,
    mark: u64,
    stale: bool,
    mm_bps: u16,
    buffer_bps: u16,
    penalty_bps: u16,
    min_size: u64,
}

#[derive(Clone, Debug)]
struct LiquidationCase {
    collateral: u64,
    legs: Vec<Leg>,
    target: usize,
    requests: Vec<u64>,
}

/// A leg whose mark moves `moved` ticks from the starting mark, against the position
/// three times in four.
fn any_leg() -> impl Strategy<Value = Leg> {
    (
        (1..=60i64, any::<bool>()).prop_map(|(lots, short)| if short { -lots } else { lots }),
        -4i64..=4,
        prop_oneof![3 => -20i64..=20, 1 => -300i64..=300],
        (
            prop_oneof![3 => 0i64..=15, 1 => 0i64..=50],
            prop::bool::weighted(0.75),
        ),
        prop::bool::weighted(0.25),
        prop::sample::select(vec![200u16, 300, 500, 800]),
        0u16..=300,
        prop_oneof![Just(0u16), 1u16..=400],
        1u64..=4,
    )
        .prop_map(
            |(
                lots,
                ticks,
                index,
                (moved, against),
                stale,
                mm_bps,
                buffer_bps,
                penalty_bps,
                min_size,
            )| {
                let toward = if (lots > 0) == against { -moved } else { moved };
                Leg {
                    lots,
                    ticks,
                    index,
                    mark: MARK.saturating_add_signed(toward * TICK as i64),
                    stale,
                    mm_bps,
                    buffer_bps,
                    penalty_bps,
                    min_size,
                }
            },
        )
}

/// A case whose collateral is `collateral_bps` of the notional the target opens at the
/// starting mark, so most marks leave it near its margin.
fn any_liquidation_case() -> impl Strategy<Value = LiquidationCase> {
    (
        prop_oneof![3 => 400u64..=2_000, 1 => 2_000u64..=5_000],
        prop::collection::vec(any_leg(), 1..=3),
        0..3usize,
        prop::collection::vec(prop_oneof![4 => 1u64..=80, 1 => Just(u64::MAX)], 1..=2),
    )
        .prop_map(|(collateral_bps, legs, target, requests)| {
            let lots: u64 = legs.iter().map(|leg| leg.lots.unsigned_abs()).sum();
            LiquidationCase {
                collateral: (lots * MARK * collateral_bps / 10_000).max(1),
                legs,
                target,
                requests,
            }
        })
}

/// The model's query for liquidating `target` on `m`, from the seat as the engine holds it.
fn liquidation_query(w: &World, target: u32, m: usize, requested: u64) -> String {
    let params = &w.markets[m].params;
    let risks = w.risks();
    let rows = held(w, target);
    let mut line = format!(
        "liquidate {} {m} {} {} {requested} {} {}",
        w.collateral(target),
        params.liq_buffer_bps,
        params.liq_penalty_bps,
        params.min_size,
        rows.len()
    );
    for (market, slot) in rows {
        let state = &w.markets[market];
        let usable = risks[market].usable_mark(w.now).is_some();
        line.push_str(&format!(
            " {market} {} {} {} {} {} {} {} {} {} {} {MIN_GAP_BPS}",
            slot.base,
            slot.quote,
            slot.funding_checkpoint,
            slot.open_bid_lots,
            slot.open_ask_lots,
            state.price.price,
            state.params.im_bps,
            state.params.mm_bps,
            state.book.funding_index,
            u8::from(usable),
        ));
    }
    line
}

/// A world in which the target holds the case's legs, with the liquidator beside it.
fn liquidation_world(case: &LiquidationCase) -> (World, u32, u32) {
    let mut w = World::new(8, 8);
    for (id, leg) in case.legs.iter().enumerate() {
        let params = MarketParams {
            mm_bps: leg.mm_bps,
            im_bps: 2 * leg.mm_bps,
            band_bps: leg.mm_bps,
            max_move_bps: 0,
            liq_buffer_bps: leg.buffer_bps,
            liq_penalty_bps: leg.penalty_bps.min(leg.mm_bps - 1),
            min_size: leg.min_size,
            ..quiet_perp(id as u8)
        };
        assert!(params.check().is_ok(), "{params:?}");
        w.add_market(params);
    }
    let target = funded(&mut w, case.collateral);
    let counterparty = funded(&mut w, RICH);
    let liquidator = funded(&mut w, RICH);
    for (m, leg) in case.legs.iter().enumerate() {
        let price = MARK.saturating_add_signed(leg.ticks * TICK as i64);
        let lots = leg.lots.unsigned_abs();
        if leg.lots > 0 {
            trade(&mut w, m, target, counterparty, price, lots);
        } else {
            trade(&mut w, m, counterparty, target, price, lots);
        }
    }
    for (m, leg) in case.legs.iter().enumerate() {
        w.set_funding_index(m, leg.index);
        w.set_price(m, leg.mark);
    }
    (w, target, liquidator)
}

/// The class of a liquidation of `size` lots of a position of `position`, asked for
/// `requested`, when `restores` lots restore the target's margin (`None`: no number does).
fn size_class(size: i128, position: i128, requested: i128, restores: Option<i128>) -> usize {
    let chosen = position.min(requested).min(restores.unwrap_or(position));
    if size == position && chosen < position {
        SIZE_NO_DUST
    } else if size == position {
        SIZE_WHOLE
    } else if Some(size) == restores && size < requested {
        SIZE_RESTORES
    } else {
        SIZE_REQUESTED
    }
}

/// Runs a liquidation case and returns the classes of what it reached.
fn run_liquidation_case(
    model: &mut LeanProcess,
    case: &LiquidationCase,
) -> Result<Vec<usize>, String> {
    let (mut w, target, liquidator) = liquidation_world(case);
    let mut reached = Vec::new();
    let positions = held(&w, target);
    if positions.is_empty() {
        return Ok(reached);
    }
    let m = positions[case.target % positions.len()].0;
    for (other, leg) in case.legs.iter().enumerate() {
        if leg.stale && other != m {
            let max_age = w.markets[other].params.max_price_age;
            w.markets[other].price.publish_time = w.now - max_age - 1;
        }
    }
    let stale_beside = (0..w.markets.len()).any(|other| {
        w.risks()[other].usable_mark(w.now).is_none() && w.slot(target, other).base != 0
    });
    for (call, requested) in case.requests.iter().enumerate() {
        let position = w.slot(target, m).base.unsigned_abs();
        if position == 0 {
            break;
        }
        let line = liquidation_query(&w, target, m, *requested);
        let words = model.ask(&line)?;
        let disagree = |detail: String| format!("{detail}\nquery: {line}\nmodel: {words:?}");
        let liquidatable = number(&words, 0)? == 1;
        let restore = words.get(1).cloned().unwrap_or_default();
        let (size, per_lot, full) = (number(&words, 2)?, number(&words, 3)?, number(&words, 4)?);
        let mark = w.markets[m].price.price;
        let outcome = w
            .liquidate(m, liquidator, target, *requested)
            .map_err(|error| disagree(format!("the engine refused with {error:?}")))?;
        match outcome.status {
            LiquidationStatus::Liquidated if liquidatable => {
                let charged = i128::from(mark.abs_diff(outcome.price));
                if (i128::from(outcome.liquidated), charged) != (size, per_lot) {
                    return Err(disagree(format!(
                        "the engine took {} lots at a penalty of {charged} a lot, the model {size} at {per_lot}",
                        outcome.liquidated
                    )));
                }
                let restores = restore.parse::<i128>().ok();
                reached.push(size_class(
                    size,
                    i128::from(position),
                    i128::from(*requested),
                    restores,
                ));
                reached.push(match per_lot {
                    0 if full > 0 => PENALTY_NONE,
                    _ if per_lot == full => PENALTY_FULL,
                    _ => PENALTY_CAPPED,
                });
                if stale_beside {
                    reached.push(BESIDE_STALE);
                }
                if call > 0 {
                    reached.push(SECOND_CALL);
                }
            }
            LiquidationStatus::NotLiquidatable if !liquidatable => {
                reached.push(HEALTHY);
                break;
            }
            status => {
                return Err(disagree(format!(
                    "the engine answered {status:?}, the model liquidatable {liquidatable}"
                )));
            }
        }
    }
    Ok(reached)
}

fn leg(lots: i64, mark: u64, settings: (u16, u16, u16, u64)) -> Leg {
    let (mm_bps, buffer_bps, penalty_bps, min_size) = settings;
    Leg {
        lots,
        ticks: 0,
        index: 0,
        mark,
        stale: false,
        mm_bps,
        buffer_bps,
        penalty_bps,
        min_size,
    }
}

/// Named cases for the edges the theorems single out. A long of 100 lots bought at 1,000
/// with 10,500 of collateral, marked 920 at 5% maintenance, 2% buffer and 0.5% penalty, is
/// 3,940 short of maintenance plus the buffer; each lot taken frees 59.4 net of its
/// penalty of 5, so 67 lots restore it.
fn vectors() -> Vec<(&'static str, LiquidationCase, usize)> {
    let case = |collateral: u64, legs: Vec<Leg>, requests: Vec<u64>| LiquidationCase {
        collateral,
        legs,
        target: 0,
        requests,
    };
    vec![
        (
            "the restoring lots are fewer than the position and the request",
            case(
                10_500,
                vec![leg(100, 920, (500, 200, 50, 1))],
                vec![u64::MAX],
            ),
            SIZE_RESTORES,
        ),
        (
            "the minimum size takes the whole position",
            case(
                10_500,
                vec![leg(100, 920, (500, 200, 50, 60))],
                vec![u64::MAX],
            ),
            SIZE_NO_DUST,
        ),
        (
            "a request below the restoring lots is taken as asked, twice",
            case(10_500, vec![leg(100, 920, (500, 200, 50, 1))], vec![5, 5]),
            SECOND_CALL,
        ),
        (
            "a penalty capped by counted equity",
            case(6_500, vec![leg(60, 900, (500, 0, 400, 1))], vec![u64::MAX]),
            PENALTY_CAPPED,
        ),
        (
            "a target with no equity pays no penalty",
            case(
                5_200,
                vec![leg(-50, 1_120, (500, 0, 100, 1))],
                vec![u64::MAX],
            ),
            PENALTY_NONE,
        ),
        (
            "a stale winning leg never shields the losing one",
            case(
                10_400,
                vec![
                    leg(50, 900, (500, 100, 100, 1)),
                    Leg {
                        stale: true,
                        ..leg(50, 1_300, (500, 100, 100, 1))
                    },
                ],
                vec![u64::MAX],
            ),
            BESIDE_STALE,
        ),
        (
            "a healthy target is not liquidated",
            case(
                100_000,
                vec![leg(10, 990, (500, 100, 100, 1))],
                vec![u64::MAX],
            ),
            HEALTHY,
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn liquidation_size_and_penalty_agree_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "perpetuals");
    let mut model = LeanProcess::start(&binary).unwrap();
    for (name, case, class) in vectors() {
        let reached =
            run_liquidation_case(&mut model, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
        assert!(reached.contains(&class), "{name}: reached {reached:?}");
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn liquidation_size_and_penalty_agree_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "perpetuals");
    let model = RefCell::new(LeanProcess::start(&binary).unwrap());
    let config = Config {
        cases: 2 * CASES,
        ..lean_config(LIQUIDATION_REGRESSIONS)
    };
    TestRunner::new(config)
        .run(&any_liquidation_case(), |case| {
            let reached = run_liquidation_case(&mut model.borrow_mut(), &case)
                .map_err(TestCaseError::fail)?;
            reached.into_iter().for_each(|class| REACHED.count(class));
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let classes = [
        ("sized to restore", SIZE_RESTORES),
        ("sized as asked", SIZE_REQUESTED),
        ("whole position", SIZE_WHOLE),
        ("no dust left", SIZE_NO_DUST),
        ("full penalty", PENALTY_FULL),
        ("capped penalty", PENALTY_CAPPED),
        ("no penalty", PENALTY_NONE),
        ("healthy", HEALTHY),
        ("beside a stale leg", BESIDE_STALE),
        ("second call", SECOND_CALL),
    ];
    report(&classes);
}

/// Prints how often each class was reached and fails on one never reached.
fn report(classes: &[(&str, usize)]) {
    let counts: Vec<String> = classes
        .iter()
        .map(|(name, class)| format!("{name} {}", REACHED.counted(*class)))
        .collect();
    eprintln!("cases: {}", counts.join(", "));
    for (name, class) in classes {
        assert!(REACHED.counted(*class) > 0, "no case reached: {name}");
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn funding_settlement_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "perpetuals");
    let model = RefCell::new(LeanProcess::start(&binary).unwrap());
    let config = Config {
        cases: CASES,
        ..lean_config(FUNDING_REGRESSIONS)
    };
    TestRunner::new(config)
        .run(&any_funding_case(), |case| {
            let reached =
                run_funding_case(&mut model.borrow_mut(), &case).map_err(TestCaseError::fail)?;
            reached.into_iter().for_each(|class| REACHED.count(class));
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    report(&[
        ("settled", SETTLED),
        ("past i64", SETTLE_OVERFLOW),
        ("short of margin", SETTLE_MARGIN),
        ("zero sum", ZERO_SUM),
    ]);
}
