//! The deposit inbox and the rollup cursor against the Lean model of them. The model is an
//! executable that reads one operation per line from stdin and answers each with `ok` or
//! `refused`, then the state on a second line (protocol at the top of
//! `lean/InboxMain.lean`).
//!
//! Each random case is a sequence of base chain and rollup steps in any interleaving:
//! deposits, acknowledgments of one or more records, sweeps, refunds, and the cursor's
//! credit, claim and skip calls with the seat lookup answering as drawn. Every record is
//! final when the cursor reads it, the inbox is open with a minimum of one atom, and no
//! case fills the ring, so the window, finality and the minimum, which the model leaves
//! out, never bind.
//!
//! How the engine's calls are sent to the model:
//!
//! - An acknowledgment of `k` records is `k` lines of `ack`, one a record; one with
//!   nothing pending is one `ack`, which both refuse. A malformed disposition is not
//!   expressible in the model and is not sent.
//! - The engine releases inside `sweep` and `refund`, as far as the records are resolved.
//!   After each accepted one the model gets `release` up to the engine's new `released`,
//!   which it must accept, and `release` one record further, which it must refuse: the
//!   engine releases exactly as far as the model allows.
//! - A credit call of one record is `credit <creditable>`, the flag being the contract's
//!   rule computed here from the lookup and the cap: a seat, or a free seat for a deposit
//!   of at least the seat minimum, within the cap.
//! - A skip (mode 0) and a claim (mode 1) both take a record off the queue for its
//!   depositor, counted as credited and booked to no seat, which is the model's `skip`.
//!   The engine takes one only for its depositor's reasons (no usable view, too small for a
//!   seat, and for a claim no seat free) and within the cap; such a record is sent as
//!   `skip 0`, any other as `skip 1`. The model's `skip 0` also accepts a record that
//!   waits only on the cap or, for a skip, on a seat freeing, which the engine refuses:
//!   the model is weaker there, and its promises hold for the engine's narrower rule.
//!
//! The state line's `booked` is the sum the engine's credit calls booked to seats. The
//! test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model and
//! runs it with `NOIRWIRE_LEAN_INBOX` set to the executable.

mod common;

use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_INBOX";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_inbox.txt";
const CASES: u32 = 2_000;
const MOST_STEPS: usize = 60;
const NOW: i64 = FINAL_SECONDS;
const CREDIT: u8 = 1;
const REFUND: u8 = 2;
const MODE_CLOSED: u8 = 0;
const MODE_READS_INBOX: u8 = 1;

#[derive(Clone, Copy, Debug)]
enum Lookup {
    Unusable,
    Seated,
    Unseated(bool),
}

#[derive(Clone, Debug)]
enum Step {
    Deposit(u64),
    /// Acknowledges this many of the pending records, each bound for credit when its flag
    /// is set.
    Ack(Vec<bool>),
    /// Sweeps up to this many records past the acknowledged ones (negative: before them).
    Sweep(i64),
    Refund(u64),
    Credit(Lookup),
    Claim(Lookup),
    Skip(Lookup),
}

#[derive(Clone, Debug)]
struct Case {
    cap: u64,
    min_seat: u64,
    steps: Vec<Step>,
}

struct Rig {
    bytes: Vec<u8>,
    cursor: Cursor,
    cap: u64,
    min_seat: u64,
    /// What the cursor counted as credited: the meter's booked sum.
    meter: u64,
    /// What credit calls booked to seats.
    seats: u64,
}

fn refusal(result: Result<impl Sized, InboxRefusal>) -> String {
    match result {
        Ok(_) => "ok".to_string(),
        Err(_) => "refused".to_string(),
    }
}

impl Rig {
    fn new(case: &Case) -> Rig {
        let mut bytes = vec![0u8; INBOX_LEN];
        let mut inbox = Inbox::init(&mut bytes, 1).unwrap();
        inbox.configure(true, 1).unwrap();
        Rig {
            bytes,
            cursor: Cursor::new(),
            cap: case.cap,
            min_seat: case.min_seat,
            meter: 0,
            seats: 0,
        }
    }

