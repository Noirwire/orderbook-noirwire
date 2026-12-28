//! How exits claim room in a market's trigger heap against the Lean model of it. The model is
//! an executable that reads one operation per line from stdin and answers each with one
//! line, then the heap's counters on a second line (protocol at the top of
//! `lean/ExitRoomMain.lean`).
//!
//! The engine side is a real `TriggerHeap`: a guaranteed exit or one that takes its kind's
//! place is `reserve(1)`, a best-effort exit `reserve_best_effort(1, seats)`, and removing
//! one gives back the same way, `release(1)` or `release_best_effort(1)`. The room of each
//! new exit is chosen as `rooms` in `exits.rs` chooses it, which is private: best effort
//! when the seat's list already holds a first of the kind, else the kind's place when a
//! placeholder holds it, else a new guaranteed slot. The seat bound (`no_seat`) and the
//! record list are the test's; `grow safe` is the heap's `holds_ledger_of` for one more
//! seat.
//!
//! Not covered: the record list, the overflow pages and the heap entries themselves
//! (`set_exits` and `cancel_exit` in `exits.rs`), and the stated grow condition, which the
//! engine does not use (`grow_counterexample`).
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_EXIT_ROOM` set to the executable.

mod common;

use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use noirwire_orderbook_engine::{EngineError, TriggerHeap};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_EXIT_ROOM";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_exit_room.txt";
const CASES: u32 = 3_000;
const MOST_STEPS: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    StopLoss,
    TakeProfit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    Place,
    Guaranteed,
    BestEffort,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Place(u32, Kind),
    Set(u32, Kind),
    Remove(usize),
    GrowSafe,
}

#[derive(Clone, Debug)]
struct Case {
    cap: u32,
    seats: u32,
    steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug)]
struct Record {
    seat: u32,
    kind: Kind,
    room: Room,
}

struct Rig {
    bytes: Vec<u8>,
    seats: u32,
    /// Newest first, as the model numbers them.
    records: Vec<Record>,
    held: Vec<(u32, Kind)>,
}

fn word(kind: Kind) -> &'static str {
    match kind {
        Kind::StopLoss => "sl",
        Kind::TakeProfit => "tp",
    }
}

fn refusal(error: EngineError) -> Result<String, String> {
    match error {
        EngineError::HeapFull => Ok("refused heap_full".into()),
        EngineError::HeapBestEffortFull => Ok("refused best_effort_full".into()),
        other => Err(format!("the heap refused {other:?}")),
    }
}

impl Rig {
    fn new(case: &Case) -> Rig {
        let mut bytes = vec![0u8; TriggerHeap::byte_len(case.cap).unwrap()];
        TriggerHeap::init(&mut bytes, case.cap).unwrap();
        Rig {
            bytes,
            seats: case.seats,
            records: Vec::new(),
            held: Vec::new(),
        }
    }

    fn heap(&mut self) -> TriggerHeap<'_> {
        TriggerHeap::open(&mut self.bytes).unwrap()
    }

    fn state_line(&mut self) -> String {
        let seats = self.seats;
        let heap = self.heap();
        format!(
            "state {} {} {} {seats}",
            heap.records().unwrap(),
            heap.best_effort().unwrap(),
            heap.best_effort_room(seats)
        )
    }

    /// `rooms` for one new exit of `kind` on `seat`.
    fn room_for(&self, seat: u32, kind: Kind) -> Room {
        let first = |r: &Record| r.seat == seat && r.kind == kind && r.room != Room::BestEffort;
        if self.records.iter().any(first) {
            Room::BestEffort
        } else if self.held.contains(&(seat, kind)) {
            Room::Place
        } else {
            Room::Guaranteed
        }
    }
}

/// Exits set in each room, refusals for heap room and for best-effort room, a removal that
/// left a placeholder, and grows accepted and refused.
static REACHED: ClassCounts<8> = ClassCounts::new();
const SET_PLACE: usize = 0;
const SET_GUARANTEED: usize = 1;
const SET_BEST: usize = 2;
const HEAP_FULL: usize = 3;
const BEST_FULL: usize = 4;
const PLACE_BACK: usize = 5;
const GREW: usize = 6;
const NO_GROW: usize = 7;

fn run_step(rig: &mut Rig, step: &Step) -> Result<(String, String), String> {
    Ok(match *step {
        Step::Place(seat, kind) => {
            if !rig.held.contains(&(seat, kind)) {
                rig.held.push((seat, kind));
            }
            (format!("place {seat} {}", word(kind)), "ok".into())
        }
        Step::Set(seat, kind) => {
            let line = format!("set {seat} {}", word(kind));
            if seat >= rig.seats {
                return Ok((line, "refused no_seat".into()));
            }
            let room = rig.room_for(seat, kind);
            let seats = rig.seats;
            let mut heap = rig.heap();
            let reserved = match room {
                Room::BestEffort => heap.reserve_best_effort(1, seats),
                Room::Place | Room::Guaranteed => heap.reserve(1),
            };
            if let Err(error) = reserved {
                let answer = refusal(error)?;
                let class = if error == EngineError::HeapFull {
                    HEAP_FULL
                } else {
                    BEST_FULL
                };
                REACHED.count(class);
                return Ok((line, answer));
            }
            let (name, class) = match room {
                Room::Place => ("place", SET_PLACE),
                Room::Guaranteed => ("guaranteed", SET_GUARANTEED),
                Room::BestEffort => ("best", SET_BEST),
            };
            REACHED.count(class);
            if room == Room::Place {
                rig.held.retain(|held| *held != (seat, kind));
            }
            rig.records.insert(0, Record { seat, kind, room });
            (line, format!("ok {name}"))
        }
        Step::Remove(at) => {
            let line = format!("remove {at}");
            if at >= rig.records.len() {
                return Ok((line, "refused no_record".into()));
            }
            let record = rig.records.remove(at);
            let mut heap = rig.heap();
            let released = match record.room {
                Room::BestEffort => heap.release_best_effort(1),
                Room::Place | Room::Guaranteed => heap.release(1),
            };
            released.map_err(|error| format!("the heap refused a release: {error:?}"))?;
            if record.room == Room::Place {
                REACHED.count(PLACE_BACK);
                rig.held.insert(0, (record.seat, record.kind));
            }
            (line, "ok".into())
        }
        Step::GrowSafe => {
            let grown = rig.seats + 1;
            let holds = rig.heap().holds_ledger_of(grown).unwrap();
            let answer = if holds {
                REACHED.count(GREW);
                rig.seats = grown;
                "ok"
            } else {
                REACHED.count(NO_GROW);
                "refused grow"
            };
            ("grow safe".into(), answer.into())
        }
    })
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

fn run_case(binary: &str, case: &Case) -> Result<(), String> {
    let mut model = LeanProcess::start(binary)?;
    let mut rig = Rig::new(case);
    let first = (
        format!("heap {} {}", case.cap, case.seats),
        "ok".to_string(),
    );
    for at in 0..=case.steps.len() {
        let (line, ours) = match at.checked_sub(1) {
            None => first.clone(),
            Some(step) => run_step(&mut rig, &case.steps[step])
                .map_err(|why| format!("step {step}: {why}"))?,
        };
        let (theirs, state) = model.ask(&line)?;
        if ours != theirs {
            return Err(format!(
                "step {at} {line}: engine {ours:?}, model {theirs:?}"
            ));
        }
        let engine = rig.state_line();
        if engine != state {
            return Err(format!(
                "step {at} {line}: state: engine {engine:?}, model {state:?}"
            ));
        }
    }
    Ok(())
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![Just(Kind::StopLoss), Just(Kind::TakeProfit)]
}

fn any_case() -> impl Strategy<Value = Case> {
    (0..=6u32, 0..=4u32).prop_flat_map(|(seats, spare)| {
        let cap = prop_oneof![Just(2 * seats + spare), Just(2 * seats), 0..=2 * seats + 6,];
        let seat = 0..=seats + 1;
        let step = prop_oneof![
            2 => (seat.clone(), kind()).prop_map(|(s, k)| Step::Place(s, k)),
            6 => (seat, kind()).prop_map(|(s, k)| Step::Set(s, k)),
            3 => (0..=8usize).prop_map(Step::Remove),
            1 => Just(Step::GrowSafe),
        ];
        (cap, prop::collection::vec(step, 0..=MOST_STEPS)).prop_map(move |(cap, steps)| Case {
            cap,
            seats,
            steps,
        })
    })
}

/// Named sequences for the edges the model's theorems single out.
fn vectors() -> Vec<(&'static str, Case)> {
    use Kind::{StopLoss as Sl, TakeProfit as Tp};
    use Step::*;
    let case = |cap: u32, seats: u32, steps: Vec<Step>| Case { cap, seats, steps };
    vec![
        (
            "grow_counterexample, refused by the safe grow",
            case(
                4,
                1,
                vec![
                    Set(0, Sl),
                    Set(0, Sl),
                    Set(0, Sl),
                    GrowSafe,
                    Set(1, Sl),
                    Set(1, Tp),
                ],
            ),
        ),
        (
            "every first finds room at two entries a seat",
            case(
                6,
                2,
                vec![
                    Set(0, Sl),
                    Set(0, Sl),
                    Set(0, Sl),
                    Set(0, Tp),
                    Set(1, Sl),
                    Set(1, Tp),
                    Set(1, Tp),
                ],
            ),
        ),
        (
            "best-effort room exactly used",
            case(
                5,
                2,
                vec![
                    Set(0, Sl),
                    Set(0, Sl),
                    Set(0, Sl),
                    Remove(0),
                    Set(1, Tp),
                    Set(1, Tp),
                ],
            ),
        ),
        (
            "a place is taken and given back",
            case(
                2,
                1,
                vec![
                    Place(0, Sl),
                    Set(0, Sl),
                    Set(0, Sl),
                    Remove(0),
                    Set(0, Sl),
                    Remove(1),
                    Set(0, Sl),
                ],
            ),
        ),
        (
            "a heap smaller than two entries a seat",
            case(
                3,
                2,
                vec![Set(0, Sl), Set(0, Tp), Set(1, Sl), Set(1, Tp), Set(0, Sl)],
            ),
        ),
        (
            "no seat",
            case(4, 1, vec![Set(1, Sl), Remove(0), GrowSafe, Set(1, Sl)]),
        ),
        (
            "an empty heap",
            case(0, 0, vec![Set(0, Sl), GrowSafe, Place(0, Tp), Remove(0)]),
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_exit_room_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "exit room");
    for (name, case) in vectors() {
        run_case(&binary, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_exit_room_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "exit room");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&binary, &case).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let classes = [
        SET_PLACE,
        SET_GUARANTEED,
        SET_BEST,
        HEAP_FULL,
        BEST_FULL,
        PLACE_BACK,
        GREW,
        NO_GROW,
    ];
    for class in classes {
        assert!(REACHED.counted(class) > 0, "no step of class {class}");
    }
}
