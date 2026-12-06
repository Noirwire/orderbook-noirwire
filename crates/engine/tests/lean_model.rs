//! The matching core against the Lean model of it. The model is an executable that reads
//! one order or cancel per line from stdin and answers each with a block of lines ending
//! in `end`: what the order did, its fills, the whole book (best first on each side),
//! then one `account <seat> <cash> <base>` line per seat whose quote or base holdings
//! (available plus locked) differ from the starting deposit, by ascending seat. Cancels
//! mostly name a sequence number issued earlier in the stream. Both are fed the same
//! random streams and must answer identically after every operation. The test is ignored so a plain `cargo test` needs no Lean; `make lean`
//! builds the model and runs it with `NOIRWIRE_LEAN_MODEL` set to the executable.
//!
//! What the model leaves out cannot bind here: a spot market with no fee and a wide
//! band, deep balances, no expiry, and streams short enough that the book capacity, the
//! open-order limit and the step limit are larger than anything a stream can reach.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

const TRADERS: usize = 4;
const MAX_OPS: usize = 28;
const BOOK_CAPACITY: usize = 32;
const OPEN_ORDER_LIMIT: u16 = 32;
const STEP_LIMIT: u32 = 32;
const DEEP_POCKETS: u64 = 1_000_000_000_000;
const MODEL_VARIABLE: &str = "NOIRWIRE_LEAN_MODEL";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_model.txt";

#[derive(Clone, Debug)]
enum Op {
    Place {
        trader: usize,
        side: Side,
        price: u64,
        size: u64,
        immediate: bool,
    },
    Cancel {
        trader: usize,
        target: Target,
    },
}

/// Which sequence number a cancel names. Orders take sequence numbers 0, 1, 2, ... in
/// the order they are placed, so the n-th placed order so far is found by index.
#[derive(Clone, Debug)]
enum Target {
    /// A resting order, cancelled by the seat that owns it.
    Resting(usize),
    /// An order placed earlier, which may be gone already, cancelled by whichever seat
    /// the op names.
    Issued(usize),
    /// Any number at all, which mostly names no resting order.
    Guess(u64),
}

/// What an earlier part of the stream left behind: the seat of every order placed so
/// far, and the seat and sequence number of every order resting now.
#[derive(Default)]
struct Seen {
    placed: Vec<usize>,
    resting: Vec<(usize, u64)>,
}

/// The seat and sequence number a cancel names.
fn cancel_target(trader: usize, target: &Target, seen: &Seen) -> (usize, u64) {
    match target {
        Target::Resting(n) if !seen.resting.is_empty() => seen.resting[n % seen.resting.len()],
        Target::Issued(n) if !seen.placed.is_empty() => (trader, (n % seen.placed.len()) as u64),
        Target::Resting(n) | Target::Issued(n) => (trader, *n as u64),
        Target::Guess(sequence) => (trader, *sequence),
    }
}

impl Op {
    fn line(&self, seen: &Seen) -> String {
        match self {
            Op::Place {
                trader,
                side,
                price,
                size,
                immediate,
            } => {
                let kind = if *immediate { "ioc" } else { "limit" };
                format!("place {trader} {} {price} {size} {kind}", side_word(*side))
            }
            Op::Cancel { trader, target } => {
                let (trader, sequence) = cancel_target(*trader, target, seen);
                format!("cancel {trader} {sequence}")
            }
        }
    }
}

fn side_word(side: Side) -> &'static str {
    match side {
        Side::Bid => "bid",
        Side::Ask => "ask",
    }
}

fn any_op() -> impl Strategy<Value = Op> {
    let side = prop_oneof![Just(Side::Bid), Just(Side::Ask)];
    let place = (0..TRADERS, side, 0u64..7, 1u64..4, any::<bool>()).prop_map(
        |(trader, side, level, size, immediate)| Op::Place {
            trader,
            side,
            price: 970 + level * 10,
            size,
            immediate,
        },
    );
    let target = prop_oneof![
        5 => (0..MAX_OPS).prop_map(Target::Resting),
        2 => (0..MAX_OPS).prop_map(Target::Issued),
        1 => (0..MAX_OPS as u64).prop_map(Target::Guess),
    ];
    let cancel = (0..TRADERS, target).prop_map(|(trader, target)| Op::Cancel { trader, target });
    prop_oneof![4 => place, 1 => cancel]
}