    fn inbox(&mut self) -> Inbox<'_> {
        Inbox::open(&mut self.bytes).unwrap()
    }

    fn view(&self) -> InboxView<'_> {
        InboxView::new(&self.bytes).unwrap()
    }

    fn context(&self) -> CreditContext {
        CreditContext {
            now: NOW,
            booked: self.meter,
            cap: self.cap,
            min_seat_deposit: self.min_seat,
        }
    }

    fn state_line(&self) -> String {
        let v = self.view();
        format!(
            "state {} {} {} {} {} {} {} {} {} {} {}",
            v.next_seq() - 1,
            v.credit_ack(),
            v.swept_seq(),
            v.released(),
            self.cursor.next_seq() - 1,
            v.deposited_total(),
            v.credited_total(),
            v.refunded_total(),
            v.swept_total(),
            self.cursor.credited_total(),
            self.seats
        )
    }

    /// The amount of the cursor's next record, when the base chain has marked it bound for
    /// credit.
    fn next_amount(&self) -> Option<u64> {
        let view = self.view();
        let seq = self.cursor.next_seq();
        let bound = seq <= view.credit_ack() && view.state(seq) == Some(CREDIT);
        bound
            .then(|| view.record(seq))
            .flatten()
            .map(|record| record.amount)
    }

    fn within_cap(&self, amount: u64) -> bool {
        let after = u128::from(self.meter) + u128::from(amount);
        after <= u128::from(self.cap) && after <= u128::from(BALANCE_CAP)
    }

    /// The contract's rule for crediting the next record to a seat now.
    fn creditable(&self, lookup: Lookup) -> bool {
        let Some(amount) = self.next_amount() else {
            return false;
        };
        let seat = match lookup {
            Lookup::Unusable => false,
            Lookup::Seated => true,
            Lookup::Unseated(free) => free && amount >= self.min_seat,
        };
        seat && self.within_cap(amount)
    }

    /// Whether the next record leaves the queue for its depositor's claim: it waits for
    /// its depositor's reason (a seat freeing counts for a claim only) and fits the cap.
    fn leaves_for_claim(&self, lookup: Lookup, claim: bool) -> bool {
        let Some(amount) = self.next_amount() else {
            return false;
        };
        let depositors = match lookup {
            Lookup::Unusable => true,
            Lookup::Seated => false,
            Lookup::Unseated(free) => amount < self.min_seat || (claim && !free),
        };
        depositors && self.within_cap(amount)
    }

    fn answer(lookup: Lookup) -> SeatLookup {
        match lookup {
            Lookup::Unusable => SeatLookup::Unusable,
            Lookup::Seated => SeatLookup::Seated,
            Lookup::Unseated(seat_free) => SeatLookup::Unseated { seat_free },
        }
    }
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<(String, String), String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("the model did not read {line:?}"));
        }
        let state = self.read_line()?;
        Ok((reply, state))
    }
}

/// Sends `line` and checks the reply against `ours`; returns the model's state.
fn send(model: &mut LeanProcess, line: &str, ours: &str) -> Result<String, String> {
    let (reply, state) = model.ask(line)?;
    if reply != ours {
        return Err(format!("{line}: engine {ours:?}, model {reply:?}"));
    }
    Ok(state)
}

/// After an accepted sweep or refund: the model releases as far as the engine did, and no
/// further.
fn released_alike(model: &mut LeanProcess, rig: &Rig) -> Result<String, String> {
    let released = rig.view().released();
    send(model, &format!("release {}", released + 1), "refused")?;
    send(model, &format!("release {released}"), "ok")
}

/// Steps where the model accepted a sweep, a refund, a credit to a seat, a pass of a
/// refundable record, a skip or claim, and refused a credit for want of a seat.
static REACHED: ClassCounts<6> = ClassCounts::new();
const SWEPT: usize = 0;
const REFUNDED: usize = 1;
const CREDITED: usize = 2;
const PARKED: usize = 3;
const SKIPPED: usize = 4;
const STALLED: usize = 5;

