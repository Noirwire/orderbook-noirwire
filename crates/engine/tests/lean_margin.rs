//! The margin functions against the Lean model of them. The model is an executable that
//! reads one seat per line from stdin and answers each with a block of lines ending in
//! `end`: equity, initial and maintenance margin in quote atoms (rounded up, as the
//! public functions return them), how equity compares with the maintenance requirement,
//! and whether the seat is liquidatable on a target market, each other leg whose mark may
//! not act counted at its edge across its planned gap, and a wound-down leg at its
//! settlement price across no gap, whatever its health and age. Alongside each figure it
//! prints the largest magnitude the exact arithmetic passes through (`x` for `x >= 0`,
//! `-x - 1` below, so it is at most `i128::MAX` exactly when every step fits `i128`) and
//! whether the engine must refuse because it reads a mark of zero on a slot it values.
//!
//! An `Ok` answer must equal the model's value. An `Err` is allowed only when the model
//! says the engine could not have answered: some step left `i128`, or a needed mark is
//! zero. The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds
//! the model and runs it with `NOIRWIRE_LEAN_MARGIN` set to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::TestRunner;

const MARGIN_VARIABLE: &str = "NOIRWIRE_LEAN_MARGIN";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_margin.txt";
const NOW: i64 = 1_000_000;
const MAX_AGE: i64 = 60;
const BPS: i128 = 10_000;

const OK_EQUAL: usize = 0;
const ERR_OVERFLOW: usize = 1;
const ERR_UNPRICED: usize = 2;
const AT_MAINTENANCE: usize = 3;
const ONE_BELOW: usize = 4;
const ONE_ABOVE: usize = 5;
const LIQUIDATABLE: usize = 6;
const NOT_LIQUIDATABLE: usize = 7;
const UNUSABLE: usize = 8;
const ROUNDED_UP: usize = 9;
static COUNTS: ClassCounts<10> = ClassCounts::new();

fn count(class: usize) {
    COUNTS.count(class);
}

fn counted(class: usize) -> usize {
    COUNTS.counted(class)
}

/// How a position's market reads at `NOW`: healthy and fresh, stale, settling, or wound
/// down with its mark the settlement price, settling or healthy and published inside its
/// price age or past it.
#[derive(Clone, Copy, Debug)]
enum Feed {
    Usable,
    Stale,
    Settling,
    Wound { settling: bool, stale: bool },
}

const WOUND_FEEDS: [Feed; 4] = [
    Feed::Wound {
        settling: true,
        stale: false,
    },
    Feed::Wound {
        settling: true,
        stale: true,
    },
    Feed::Wound {
        settling: false,
        stale: false,
    },
    Feed::Wound {
        settling: false,
        stale: true,
    },
];

#[derive(Clone, Debug)]
struct Pos {
    base: i64,
    quote: i64,
    checkpoint: i64,
    bids: u64,
    asks: u64,
    mark: u64,
    im: u16,
    mm: u16,
    index: i64,
    feed: Feed,
    /// The planned gap of the market's group, which a leg whose mark may not act is
    /// counted across, never less than `MIN_GAP_BPS`; a wound-down leg ignores it.
    gap: u16,
}

/// Where the collateral of a boundary case is set: equity lands on the maintenance
/// requirement (rounded down to whole atoms) plus `delta`.
#[derive(Clone, Copy, Debug)]
struct Tuning {
    delta: i128,
    whole_atoms: bool,
}

#[derive(Clone, Debug)]
struct Case {
    collateral: i64,
    target: Option<usize>,
    rows: Vec<(usize, Pos)>,
    tuning: Option<Tuning>,
}

impl Case {
    fn line(&self) -> String {
        let target = self.target.map_or("-".to_string(), |t| t.to_string());
        let mut line = format!("seat {} {target} {}", self.collateral, self.rows.len());
        for (market, p) in &self.rows {
            let usable = u8::from(matches!(p.feed, Feed::Usable));
            let wound = u8::from(matches!(p.feed, Feed::Wound { .. }));
            line.push_str(&format!(
                " {market} {} {} {} {} {} {} {} {} {} {usable} {} {wound}",
                p.base, p.quote, p.checkpoint, p.bids, p.asks, p.mark, p.im, p.mm, p.index, p.gap
            ));
        }
        line
    }