struct Model {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Model {
    fn start(binary: &str) -> Result<Model, String> {
        let mut child = std::process::Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start {binary}: {error}"))?;
        let input = child.stdin.take().ok_or("model has no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("model has no stdout")?);
        Ok(Model {
            child,
            input,
            output,
        })
    }

    fn ask(&mut self, line: &str) -> Result<Vec<String>, String> {
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("cannot write to the model: {error}"))?;
        let mut block = Vec::new();
        loop {
            let mut reply = String::new();
            let read = self
                .output
                .read_line(&mut reply)
                .map_err(|error| format!("cannot read from the model: {error}"))?;
            if read == 0 {
                return Err(format!("the model ended without `end`; so far {block:?}"));
            }
            let reply = reply.trim_end().to_string();
            if reply == "end" {
                return Ok(block);
            }
            block.push(reply);
        }
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn model_binary() -> String {
    let path = std::env::var(MODEL_VARIABLE).unwrap_or_else(|_| {
        panic!("{MODEL_VARIABLE} is not set; run `make lean`, or set it to the built Lean model executable")
    });
    assert!(
        std::path::Path::new(&path).is_file(),
        "{MODEL_VARIABLE} is {path}, which is not a file; run `make lean` to build the model"
    );
    path
}

fn model_params() -> MarketParams {
    let mut params = spot_params(0);
    params.taker_fee_bps = 0;
    params.band_bps = 2_500;
    params.max_open_orders = OPEN_ORDER_LIMIT;
    params
}

fn world() -> (World, usize, Vec<u32>) {
    let mut w = World::new(TRADERS + RESERVED_SEATS, BOOK_CAPACITY);
    w.max_steps = STEP_LIMIT;
    let m = w.add_market(model_params());
    let traders: Vec<u32> = (0..TRADERS).map(|_| w.open()).collect();
    for trader in &traders {
        for asset in [Asset::Spot(QUOTE), Asset::Spot(BASE)] {
            w.deposit(*trader, asset, DEEP_POCKETS).unwrap();
        }
    }
    (w, m, traders)
}

fn resting_orders(w: &World, m: usize, traders: &[u32]) -> Vec<(usize, u64)> {
    [Side::Bid, Side::Ask]
        .into_iter()
        .flat_map(|side| w.markets[m].resting(side))
        .map(|order| {
            let trader = traders.iter().position(|seat| *seat == order.seat).unwrap();
            (trader, order.sequence)
        })
        .collect()
}

fn book_lines(w: &World, m: usize, traders: &[u32]) -> Vec<String> {
    let mut lines = Vec::new();
    for side in [Side::Bid, Side::Ask] {
        for order in w.markets[m].resting(side) {
            let trader = traders.iter().position(|seat| *seat == order.seat).unwrap();
            lines.push(format!(
                "{} {} {trader} {} {}",
                side_word(side),
                order.sequence,
                order.price,
                order.remaining
            ));
        }
    }
    lines
}

/// One line per trader whose quote or base holdings (available plus locked) differ from
/// the starting deposit, by ascending trader. Quote is in atoms; base is in lots, as the
/// model counts it.
fn account_lines(w: &World, traders: &[u32]) -> Vec<String> {
    let lot = i128::from(model_params().base_lot);
    let moved = |seat: u32, token: u8| {
        let balance = w.spot(seat, token);
        i128::from(balance.available) + i128::from(balance.locked) - i128::from(DEEP_POCKETS)
    };
    let mut lines = Vec::new();
    for (trader, seat) in traders.iter().enumerate() {
        let (cash, atoms) = (moved(*seat, QUOTE), moved(*seat, BASE));
        assert_eq!(atoms % lot, 0, "base moved by a fraction of a lot");
        let base = atoms / lot;
        if cash != 0 || base != 0 {
            lines.push(format!("account {trader} {cash} {base}"));
        }
    }
    lines
}

/// One resting order as the engine holds it: its seat, sequence number and size left.
struct Resting {
    trader: usize,
    sequence: u64,
    remaining: u64,
}

fn remainders(w: &World, m: usize, traders: &[u32]) -> Vec<Resting> {
    [Side::Bid, Side::Ask]
        .into_iter()
        .flat_map(|side| w.markets[m].resting(side))
        .map(|order| Resting {
            trader: traders.iter().position(|seat| *seat == order.seat).unwrap(),
            sequence: order.sequence,
            remaining: order.remaining,
        })
        .collect()
}

/// How many operations took each branch of the matching core, over the whole run. The
/// test fails if any stays at zero, so a generator that stops reaching a branch cannot
/// pass quietly.
#[derive(Default)]
struct Coverage {
    filled: u64,
    maker_partly_filled: u64,
    filled_then_rested: u64,
    immediate_remainder_dropped: u64,
    own_order_cancelled_by_self_trade: u64,
    cancel_ok: u64,
    cancel_refused_other_seat: u64,
    cancel_refused_nothing_rests: u64,
}

impl Coverage {
    fn counters(&self) -> [(&'static str, u64); 8] {
        [
            ("place with a fill", self.filled),
            ("maker partly filled", self.maker_partly_filled),
            ("fill then rest", self.filled_then_rested),
            (
                "immediate remainder dropped",
                self.immediate_remainder_dropped,
            ),
            (
                "own order cancelled by self-trade",
                self.own_order_cancelled_by_self_trade,
            ),
            ("cancel ok", self.cancel_ok),
            (
                "cancel refused, another seat owns it",
                self.cancel_refused_other_seat,
            ),
            (
                "cancel refused, nothing rests there",
                self.cancel_refused_nothing_rests,
            ),
        ]
    }

    fn report_and_require_all(&self) {
        for (name, count) in self.counters() {
            eprintln!("lean_model coverage: {name}: {count}");
        }
        let missing: Vec<&str> = self
            .counters()
            .into_iter()
            .filter(|(_, count)| *count == 0)
            .map(|(name, _)| name)
            .collect();
        assert!(
            missing.is_empty(),
            "the generator never reached: {missing:?}"
        );
    }
}

fn run_stream(binary: &str, ops: &[Op], coverage: &mut Coverage) -> Result<(), String> {
    let mut model = Model::start(binary)?;
    let (mut w, m, traders) = world();
    let mut seen = Seen::default();
    let mut sent: Vec<String> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let line = op.line(&seen);
        sent.push(line.clone());
        let mut expected = Vec::new();
        match op {
            Op::Place {
                trader,
                side,
                price,
                size,
                immediate,
            } => {
                let new_order = if *immediate {
                    ioc(*side, *price, *size)
                } else {
                    limit(*side, *price, *size)
                };
                let before = remainders(&w, m, &traders);
                let outcome = w
                    .place(m, traders[*trader], new_order)
                    .map_err(|error| format!("the engine refused op {index}: {error:?}"))?;
                let after = remainders(&w, m, &traders);
                let survives = |sequence: u64| after.iter().find(|a| a.sequence == sequence);
                coverage.filled += u64::from(outcome.filled > 0);
                coverage.filled_then_rested += u64::from(outcome.filled > 0 && outcome.rested > 0);
                coverage.immediate_remainder_dropped +=
                    u64::from(*immediate && outcome.cancelled > 0);
                coverage.maker_partly_filled += u64::from(
                    before
                        .iter()
                        .any(|b| survives(b.sequence).is_some_and(|a| a.remaining < b.remaining)),
                );
                coverage.own_order_cancelled_by_self_trade += u64::from(
                    before
                        .iter()
                        .any(|b| b.trader == *trader && survives(b.sequence).is_none()),
                );
                expected.push(format!(
                    "placed {} {} {}",
                    outcome.filled, outcome.rested, outcome.cancelled
                ));
                for fill in w.fills.as_slice() {
                    let maker = traders.iter().position(|s| *s == fill.maker_seat).unwrap();
                    expected.push(format!("fill {} {} {maker}", fill.price, fill.size));
                }
                seen.placed.push(*trader);
            }
            Op::Cancel { trader, target } => {
                let (trader, sequence) = cancel_target(*trader, target, &seen);
                let held_by_another = seen
                    .resting
                    .iter()
                    .any(|(owner, held)| *held == sequence && *owner != trader);
                let result = w.cancel(m, traders[trader], sequence);
                match (result.is_ok(), held_by_another) {
                    (true, _) => coverage.cancel_ok += 1,
                    (false, true) => coverage.cancel_refused_other_seat += 1,
                    (false, false) => coverage.cancel_refused_nothing_rests += 1,
                }
                let word = if result.is_ok() { "ok" } else { "err" };
                expected.push(format!("cancelled {word}"));
            }
        }
        seen.resting = resting_orders(&w, m, &traders);
        expected.extend(book_lines(&w, m, &traders));
        expected.extend(account_lines(&w, &traders));
        let actual = model.ask(&line)?;
        if actual != expected {
            return Err(format!(
                "model and engine disagree at op {index}\nops so far:\n  {}\nengine:\n  {}\nmodel:\n  {}",
                sent.join("\n  "),
                expected.join("\n  "),
                actual.join("\n  ")
            ));
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_engine_agrees_with_the_lean_model() {
    let binary = model_binary();
    let config = Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(REGRESSIONS_FILE))),
        ..Config::default()
    };
    let coverage = RefCell::new(Coverage::default());
    let streams = prop::collection::vec(any_op(), 1..MAX_OPS);
    TestRunner::new(config)
        .run(&streams, |ops| {
            run_stream(&binary, &ops, &mut coverage.borrow_mut()).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    coverage.borrow().report_and_require_all();
}
