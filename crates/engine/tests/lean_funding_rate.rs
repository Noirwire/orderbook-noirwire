//! The funding rate functions against the Lean model of them. The model is an executable
//! that reads one query per line from stdin and answers each with one line (protocol at
//! the top of `lean/FundingRateMain.lean`):
//!
//! ```text
//! rate <skew> <base> <skew max> <scale> <mult ppm> <cap bps> <interest only 0|1>
//!     answers  rate <micro-bps per 8 hours>   or   rate refused
//! step <rate> <mark> <carry>
//!     answers  step <whole atoms> <carry> <hourly rate>
//! ```
//!
//! The settings and skews are drawn including the extremes of every width. A rate must
//! equal the model's, and the engine refuses exactly when the model does (a zero scale).
//! A step must equal the model's whole atoms, carry and hourly rate, and the engine
//! refuses only when the model's whole atoms do not fit an `i64`. The test is ignored so
//! a plain `cargo test` needs no Lean; `make lean` builds the model and runs it with
//! `NOIRWIRE_LEAN_FUNDING_RATE` set to the executable.

use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

const VARIABLE: &str = "NOIRWIRE_LEAN_FUNDING_RATE";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_funding_rate.txt";
const CASES: u32 = 4_000;
const LARGEST_CAP_BPS: i64 = 65_535;

#[derive(Clone, Debug)]
enum Query {
    Rate {
        params: FundingRateParams,
        skew: i128,
        interest_only: bool,
    },
    Step {
        rate: i64,
        mark: u64,
        carry: i32,
    },
}

impl Query {
    fn line(&self) -> String {
        match self {
            Query::Rate {
                params: p,
                skew,
                interest_only,
            } => format!(
                "rate {skew} {} {} {} {} {} {}",
                p.base_micro_bp,
                p.skew_max_micro_bp,
                p.scale_atoms,
                p.mult_ppm,
                p.cap_bps,
                u8::from(*interest_only)
            ),
            Query::Step { rate, mark, carry } => format!("step {rate} {mark} {carry}"),
        }
    }

    fn check(&self, reply: &str) -> Result<(), String> {
        match self {
            Query::Rate {
                params,
                skew,
                interest_only,
            } => {
                let ours = match funding_rate_micro_bp(params, *skew, *interest_only) {
                    Ok(rate) => format!("rate {rate}"),
                    Err(EngineError::InvalidMarketParams) => "rate refused".to_string(),
                    Err(other) => format!("rate error {other:?}"),
                };
                same(&ours, reply)
            }
            Query::Step { rate, mark, carry } => {
                let hourly = hourly_rate_micro_bp(*rate);
                let parts: Vec<&str> = reply.split(' ').collect();
                let [_, whole, _, model_hourly] = parts[..] else {
                    return Err(format!("unreadable step answer {reply:?}"));
                };
                if model_hourly != hourly.to_string() {
                    return Err(format!("hourly: engine {hourly}, model {model_hourly}"));
                }
                let whole: i128 = whole.parse().map_err(|e| format!("{e}: {reply}"))?;
                let fits = i64::try_from(whole).is_ok();
                match hourly_index_step(*rate, *mark, *carry) {
                    Ok((w, c)) => same(&format!("step {w} {c} {hourly}"), reply),
                    Err(EngineError::MathOverflow) if !fits => Ok(()),
                    Err(other) => Err(format!("engine refused {other:?}; model {reply}")),
                }
            }
        }
    }
}

fn same(ours: &str, theirs: &str) -> Result<(), String> {
    if ours == theirs {
        Ok(())
    } else {
        Err(format!("engine {ours:?}, model {theirs:?}"))
    }
}

fn any_u32() -> impl Strategy<Value = u32> {
    prop_oneof![
        3 => any::<u32>(),
        2 => Just(0u32),
        2 => Just(u32::MAX),
        3 => 0..=20_000_000u32,
        2 => prop::sample::select(vec![1_000_000u32, 500_000, 10_000_000, 999_999, 1]),
    ]
}