    fn seat(&self) -> (Seat, [MarketRisk; MARKETS]) {
        let mut seat = Seat::zeroed();
        seat.collateral = self.collateral;
        let mut risks = [MarketRisk::NONE; MARKETS];
        for (slot, (market, p)) in self.rows.iter().enumerate() {
            seat.slot_markets[slot] = u8::try_from(market + 1).unwrap();
            seat.perp[slot] = PerpSlot {
                base: p.base,
                quote: p.quote,
                funding_checkpoint: p.checkpoint,
                open_bid_lots: p.bids,
                open_ask_lots: p.asks,
            };
            risks[*market] = MarketRisk {
                is_perp: true,
                mark: p.mark,
                publish_time: match p.feed {
                    Feed::Stale | Feed::Wound { stale: true, .. } => NOW - MAX_AGE - 1,
                    _ => NOW,
                },
                max_price_age: MAX_AGE,
                funding_index: p.index,
                uncovered_shortfall: 0,
                im_bps: p.im,
                mm_bps: p.mm,
                oracle_health: match p.feed {
                    Feed::Settling | Feed::Wound { settling: true, .. } => ORACLE_SETTLING,
                    _ => ORACLE_HEALTHY,
                },
                gap_bps: p.gap,
                wound_down: matches!(p.feed, Feed::Wound { .. }),
                ..MarketRisk::NONE
            };
        }
        (seat, risks)
    }

    /// Sets the collateral of a boundary case so equity sits at the maintenance
    /// requirement plus the case's delta. Left alone when the figures do not fit.
    fn tuned(mut self) -> Case {
        let Some(tuning) = self.tuning else {
            return self;
        };
        self.collateral = 0;
        let (seat, risks) = self.seat();
        let wanted = Wide::inline(seat).equity(&risks).ok().zip(
            maintenance_times_bps(&self)
                .map(|m| m.div_euclid(BPS) + i128::from(!tuning.whole_atoms && m % BPS != 0)),
        );
        if let Some((e0, atoms)) = wanted {
            if let Ok(c) = i64::try_from(atoms - e0 + tuning.delta) {
                self.collateral = c;
            } else {
                self.tuning = None;
            }
        } else {
            self.tuning = None;
        }
        self
    }
}

/// The maintenance requirement times 10,000, by the plain formula; `None` on overflow.
fn maintenance_times_bps(case: &Case) -> Option<i128> {
    case.rows.iter().try_fold(0i128, |total, (_, p)| {
        let size = i128::from(p.base).abs();
        let part = size
            .checked_mul(i128::from(p.mark))?
            .checked_mul(i128::from(p.mm))?;
        total.checked_add(part)
    })
}

fn any_i64() -> impl Strategy<Value = i64> {
    prop_oneof![
        3 => Just(0),
        2 => Just(1),
        2 => Just(-1),
        2 => Just(i64::MAX),
        2 => Just(i64::MIN),
        3 => any::<i64>(),
        3 => -1_000i64..1_000,
    ]
}

fn any_u64() -> impl Strategy<Value = u64> {
    prop_oneof![
        3 => Just(0),
        2 => Just(1),
        2 => Just(u64::MAX),
        3 => any::<u64>(),
        3 => 0u64..1_000,
    ]
}

fn any_mark() -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0),
        2 => Just(1),
        2 => Just(u64::MAX),
        2 => any::<u64>(),
        2 => (u64::MAX / 2)..=u64::MAX,
        4 => 1u64..5_000,
    ]
}

fn any_feed() -> impl Strategy<Value = Feed> {
    prop_oneof![
        8 => Just(Feed::Usable),
        1 => Just(Feed::Stale),
        1 => Just(Feed::Settling),
        1 => prop::sample::select(WOUND_FEEDS.to_vec()),
    ]
}

/// Planned gaps: none, the floor, the vector's, the whole price, past it and the largest.
fn any_gap() -> impl Strategy<Value = u16> {
    prop_oneof![
        2 => Just(0u16),
        2 => Just(MIN_GAP_BPS),
        1 => Just(2_500),
        1 => Just(10_000),
        1 => 10_001u16..u16::MAX,
        1 => Just(u16::MAX),
        2 => any::<u16>(),
    ]
}

/// Margin rates: `mm <= im <= 10,000`, zero included.
fn any_rates() -> impl Strategy<Value = (u16, u16)> {
    let im = prop_oneof![
        1 => Just(0u16),
        1 => Just(1),
        2 => Just(10_000),
        4 => 1u16..=10_000,
    ];
    (im, any::<u16>()).prop_map(|(im, raw)| {
        let mm = match raw % 4 {
            0 => im,
            1 => 0,
            _ => raw % im.saturating_add(1),
        };
        (im, mm)
    })
}