fn run_step(model: &mut LeanProcess, rig: &mut Rig, step: &Step) -> Result<String, String> {
    match step {
        Step::Deposit(amount) => {
            let ours = refusal(rig.inbox().deposit([7; 32], *amount, 0));
            send(model, &format!("deposit {amount}"), &ours)
        }
        Step::Ack(flags) => {
            let view = rig.view();
            let (ack, pending) = (view.credit_ack(), view.next_seq() - 1 - view.credit_ack());
            let count = flags.len().min(usize::try_from(pending).unwrap()).max(1);
            let flags = flags.iter().copied().chain(core::iter::repeat(true));
            let marks: Vec<bool> = flags.take(count).collect();
            let mut pairs = vec![0u8; count.div_ceil(4)];
            for (at, credit) in marks.iter().enumerate() {
                pairs[at / 4] |= (if *credit { CREDIT } else { REFUND }) << (2 * (at % 4));
            }
            let to = ack + u64::try_from(count).unwrap();
            let ours = refusal(rig.inbox().acknowledge(to, &pairs));
            let mut state = String::new();
            for credit in marks.iter().take(if ours == "ok" { count } else { 1 }) {
                let line = if *credit { "ack credit" } else { "ack refund" };
                state = send(model, line, &ours)?;
            }
            Ok(state)
        }
        Step::Sweep(past) => {
            let upto =
                u64::try_from(i64::try_from(rig.view().credit_ack()).unwrap() + past).unwrap_or(0);
            let ours = refusal(rig.inbox().sweep(upto));
            let state = send(model, &format!("sweep {upto}"), &ours)?;
            if ours != "ok" {
                return Ok(state);
            }
            REACHED.count(SWEPT);
            released_alike(model, rig)
        }
        Step::Refund(seq) => {
            let ours = refusal(rig.inbox().refund(*seq));
            let line = format!("refund {}", seq.saturating_sub(1));
            let state = send(model, &line, &ours)?;
            if ours != "ok" {
                return Ok(state);
            }
            REACHED.count(REFUNDED);
            released_alike(model, rig)
        }
        Step::Credit(lookup) => {
            let creditable = rig.creditable(*lookup);
            rig.cursor.set_mode(MODE_READS_INBOX).unwrap();
            let ctx = rig.context();
            let mut cursor = rig.cursor;
            let batch = cursor
                .credit(&rig.view(), ctx, 1, |_, _| Ok(Rig::answer(*lookup)))
                .map_err(|why| format!("credit refused {why:?}"))?;
            rig.cursor = cursor;
            let ours = match batch.steps().first().map(|step| step.decision) {
                Some(Decision::Credit { .. }) => {
                    let moved = batch.booked - ctx.booked;
                    rig.seats += moved;
                    rig.meter += moved;
                    REACHED.count(CREDITED);
                    "ok"
                }
                Some(Decision::Park(ParkReason::Refundable)) => {
                    REACHED.count(PARKED);
                    "ok"
                }
                Some(Decision::Park(reason)) => {
                    return Err(format!("a credit step parked for {reason:?}"));
                }
                None => {
                    if batch.stalled.is_some() {
                        REACHED.count(STALLED);
                    }
                    "refused"
                }
            };
            send(model, &format!("credit {}", u8::from(creditable)), ours)
        }
        Step::Claim(lookup) | Step::Skip(lookup) => {
            let claim = matches!(step, Step::Claim(_));
            let leaves = rig.leaves_for_claim(*lookup, claim);
            let ctx = rig.context();
            let mut cursor = rig.cursor;
            let answer = |_: &InboxRecord| Ok(Rig::answer(*lookup));
            let taken = if claim {
                cursor.set_mode(MODE_READS_INBOX).unwrap();
                cursor.claim(&rig.view(), ctx, answer).map(|(r, _)| r)
            } else {
                cursor.set_mode(MODE_CLOSED).unwrap();
                cursor
                    .skip(&rig.view(), ctx, answer)
                    .and_then(|r| r.ok_or(InboxRefusal::Gap))
            };
            let ours = match taken {
                Ok(record) => {
                    rig.cursor = cursor;
                    rig.meter += record.amount;
                    REACHED.count(SKIPPED);
                    "ok"
                }
                Err(InboxRefusal::NotStuck) => "refused",
                Err(why) => return Err(format!("{step:?} refused {why:?}")),
            };
            send(model, &format!("skip {}", u8::from(!leaves)), ours)
        }
    }
}

fn run_case(binary: &str, case: &Case) -> Result<(), String> {
    let mut model = LeanProcess::start(binary)?;
    let mut rig = Rig::new(case);
    for (at, step) in case.steps.iter().enumerate() {
        let state = run_step(&mut model, &mut rig, step)
            .map_err(|why| format!("step {at} {step:?}: {why}"))?;
        let ours = rig.state_line();
        if ours != state {
            return Err(format!(
                "step {at} {step:?}: state: engine {ours:?}, model {state:?}"
            ));
        }
    }
    Ok(())
}