fn any_scale() -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0u64),
        1 => Just(1u64),
        2 => Just(u64::MAX),
        2 => Just(10_000_000_000u64),
        3 => 1..=1_000u64,
        3 => any::<u64>(),
    ]
}

fn any_params() -> impl Strategy<Value = FundingRateParams> {
    (
        any_u32(),
        any_u32(),
        any_scale(),
        any_u32(),
        prop_oneof![3 => 0..=100u16, 1 => any::<u16>(), 1 => Just(u16::MAX)],
    )
        .prop_map(|(base, smax, scale, mult, cap)| FundingRateParams {
            base_micro_bp: base,
            skew_max_micro_bp: smax,
            scale_atoms: scale,
            mult_ppm: mult,
            cap_bps: cap,
        })
}

fn any_rate_query() -> impl Strategy<Value = Query> {
    any_params()
        .prop_flat_map(|params| {
            let scale = i128::from(params.scale_atoms);
            let skew = prop_oneof![
                3 => any::<i128>(),
                2 => any::<i64>().prop_map(i128::from),
                3 => -2 * scale - 2..=2 * scale + 2,
                1 => prop::sample::select(vec![
                    0,
                    scale,
                    -scale,
                    scale - 1,
                    1 - scale,
                    scale + 1,
                    -scale - 1,
                    i128::MAX,
                    i128::MIN,
                ]),
            ];
            (Just(params), skew, any::<bool>())
        })
        .prop_map(|(params, skew, interest_only)| Query::Rate {
            params,
            skew,
            interest_only,
        })
}

fn any_step_query() -> impl Strategy<Value = Query> {
    let cap = LARGEST_CAP_BPS * 1_000_000;
    let rate = prop_oneof![
        3 => -cap..=cap,
        3 => -100_000_000i64..=100_000_000,
        1 => Just(cap),
        1 => Just(-cap),
        1 => -10i64..=10,
    ];
    let mark = prop_oneof![
        3 => any::<u64>(),
        2 => Just(u64::MAX),
        2 => 0..=1_000_000u64,
        1 => Just(1u64),
    ];
    let carry = prop_oneof![
        3 => -65_535i32..=65_535,
        1 => Just(65_535i32),
        1 => Just(-65_535i32),
    ];
    (rate, mark, carry).prop_map(|(rate, mark, carry)| Query::Step { rate, mark, carry })
}

fn any_query() -> impl Strategy<Value = Query> {
    prop_oneof![1 => any_rate_query(), 1 => any_step_query()]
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

    fn ask(&mut self, line: &str) -> Result<String, String> {
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("cannot write to the model: {error}"))?;
        let mut reply = String::new();
        let read = self
            .output
            .read_line(&mut reply)
            .map_err(|error| format!("cannot read from the model: {error}"))?;
        if read == 0 {
            return Err("the model ended without answering".to_string());
        }
        Ok(reply.trim_end().to_string())
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn model_binary() -> String {
    let path = std::env::var(VARIABLE).unwrap_or_else(|_| {
        panic!("{VARIABLE} is not set; run `make lean`, or set it to the built Lean funding rate executable")
    });
    assert!(
        std::path::Path::new(&path).is_file(),
        "{VARIABLE} is {path}, which is not a file; run `make lean` to build the model"
    );
    path
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_funding_rate_agrees_with_the_lean_model() {
    let binary = model_binary();
    let config = Config {
        cases: CASES,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(REGRESSIONS_FILE))),
        ..Config::default()
    };
    let model = std::cell::RefCell::new(Model::start(&binary).unwrap());
    TestRunner::new(config)
        .run(&any_query(), |query| {
            let reply = model
                .borrow_mut()
                .ask(&query.line())
                .map_err(TestCaseError::fail)?;
            query
                .check(&reply)
                .map_err(|why| TestCaseError::fail(format!("{} -> {why}", query.line())))
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}