fn with_index(checkpoint: i64, mode: u8, other: i64) -> i64 {
    match mode % 4 {
        0 => checkpoint,
        1 => checkpoint.saturating_add(other % 100),
        2 => other,
        _ => {
            if other % 2 == 0 {
                i64::MAX
            } else {
                i64::MIN
            }
        }
    }
}

/// Anything the engine's types allow, with the engine's own invariants kept: no quote
/// without a base.
fn wild_pos() -> impl Strategy<Value = Pos> {
    (
        (any_i64(), any_i64(), any_i64(), any::<u8>(), any_i64()),
        (any_u64(), any_u64(), any_mark(), any_rates(), any_feed()),
        any_gap(),
    )
        .prop_map(
            |((base, quote, checkpoint, mode, other), (bids, asks, mark, (im, mm), feed), gap)| {
                Pos {
                    base,
                    quote: if base == 0 { 0 } else { quote },
                    checkpoint,
                    bids,
                    asks,
                    mark,
                    im,
                    mm,
                    index: with_index(checkpoint, mode, other),
                    feed,
                    gap,
                }
            },
        )
}

/// Figures of the size the engine meets: nothing overflows.
fn plain_pos() -> impl Strategy<Value = Pos> {
    (
        (-1_000i64..1_000, -1_000_000i64..1_000_000, -1_000i64..1_000),
        (0u64..500, 0u64..500, 1u64..5_000),
        (any_rates(), any::<u8>(), -100i64..100, any_feed()),
        any_gap(),
    )
        .prop_map(
            |((base, quote, checkpoint), (bids, asks, mark), ((im, mm), mode, step, feed), gap)| {
                Pos {
                    base,
                    quote: if base == 0 { 0 } else { quote },
                    checkpoint,
                    bids,
                    asks,
                    mark,
                    im,
                    mm,
                    index: with_index(checkpoint, mode, checkpoint + step),
                    feed,
                    gap,
                }
            },
        )
}

/// A usable position whose mark is a multiple of 10,000 when `round` is set, so its
/// maintenance requirement is a whole number of atoms.
fn boundary_pos() -> impl Strategy<Value = Pos> {
    (plain_pos(), 1u64..100_000, any::<bool>()).prop_map(|(mut p, k, round)| {
        p.feed = Feed::Usable;
        p.mark = if round { k * 10_000 } else { k };
        p.mm = p.mm.max(1);
        p
    })
}

fn markets() -> impl Strategy<Value = Vec<usize>> {
    Just((0..MARKETS).collect::<Vec<usize>>()).prop_shuffle()
}

fn assemble(
    collateral: i64,
    positions: Vec<Pos>,
    order: Vec<usize>,
    pick: usize,
    tuning: Option<Tuning>,
) -> Case {
    let rows: Vec<(usize, Pos)> = order.into_iter().zip(positions).collect();
    let target = (!rows.is_empty()).then(|| rows[pick % rows.len()].0);
    Case {
        collateral,
        target,
        rows,
        tuning,
    }
    .tuned()
}

fn untuned((collateral, positions, order, pick): (i64, Vec<Pos>, Vec<usize>, usize)) -> Case {
    assemble(collateral, positions, order, pick, None)
}

fn any_case() -> impl Strategy<Value = Case> {
    let wild = (
        any_i64(),
        prop::collection::vec(wild_pos(), 0..=4),
        markets(),
        any::<usize>(),
    )
        .prop_map(untuned);
    let plain = (
        -10_000_000i64..10_000_000,
        prop::collection::vec(plain_pos(), 0..=4),
        markets(),
        any::<usize>(),
    )
        .prop_map(untuned);
    let boundary = (
        prop::collection::vec(boundary_pos(), 1..=4),
        markets(),
        any::<usize>(),
        -1i128..=1,
        any::<bool>(),
    )
        .prop_map(|(ps, order, pick, delta, whole_atoms)| {
            let tuning = Some(Tuning { delta, whole_atoms });
            assemble(0, ps, order, pick, tuning)
        });
    prop_oneof![3 => wild, 3 => plain, 4 => boundary]
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<Vec<String>, String> {
        self.send_line(line)?;
        let mut block = Vec::new();
        loop {
            let reply = self
                .read_line()
                .map_err(|error| format!("{error}; so far {block:?}"))?;
            if reply == "end" {
                return Ok(block);
            }
            block.push(reply);
        }
    }
}

