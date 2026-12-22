//! The vault share accounting against the Lean model of it. The model is an executable
//! that reads one operation per line from stdin and answers each with two lines: the
//! result, then the state of the vault (protocol at the top of `lean/VaultMain.lean`).
//! Each random sequence of operations goes to the Rust vault and to a fresh model
//! process, and every reply and every state line must be identical.
//!
//! One normalisation: the model lists a holder for good once it has made a request, and
//! the Rust table also holds an allowed id that never asked. A holder whose four numbers
//! are all zero is dropped from both state lines before they are compared.
//!
//! The model has no limit on the number of holders and the Rust table has 64, so the
//! sequences draw their ids from a small range. The model's `seal` without a cash is a
//! seal with more cash than any payout, which the Rust side sends as `u64::MAX`.
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_VAULT` set to the executable.

use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

const VARIABLE: &str = "NOIRWIRE_LEAN_VAULT";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_vault.txt";
const CASES: u32 = 2_000;
const MOST_OPERATIONS: usize = 40;
const IDS: u64 = 16;

#[derive(Clone, Debug)]
struct Settings {
    cap_total: u64,
    cap_holder: u64,
    min_dep: u64,
    floor: u64,
    share_max: u64,
}

#[derive(Clone, Debug)]
enum Op {
    Boot(u64, u64),
    Mode(u8),
    Allow(u64),
    Deposit(u64, u64),
    Cancel(u64),
    Withdraw(u64, u64),
    Seal(u64, Option<u64>),
    Claim(u64),
    Limits(u64, u64, u64, Option<u64>),
    /// A deposit this far from filling the room the total cap (or the holder cap) leaves.
    DepositRoom(u64, i8, bool),
    /// A withdrawal this far from escrowing all of the holder's free shares.
    WithdrawRest(u64, i8),
    /// A seal at an equity this far from the one that just fills the total cap.
    SealAtCap(i8, Option<u64>),
    /// A seal whose cash is this far from what its withdrawals would pay.
    SealAtCash(u64, i8),
}

fn shifted(base: u128, delta: i8) -> u64 {
    let moved = i128::try_from(base).unwrap_or(i128::MAX) + i128::from(delta);
    u64::try_from(moved.clamp(0, i128::from(u64::MAX))).unwrap_or(0)
}

impl Op {
    fn resolve(&self, v: &Vault) -> Op {
        match self {
            Op::DepositRoom(i, delta, by_holder) => {
                let h = v.holder(*i);
                let room = if *by_holder {
                    let value = if v.total == 0 {
                        0
                    } else {
                        (u128::from(h.shares) + u128::from(h.pwd)) * u128::from(v.equity)
                            / u128::from(v.total)
                    };
                    u128::from(v.cap_holder).saturating_sub(value + u128::from(h.pdep))
                } else {
                    u128::from(v.cap_total)
                        .saturating_sub(u128::from(v.equity) + u128::from(v.pend_dep))
                };
                Op::Deposit(*i, shifted(room, *delta))
            }
            Op::WithdrawRest(i, delta) => {
                Op::Withdraw(*i, shifted(u128::from(v.holder(*i).shares), *delta))
            }
            Op::SealAtCap(delta, cash) => {
                let room = u128::from(v.cap_total).saturating_sub(u128::from(v.pend_dep));
                Op::Seal(shifted(room, *delta), *cash)
            }
            Op::SealAtCash(equity, delta) => {
                let owed = if v.total == 0 {
                    0
                } else {
                    let pwd: u128 = v.holders().iter().map(|h| u128::from(h.pwd)).sum();
                    pwd * u128::from(*equity) / u128::from(v.total)
                };
                Op::Seal(*equity, Some(shifted(owed, *delta)))
            }
            other => other.clone(),
        }
    }

    fn line(&self) -> String {
        match self {
            Op::Boot(e, l) => format!("boot {e} {l}"),
            Op::Mode(0) => "mode closed".to_string(),
            Op::Mode(1) => "mode allowlist".to_string(),
            Op::Mode(_) => "mode open".to_string(),
            Op::Allow(i) => format!("allow {i}"),
            Op::Deposit(i, a) => format!("deposit {i} {a}"),
            Op::Cancel(i) => format!("cancel {i}"),
            Op::Withdraw(i, s) => format!("withdraw {i} {s}"),
            Op::Seal(e, None) => format!("seal {e}"),
            Op::Seal(e, Some(c)) => format!("seal {e} {c}"),
            Op::Claim(i) => format!("claim {i}"),
            Op::Limits(a, b, m, None) => format!("limits {a} {b} {m}"),
            Op::Limits(a, b, m, Some(f)) => format!("limits {a} {b} {m} {f}"),
            Op::DepositRoom(..) | Op::WithdrawRest(..) | Op::SealAtCap(..) | Op::SealAtCash(..) => {
                panic!("an operation is resolved before it is sent")
            }
        }
    }

    fn run(&self, vault: &mut Vault) -> String {
        let outcome = match self {
            Op::Boot(e, l) => Ok(vault.bootstrap(*e, *l)),
            Op::Mode(0) => Ok(vault.set_mode(VaultMode::Closed)),
            Op::Mode(1) => Ok(vault.set_mode(VaultMode::Allowlist)),
            Op::Mode(_) => Ok(vault.set_mode(VaultMode::Open)),
            Op::Allow(i) => vault.allow(*i),
            Op::Deposit(i, a) => vault.request_deposit(*i, *a),
            Op::Cancel(i) => vault.cancel_deposit(*i),
            Op::Withdraw(i, s) => vault.request_withdraw(*i, *s),
            Op::Seal(e, cash) => vault.seal(*e, cash.unwrap_or(u64::MAX)),
            Op::Claim(i) => vault.claim(*i),
            Op::Limits(a, b, m, floor) => {
                let floor = floor.unwrap_or(vault.floor);
                Ok(vault.set_limits(*a, *b, *m, floor))
            }
            Op::DepositRoom(..) | Op::WithdrawRest(..) | Op::SealAtCap(..) | Op::SealAtCash(..) => {
                panic!("an operation is resolved before it runs")
            }
        };
        match outcome {
            Ok(VaultOutcome::Done) => "ok".to_string(),
            Ok(VaultOutcome::Claimed(atoms)) => format!("ok {atoms}"),
            Ok(VaultOutcome::Sealed(s)) => format!(
                "ok {} {} {} {} {}",
                s.minted, s.burned, s.refunded, s.priced, s.paid
            ),
            Ok(VaultOutcome::Refused(why)) => format!("err {why:?}"),
            Err(error) => format!("engine error {error:?}"),
        }
    }
}

fn mode_number(mode: VaultMode) -> u8 {
    match mode {
        VaultMode::Closed => 0,
        VaultMode::Allowlist => 1,
        VaultMode::Open => 2,
    }
}

fn state_line(v: &Vault) -> String {
    let mut parts = vec![format!(
        "state {} {} {} {} {} {} {} {} {} {} {} {}",
        mode_number(v.mode),
        v.total,
        v.locked,
        v.equity,
        v.pend_dep,
        v.epoch,
        v.dep_in,
        v.cancelled,
        v.refunded,
        v.priced,
        v.paid_out,
        v.collected
    )];
    let mut holders = v.holders().to_vec();
    holders.sort_by_key(|h| h.id);
    for h in holders {
        parts.push(holder_field(h.id, h.shares, h.pdep, h.pwd, h.claim));
    }
    normalised(&parts.join(" "))
}

fn holder_field(id: u64, shares: u64, pdep: u64, pwd: u64, claim: u64) -> String {
    format!("{id}:{shares}:{pdep}:{pwd}:{claim}")
}

fn normalised(line: &str) -> String {
    line.split(' ')
        .filter(|token| !is_empty_holder(token))
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_empty_holder(token: &str) -> bool {
    let fields: Vec<&str> = token.split(':').collect();
    fields.len() == 5 && fields.iter().skip(1).all(|field| *field == "0")
}

fn pick(values: Vec<u64>) -> BoxedStrategy<u64> {
    prop::sample::select(values).boxed()
}

fn settings() -> impl Strategy<Value = Settings> {
    let tight = (
        pick(vec![100, 1_000, 10_000, 1_000_000, 1_000_000_000]),
        pick(vec![0, 1, 10, 50, 400, 100_000_000]),
        pick(vec![0, 1, 5, 10, 50]),
        pick(vec![0, 1, 2, 10, 100]),
        pick(vec![2_000, 10_000, 1_100_000, VAULT_SHARE_MAX]),
    )
        .prop_map(
            |(cap_total, cap_holder, min_dep, floor, share_max)| Settings {
                cap_total,
                cap_holder,
                min_dep,
                floor,
                share_max,
            },
        );
    let wide = Just(Settings {
        cap_total: 1 << 58,
        cap_holder: 1 << 57,
        min_dep: 1,
        floor: 1,
        share_max: VAULT_SHARE_MAX,
    });
    prop_oneof![5 => tight, 1 => wide]
}

fn id() -> impl Strategy<Value = u64> {
    prop_oneof![4 => 0..4u64, 1 => 0..IDS]
}

fn amount(s: &Settings) -> BoxedStrategy<u64> {
    let ceiling = s.cap_total.min(10_000);
    let mut specials = vec![
        0,
        1,
        2,
        s.min_dep,
        s.min_dep.saturating_sub(1),
        s.min_dep.saturating_add(1),
        s.cap_holder,
        s.cap_holder.saturating_add(1),
        s.cap_holder.saturating_sub(1),
        s.cap_total,
        s.cap_total.saturating_add(1),
        s.cap_total / 2,
    ];
    specials.sort_unstable();
    specials.dedup();
    prop_oneof![
        4 => pick(specials),
        4 => 1..=ceiling,
        1 => 0..=s.cap_total,
    ]
    .boxed()
}

fn shares(s: &Settings) -> BoxedStrategy<u64> {
    let specials = vec![
        0,
        1,
        2,
        10,
        100,
        1_000,
        s.share_max,
        s.share_max.saturating_add(1),
    ];
    prop_oneof![
        3 => pick(specials),
        5 => 1..=2_000u64,
        1 => 0..=s.share_max,
    ]
    .boxed()
}

fn equity(s: &Settings) -> BoxedStrategy<u64> {
    let mut specials = vec![
        0,
        1,
        s.floor,
        s.floor.saturating_sub(1),
        s.floor.saturating_add(1),
        s.cap_total,
        s.cap_total.saturating_add(1),
        s.cap_total.saturating_sub(1),
        s.cap_total / 2,
        1_000,
    ];
    specials.sort_unstable();
    specials.dedup();
    prop_oneof![
        4 => pick(specials),
        3 => 0..=s.cap_total.min(20_000),
        1 => 0..=s.cap_total.saturating_mul(2),
    ]
    .boxed()
}

fn cash() -> impl Strategy<Value = Option<u64>> {
    prop_oneof![
        4 => Just(None),
        1 => Just(Some(0)),
        1 => Just(Some(1)),
        3 => (0..=3_000u64).prop_map(Some),
        1 => Just(Some(u64::MAX)),
    ]
}

fn boot(s: &Settings) -> BoxedStrategy<Op> {
    let locked = prop_oneof![
        4 => 1..=1_000u64.min(s.share_max),
        1 => Just(s.share_max),
        1 => Just(s.share_max.saturating_add(1)),
        1 => Just(0u64),
    ];
    (equity(s), locked)
        .prop_map(|(e, l)| Op::Boot(e, l))
        .boxed()
}

fn sane_boot(s: &Settings) -> BoxedStrategy<Op> {
    let low = s.floor.max(1);
    let high = s.cap_total.max(low).min(20_000);
    let locked = prop_oneof![
        4 => 1..=1_000u64.min(s.share_max),
        1 => Just(s.share_max.min(10_000)),
    ];
    (low..=high, locked)
        .prop_map(|(e, l)| Op::Boot(e, l))
        .boxed()
}

fn limits(s: &Settings) -> BoxedStrategy<Op> {
    (
        equity(s),
        amount(s),
        amount(s),
        prop_oneof![1 => Just(None), 2 => equity(s).prop_map(Some)],
    )
        .prop_map(|(a, b, m, f)| Op::Limits(a, b, m, f))
        .boxed()
}

fn op(s: &Settings) -> BoxedStrategy<Op> {
    prop_oneof![
        1 => boot(s),
        2 => (0..3u8).prop_map(Op::Mode),
        2 => id().prop_map(Op::Allow),
        10 => (id(), amount(s)).prop_map(|(i, a)| Op::Deposit(i, a)),
        3 => id().prop_map(Op::Cancel),
        5 => (id(), shares(s)).prop_map(|(i, n)| Op::Withdraw(i, n)),
        6 => (equity(s), cash()).prop_map(|(e, c)| Op::Seal(e, c)),
        4 => id().prop_map(Op::Claim),
        1 => limits(s),
        4 => (id(), -2..=2i8, any::<bool>()).prop_map(|(i, d, h)| Op::DepositRoom(i, d, h)),
        2 => (id(), -2..=2i8).prop_map(|(i, d)| Op::WithdrawRest(i, d)),
        3 => (-2..=2i8, cash()).prop_map(|(d, c)| Op::SealAtCap(d, c)),
        3 => (equity(s), -2..=2i8).prop_map(|(e, d)| Op::SealAtCash(e, d)),
    ]
    .boxed()
}

#[derive(Clone, Debug)]
struct Case {
    settings: Settings,
    operations: Vec<Op>,
}

fn case() -> impl Strategy<Value = Case> {
    settings().prop_flat_map(|s| {
        let start = prop_oneof![
            4 => (sane_boot(&s), prop_oneof![Just(1u8), Just(2u8), Just(2u8)])
                .prop_map(|(b, m)| vec![b, Op::Mode(m)]),
            1 => Just(Vec::new()),
        ];
        let rest = prop::collection::vec(op(&s), 0..=MOST_OPERATIONS - 2);
        (Just(s), start, rest).prop_map(|(settings, mut operations, rest)| {
            operations.extend(rest);
            Case {
                settings,
                operations,
            }
        })
    })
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

    fn read_line(&mut self) -> Result<String, String> {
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

    fn ask(&mut self, line: &str) -> Result<(String, String), String> {
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("cannot write to the model: {error}"))?;
        let reply = self.read_line()?;
        let state = self.read_line()?;
        Ok((reply, normalised(&state)))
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
        panic!(
            "{VARIABLE} is not set; run `make lean`, or set it to the built Lean vault executable"
        )
    });
    assert!(
        std::path::Path::new(&path).is_file(),
        "{VARIABLE} is {path}, which is not a file; run `make lean` to build the model"
    );
    path
}

fn compare(binary: &str, case: &Case) -> Result<(), String> {
    let s = &case.settings;
    let mut vault = Vault::new(s.cap_total, s.cap_holder, s.min_dep, s.floor, s.share_max)
        .map_err(|error| format!("{error:?}"))?;
    let mut model = Model::start(binary)?;
    let config = format!(
        "config {} {} {} {} {}",
        s.cap_total, s.cap_holder, s.min_dep, s.floor, s.share_max
    );
    let (reply, state) = model.ask(&config)?;
    if reply != "ok" || state != state_line(&vault) {
        return Err(format!("{config}: model said {reply:?} {state:?}"));
    }
    for (step, planned) in case.operations.iter().enumerate() {
        let op = planned.resolve(&vault);
        let line = op.line();
        let (reply, state) = model.ask(&line)?;
        let ours = op.run(&mut vault);
        let our_state = state_line(&vault);
        if ours != reply {
            return Err(format!(
                "step {step} {line}: reply: engine {ours:?}, model {reply:?}"
            ));
        }
        if our_state != state {
            return Err(format!(
                "step {step} {line}: state: engine {our_state:?}, model {state:?}"
            ));
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_vault_agrees_with_the_lean_model() {
    let binary = model_binary();
    let config = Config {
        cases: CASES,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(REGRESSIONS_FILE))),
        ..Config::default()
    };
    TestRunner::new(config)
        .run(&case(), |case| {
            compare(&binary, &case).map_err(|why| {
                TestCaseError::fail(format!(
                    "{why}\nconfig {:?}\nops {:?}",
                    case.settings, case.operations
                ))
            })
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}
