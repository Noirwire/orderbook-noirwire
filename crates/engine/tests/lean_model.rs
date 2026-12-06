//! The matching core against the Lean model of it. The model is an executable that reads
//! one order or cancel per line from stdin and answers each with a block of lines ending
//! in `end`: what the order did, its fills, then the whole book, best first on each
//! side. Both are fed the same random streams and must answer identically after every
//! operation. The test is ignored so a plain `cargo test` needs no Lean; `make lean`
//! builds the model and runs it with `NOIRWIRE_LEAN_MODEL` set to the executable.
//!
//! What the model leaves out cannot bind here: a spot market with no fee and a wide
//! band, deep balances, no expiry, and streams short enough that the book capacity, the
//! open-order limit and the step limit are larger than anything a stream can reach.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

const TRADERS: usize = 4;
const MAX_OPS: usize = 28;
const BOOK_CAPACITY: usize = 32;
const OPEN_ORDER_LIMIT: u16 = 32;
const STEP_LIMIT: u32 = 32;
const DEEP_POCKETS: u64 = 1_000_000_000_000;
const MODEL_VARIABLE: &str = "NOIRWIRE_LEAN_MODEL";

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
        sequence: u64,
    },
}

impl Op {
    fn line(&self) -> String {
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
            Op::Cancel { trader, sequence } => format!("cancel {trader} {sequence}"),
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
    let cancel = (0..TRADERS, 0..MAX_OPS as u64)
        .prop_map(|(trader, sequence)| Op::Cancel { trader, sequence });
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

fn run_stream(binary: &str, ops: &[Op]) -> Result<(), String> {
    let mut model = Model::start(binary)?;
    let (mut w, m, traders) = world();
    for (index, op) in ops.iter().enumerate() {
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
                let outcome = w
                    .place(m, traders[*trader], new_order)
                    .map_err(|error| format!("the engine refused op {index}: {error:?}"))?;
                expected.push(format!(
                    "placed {} {} {}",
                    outcome.filled, outcome.rested, outcome.cancelled
                ));
                for fill in w.fills.as_slice() {
                    let maker = traders.iter().position(|s| *s == fill.maker_seat).unwrap();
                    expected.push(format!("fill {} {} {maker}", fill.price, fill.size));
                }
            }
            Op::Cancel { trader, sequence } => {
                let result = w.cancel(m, traders[*trader], *sequence);
                let word = if result.is_ok() { "ok" } else { "err" };
                expected.push(format!("cancelled {word}"));
            }
        }
        expected.extend(book_lines(&w, m, &traders));
        let actual = model.ask(&op.line())?;
        if actual != expected {
            let stream: Vec<String> = ops[..=index].iter().map(Op::line).collect();
            return Err(format!(
                "model and engine disagree at op {index}\nops so far:\n  {}\nengine:\n  {}\nmodel:\n  {}",
                stream.join("\n  "),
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
        failure_persistence: None,
        ..Config::default()
    };
    let streams = prop::collection::vec(any_op(), 1..MAX_OPS);
    TestRunner::new(config)
        .run(&streams, |ops| {
            run_stream(&binary, &ops).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}