/// One answer line of the model: `<name> <value> <magnitude> <unpriced>`.
struct Answer {
    value: String,
    magnitude: u128,
    unpriced: bool,
}

fn answer(block: &[String], name: &str) -> Result<Answer, String> {
    let line = block
        .iter()
        .find(|l| l.split(' ').next() == Some(name))
        .ok_or_else(|| format!("the model gave no `{name}` line in {block:?}"))?;
    let parts: Vec<&str> = line.split(' ').collect();
    match parts[..] {
        [_, value, magnitude, unpriced] => Ok(Answer {
            value: value.to_string(),
            magnitude: if magnitude.bytes().all(|b| b.is_ascii_digit()) {
                magnitude.parse().unwrap_or(u128::MAX)
            } else {
                return Err(format!("bad magnitude in `{line}`"));
            },
            unpriced: unpriced == "1",
        }),
        _ => Err(format!("cannot read `{line}`")),
    }
}

fn judge(name: &str, got: Result<String, EngineError>, lean: &Answer) -> Result<(), String> {
    let fits = lean.magnitude <= i128::MAX as u128;
    match got {
        Ok(value) if lean.unpriced => Err(format!(
            "{name}: the engine answered {value} but the model says a needed mark is zero"
        )),
        Ok(value) if !fits => Err(format!(
            "{name}: the engine answered {value} but the model's largest step is {}, past i128",
            lean.magnitude
        )),
        Ok(value) if value != lean.value => Err(format!(
            "{name}: the engine answered {value}, the model {}",
            lean.value
        )),
        Ok(_) => {
            count(OK_EQUAL);
            Ok(())
        }
        Err(EngineError::MathOverflow) if !fits => {
            count(ERR_OVERFLOW);
            Ok(())
        }
        Err(EngineError::PriceUnavailable) if lean.unpriced => {
            count(ERR_UNPRICED);
            Ok(())
        }
        Err(error) => Err(format!(
            "{name}: the engine refused with {error:?}; the model says unpriced {} and largest step {}",
            lean.unpriced, lean.magnitude
        )),
    }
}

fn all_feeds_usable(case: &Case) -> bool {
    case.rows
        .iter()
        .all(|(_, p)| matches!(p.feed, Feed::Usable))
}

fn compare(case: &Case, block: &[String]) -> Result<(), String> {
    let class = block
        .iter()
        .find_map(|l| l.strip_prefix("compare "))
        .ok_or("the model gave no `compare` line")?;
    let all_usable = all_feeds_usable(case);
    let Some(tuning) = case.tuning.filter(|_| all_usable) else {
        return Ok(());
    };
    let rounded = maintenance_times_bps(case).is_some_and(|m| m % BPS != 0);
    let (expected, tally) = match (rounded, tuning.whole_atoms, tuning.delta) {
        (true, true, 0 | -1) | (true, false, -1) => ("lt", ROUNDED_UP),
        (true, _, _) => ("gt", ROUNDED_UP),
        (_, _, 0) => ("eq", AT_MAINTENANCE),
        (_, _, -1) => ("lt", ONE_BELOW),
        _ => ("gt", ONE_ABOVE),
    };
    if class != expected {
        return Err(format!(
            "boundary case built to be {expected} reads {class} in the model"
        ));
    }
    count(tally);
    Ok(())
}

fn run_case(model: &mut LeanProcess, case: &Case) -> Result<(), String> {
    let line = case.line();
    let block = model.ask(&line)?;
    let (seat, risks) = case.seat();
    let failure = |detail: String| {
        format!(
            "model and engine disagree: {detail}\nquery (paste into noirwire-margin):\n  {line}\nmodel:\n  {}",
            block.join("\n  ")
        )
    };
    let text = |r: EngineResult<i128>| r.map(|v| v.to_string());
    let wide = Wide::inline(seat);
    for (name, got) in [
        ("equity", text(wide.equity(&risks))),
        ("initial", text(wide.initial_margin(&risks))),
        ("maintenance", text(wide.maintenance_margin(&risks))),
    ] {
        judge(name, got, &answer(&block, name)?).map_err(failure)?;
    }
    compare(case, &block).map_err(failure)?;
    if let Some(target) = case.target {
        let lean = answer(&block, "liquidatable")?;
        let got = wide
            .is_liquidatable(&risks, target, NOW)
            .map(|b| u8::from(b).to_string());
        if let Ok(bit) = &got {
            count(match bit.as_str() {
                "1" => LIQUIDATABLE,
                _ if all_feeds_usable(case) => NOT_LIQUIDATABLE,
                _ => UNUSABLE,
            });
        }
        judge("liquidatable", got, &lean).map_err(failure)?;
    }
    Ok(())
}