fn lookup() -> impl Strategy<Value = Lookup> {
    prop_oneof![
        1 => Just(Lookup::Unusable),
        3 => Just(Lookup::Seated),
        2 => any::<bool>().prop_map(Lookup::Unseated),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => prop_oneof![3 => 1..=1_000u64, 1 => Just(1u64), 1 => 1..=u64::MAX >> 8]
            .prop_map(Step::Deposit),
        6 => prop::collection::vec(prop_oneof![3 => Just(true), 1 => Just(false)], 0..=5)
            .prop_map(Step::Ack),
        4 => (-2..=2i64).prop_map(Step::Sweep),
        3 => (1..=12u64).prop_map(Step::Refund),
        8 => lookup().prop_map(Step::Credit),
        2 => lookup().prop_map(Step::Claim),
        2 => lookup().prop_map(Step::Skip),
    ]
}

fn any_case() -> impl Strategy<Value = Case> {
    (
        prop_oneof![3 => Just(u64::MAX), 1 => 0..=3_000u64],
        prop_oneof![Just(1u64), 1..=600u64],
        prop::collection::vec(step(), 0..=MOST_STEPS),
    )
        .prop_map(|(cap, min_seat, steps)| Case {
            cap,
            min_seat,
            steps,
        })
}

fn vector(steps: Vec<Step>) -> Case {
    Case {
        cap: 1_000,
        min_seat: 100,
        steps,
    }
}

/// Named sequences for the edges the model's theorems single out. The seat minimum is 100
/// and the cap 1,000.
fn vectors() -> Vec<(&'static str, Case)> {
    use Lookup::{Seated, Unseated, Unusable};
    use Step::*;
    vec![
        ("ack with nothing pending", vector(vec![Ack(vec![true])])),
        (
            "credit at the base's mark",
            vector(vec![
                Deposit(300),
                Credit(Seated),
                Ack(vec![true]),
                Credit(Seated),
            ]),
        ),
        (
            "credited never refunded",
            vector(vec![
                Deposit(300),
                Ack(vec![true]),
                Refund(1),
                Credit(Seated),
                Refund(1),
            ]),
        ),
        (
            "a refunded record is parked",
            vector(vec![
                Deposit(300),
                Ack(vec![false]),
                Refund(1),
                Credit(Seated),
            ]),
        ),
        (
            "a parked record is never credited",
            vector(vec![
                Deposit(300),
                Ack(vec![false]),
                Credit(Seated),
                Refund(1),
                Refund(1),
            ]),
        ),
        (
            "release stops at an unresolved record",
            vector(vec![
                Deposit(300),
                Deposit(50),
                Deposit(9),
                Ack(vec![false, true, false]),
                Refund(3),
                Sweep(0),
                Refund(1),
            ]),
        ),
        (
            "a sweep of nothing new",
            vector(vec![
                Deposit(300),
                Ack(vec![true]),
                Sweep(0),
                Sweep(0),
                Sweep(1),
                Sweep(-1),
            ]),
        ),
        (
            "the cap stalls a credit",
            vector(vec![
                Deposit(900),
                Deposit(200),
                Ack(vec![true, true]),
                Credit(Seated),
                Credit(Seated),
                Claim(Unusable),
                Skip(Unusable),
            ]),
        ),
        (
            "too small for a seat leaves by a skip",
            vector(vec![
                Deposit(50),
                Ack(vec![true]),
                Credit(Unseated(true)),
                Skip(Unseated(true)),
            ]),
        ),
        (
            "a seat free is not stuck",
            vector(vec![
                Deposit(300),
                Ack(vec![true]),
                Skip(Unseated(true)),
                Claim(Unseated(true)),
            ]),
        ),
        (
            "no seat free leaves by a claim only",
            vector(vec![
                Deposit(300),
                Ack(vec![true]),
                Skip(Unseated(false)),
                Claim(Unseated(false)),
            ]),
        ),
        (
            "no view",
            vector(vec![
                Deposit(300),
                Ack(vec![true]),
                Credit(Unusable),
                Claim(Unusable),
            ]),
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_inbox_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "inbox");
    for (name, case) in vectors() {
        run_case(&binary, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_inbox_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "inbox");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&binary, &case).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    for class in [SWEPT, REFUNDED, CREDITED, PARKED, SKIPPED, STALLED] {
        assert!(REACHED.counted(class) > 0, "no step of class {class}");
    }
}