fn directed_pos(base: i64, mark: u64, feed: Feed) -> Pos {
    Pos {
        base,
        quote: 0,
        checkpoint: 0,
        bids: 0,
        asks: 0,
        mark,
        im: 1_000,
        mm: 500,
        index: 0,
        feed,
        gap: 0,
    }
}

/// The vector of `docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5,
/// "Liquidations, as built": collateral 1,000; on market 0 a long of
/// 10 bought at 1,000, its mark 900; on market 1, with no mark that may act and a planned
/// gap of 2,500, a long of 10 bought at 1,000 whose stored mark is 1,300. At the stored
/// marks the seat holds 3,000 against 2,200 of maintenance; counted at the edge, 975, it
/// holds -250 and is liquidatable on market 0.
fn frozen_winner() -> Case {
    let leg = |mark: u64, feed: Feed, gap: u16| Pos {
        quote: -10_000,
        im: 2_000,
        mm: 1_000,
        gap,
        ..directed_pos(10, mark, feed)
    };
    Case {
        collateral: 1_000,
        target: Some(0),
        rows: vec![
            (0, leg(900, Feed::Usable, 0)),
            (1, leg(1_300, Feed::Stale, 2_500)),
        ],
        tuning: None,
    }
}

/// A short of one lot on market 0 with no mark that may act, at `mark`, beside a usable long
/// of one lot at 5 on market 1, the target, with no collateral. The short counts at its edge,
/// `mark + ceil(mark * 500 / 10,000)`: past `u64::MAX` at a mark of `u64::MAX`, so the
/// engine refuses with `MathOverflow`, and inside it at 17 * 10^18, so both answer.
fn short_edge(mark: u64) -> Case {
    Case {
        collateral: 0,
        target: Some(1),
        rows: vec![
            (0, directed_pos(-1, mark, Feed::Stale)),
            (1, directed_pos(1, 5, Feed::Usable)),
        ],
        tuning: None,
    }
}

/// A wound-down long of 10 bought at 1,000 on market 0, its mark the settlement price and
/// its group's planned gap 2,500, beside a usable long of 10 bought at 1,000 on market 1, the
/// target, maintenance 5%. At a settlement price of 1,030, the other mark 800 and collateral
/// 2,700, the winner's 300 counts as zero: 700 against 915 of maintenance, liquidatable. At
/// 970, the other mark 940 and collateral 2,100, the loser counts in full at the settlement
/// price and not across the gap: 1,200 against 955, not liquidatable.
fn wound_beside_live(collateral: i64, settlement: u64, other: u64, feed: Feed) -> Case {
    let leg = |mark: u64, feed: Feed| Pos {
        quote: -10_000,
        gap: 2_500,
        ..directed_pos(10, mark, feed)
    };
    Case {
        collateral,
        target: Some(1),
        rows: vec![(0, leg(settlement, feed)), (1, leg(other, Feed::Usable))],
        tuning: None,
    }
}

/// A long of 10 at a mark of 5 on a wound-down market, the target, with no collateral:
/// below maintenance once its profit counts as zero, but its mark never acts, fresh and
/// healthy or not, so it is not liquidatable.
fn wound_target(feed: Feed) -> Case {
    directed_case(0, directed_pos(10, 5, feed), None)
}

fn directed_case(collateral: i64, pos: Pos, tuning: Option<Tuning>) -> Case {
    Case {
        collateral,
        target: Some(0),
        rows: vec![(0, pos)],
        tuning,
    }
    .tuned()
}

/// One or more cases for every class the run must reach, so that coverage does not
/// depend on what the random cases happen to draw. The boundary cases use a mark of
/// 10,000 (a whole number of atoms of maintenance) or 3 (a fractional requirement).
fn directed_cases() -> Vec<Case> {
    let usable = |base: i64, mark: u64| directed_pos(base, mark, Feed::Usable);
    let tuned = |mark: u64, delta: i128, whole_atoms: bool| {
        directed_case(0, usable(10, mark), Some(Tuning { delta, whole_atoms }))
    };
    let mut cases = Vec::new();
    for delta in -1..=1 {
        cases.push(tuned(10_000, delta, true));
        cases.push(tuned(3, delta, true));
        cases.push(tuned(3, delta, false));
    }
    cases.push(directed_case(1_000_000, usable(10, 5), None));
    cases.push(directed_case(-1_000_000, usable(10, 5), None));
    cases.push(directed_case(0, usable(i64::MAX, u64::MAX), None));
    cases.push(directed_case(0, usable(10, 0), None));
    cases.push(directed_case(0, directed_pos(10, 5, Feed::Stale), None));
    cases.push(directed_case(0, directed_pos(10, 5, Feed::Settling), None));
    cases.push(frozen_winner());
    cases.push(short_edge(u64::MAX));
    cases.push(short_edge(17_000_000_000_000_000_000));
    for feed in WOUND_FEEDS {
        cases.push(wound_beside_live(2_700, 1_030, 800, feed));
        cases.push(wound_beside_live(2_100, 970, 940, feed));
        cases.push(wound_target(feed));
    }
    cases
}

/// Only the short leg's edge leaves `u64`: the engine refuses at a mark of `u64::MAX` and
/// answers at 17 * 10^18, where the edge, 17.85 * 10^18, still fits.
#[test]
fn a_short_legs_edge_past_u64_is_refused_and_one_inside_it_is_counted() {
    let liquidatable = |mark: u64| {
        let (seat, risks) = short_edge(mark).seat();
        Wide::inline(seat).is_liquidatable(&risks, 1, NOW)
    };
    assert_eq!(liquidatable(u64::MAX), Err(EngineError::MathOverflow));
    assert_eq!(liquidatable(17_000_000_000_000_000_000), Ok(true));
}

/// The vector the model is also asked: the engine counts the unpriced winner at its edge,
/// so it never props up the losing leg.
#[test]
fn the_frozen_winner_vector_is_liquidatable_on_its_live_leg() {
    let (seat, risks) = frozen_winner().seat();
    let wide = Wide::inline(seat);
    assert_eq!(wide.equity(&risks), Ok(3_000));
    assert_eq!(wide.maintenance_margin(&risks), Ok(2_200));
    assert_eq!(wide.is_liquidatable(&risks, 0, NOW), Ok(true));
}

/// The wound-down vectors the model is also asked, at every health and age the start
/// leaves: the leg counts at its settlement price with its profit zero, and its market is
/// never the one liquidated.
#[test]
fn a_wound_down_leg_counts_at_its_settlement_price_and_never_acts() {
    let liquidatable = |case: Case, market: usize| {
        let (seat, risks) = case.seat();
        Wide::inline(seat).is_liquidatable(&risks, market, NOW)
    };
    for feed in WOUND_FEEDS {
        let winner = wound_beside_live(2_700, 1_030, 800, feed);
        let loser = wound_beside_live(2_100, 970, 940, feed);
        assert_eq!(liquidatable(winner, 1), Ok(true), "{feed:?}");
        assert_eq!(liquidatable(loser, 1), Ok(false), "{feed:?}");
        assert_eq!(liquidatable(wound_target(feed), 0), Ok(false), "{feed:?}");
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_margin_functions_agree_with_the_lean_model() {
    let binary = model_binary(MARGIN_VARIABLE, "margin");
    let config = lean_config(REGRESSIONS_FILE);
    let mut model = LeanProcess::start(&binary).unwrap();
    for case in directed_cases() {
        run_case(&mut model, &case).unwrap_or_else(|failure| panic!("{failure}"));
    }
    let model = std::cell::RefCell::new(&mut model);
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&mut model.borrow_mut(), &case).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    eprintln!(
        "cases: ok equal {}, err overflow {}, err unpriced {}, equity at maintenance {}, one atom below {}, one atom above {}, rounded-up boundary {}, liquidatable {}, healthy {}, unusable mark {}",
        counted(OK_EQUAL),
        counted(ERR_OVERFLOW),
        counted(ERR_UNPRICED),
        counted(AT_MAINTENANCE),
        counted(ONE_BELOW),
        counted(ONE_ABOVE),
        counted(ROUNDED_UP),
        counted(LIQUIDATABLE),
        counted(NOT_LIQUIDATABLE),
        counted(UNUSABLE),
    );
    for class in [
        OK_EQUAL,
        ERR_OVERFLOW,
        ERR_UNPRICED,
        AT_MAINTENANCE,
        ONE_BELOW,
        ONE_ABOVE,
        LIQUIDATABLE,
        NOT_LIQUIDATABLE,
        UNUSABLE,
    ] {
        assert!(
            counted(class) > 0,
            "no generated case reached class {class}"
        );
    }
}
