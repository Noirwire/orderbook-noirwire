//! The slot pool against the Lean model of it. The model is an executable that reads one
//! operation per line from stdin and answers each with two lines: the result, then a
//! summary of the pool (protocol at the top of `lean/SlabMain.lean`). Each random sequence
//! of operations goes to the Rust pool and to a fresh model process, and every answer
//! and every summary must be identical.
//!
//! The model names its refusals as the Rust errors without their `Pool` prefix
//! (`PoolKindLimit` is `KindLimit`, `PoolFull` is `Full`, `PoolReserveOnly` is
//! `ReserveOnly`, `PoolStaleHandle` is `StaleHandle`, `PoolCapacity` is `Capacity`), so
//! the comparison strips that prefix and nothing else.
//!
//! Retirement needs a slot at the largest generation. A model with `maxgen n` retires a
//! slot released at generation `n`; the Rust pool retires at `u32::MAX`. So a case with a
//! small `maxgen` first writes the generation `u32::MAX - n` into every never-used slot of
//! the Rust pool, which is a pool whose slots all stand `n` releases from retirement, and
//! the test shifts every generation it sends or reads by that offset. This is the same
//! state the pool would reach after `u32::MAX - n` claim and release cycles on each slot,
//! without running four billion of them, and a claim of a never-used slot does not look at
//! its generation. The pool's own tests exercise the real top of the range.
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_SLAB` set to the executable.

use noirwire_orderbook_engine::EngineError;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, TestRunner};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const SLAB_VARIABLE: &str = "NOIRWIRE_LEAN_SLAB";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_slab.txt";
const SLOTS: usize = 64;
const CASES: u32 = 512;

const CLAIMED: usize = 0;
const REUSED: usize = 1;
const KIND_LIMIT: usize = 2;
const FULL: usize = 3;
const RESERVE_ONLY: usize = 4;
const STALE_HANDLE: usize = 5;
const CAPACITY: usize = 6;
const RESOLVED: usize = 7;
const NOT_RESOLVED: usize = 8;
const RETIRED_CASE: usize = 9;
const SMALL_MAX_GEN_CASE: usize = 10;
static COUNTS: [AtomicUsize; 11] = [const { AtomicUsize::new(0) }; 11];

fn count(class: usize) {
    COUNTS[class].fetch_add(1, Ordering::Relaxed);
}

fn counted(class: usize) -> usize {
    COUNTS[class].load(Ordering::Relaxed)
}

#[derive(Clone, Debug)]
enum Step {
    Claim {
        exit: bool,
        privileged: bool,
    },
    ReleaseIssued {
        pick: usize,
        flip_kind: bool,
    },
    ReleaseAny {
        exit: bool,
        index: u32,
        generation: u32,
    },
    ResolveIssued {
        pick: usize,
        flip_kind: bool,
    },
    ResolveAny {
        exit: bool,
        index: u32,
        generation: u32,
    },
    Grow(u32),
    SetLimits(u32, u32),
    SetReserve(u32),
}

#[derive(Clone, Debug)]
struct Case {
    max_gen: u32,
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    steps: Vec<Step>,
}

fn limit() -> impl Strategy<Value = u32> {
    prop_oneof![3 => 1u32..=70, 1 => 0u32..=3, 2 => Just(1_000u32)]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => (any::<bool>(), any::<bool>())
            .prop_map(|(exit, privileged)| Step::Claim { exit, privileged }),
        6 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Step::ReleaseIssued { pick, flip_kind }),
        1 => (any::<bool>(), 0u32..70, 0u32..6).prop_map(|(exit, index, generation)| {
            Step::ReleaseAny { exit, index, generation }
        }),
        3 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Step::ResolveIssued { pick, flip_kind }),
        1 => (any::<bool>(), 0u32..70, 0u32..6).prop_map(|(exit, index, generation)| {
            Step::ResolveAny { exit, index, generation }
        }),
        1 => (0u32..=SLOTS as u32).prop_map(Step::Grow),
        1 => (limit(), limit()).prop_map(|(p, e)| Step::SetLimits(p, e)),
        1 => (0u32..=10).prop_map(Step::SetReserve),
    ]
}

fn any_case() -> impl Strategy<Value = Case> {
    let max_gen = prop_oneof![4 => Just(2u32), 2 => 0u32..=5, 1 => Just(u32::MAX)];
    let capacity = prop_oneof![2 => 1u32..=6, 1 => 1u32..=SLOTS as u32];
    let reserve = prop_oneof![3 => Just(0u32), 2 => 0u32..=10];
    (
        max_gen,
        capacity,
        limit(),
        limit(),
        reserve,
        prop::collection::vec(step(), 0..=200),
    )
        .prop_map(|(max_gen, capacity, p, e, reserve, steps)| Case {
            max_gen,
            capacity,
            limits: (p, e),
            reserve,
            steps,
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
            return Err("the model ended before answering".to_string());
        }
        Ok(reply.trim_end().to_string())
    }

    /// The model's result line and its summary line for one operation.
    fn ask(&mut self, line: &str) -> Result<(String, String), String> {
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("cannot write to the model: {error}"))?;
        Ok((self.read_line()?, self.read_line()?))
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn model_binary() -> String {
    let path = std::env::var(SLAB_VARIABLE).unwrap_or_else(|_| {
        panic!("{SLAB_VARIABLE} is not set; run `make lean`, or set it to the built Lean slab executable")
    });
    assert!(
        std::path::Path::new(&path).is_file(),
        "{SLAB_VARIABLE} is {path}, which is not a file; run `make lean` to build the model"
    );
    path
}

fn error_name(error: EngineError) -> String {
    let named = format!("{error:?}");
    match named.strip_prefix("Pool") {
        Some(name) => name.to_string(),
        None => named,
    }
}

fn kind_name(exit: bool) -> &'static str {
    if exit {
        "exit"
    } else {
        "position"
    }
}

/// The Rust pool and the handles it has issued, in the model's generation terms: the
/// generation the pool reports minus `offset`.
struct Rust {
    storage: Vec<u64>,
    offset: u32,
    issued: Vec<(bool, u32, u32)>,
}

impl Rust {
    fn new(max_gen: u32) -> Self {
        let mut rust = Self {
            storage: vec![0; Pool::byte_len(SLOTS).unwrap() / 8],
            offset: u32::MAX - max_gen,
            issued: Vec::new(),
        };
        if rust.offset != 0 {
            let offset = rust.offset;
            let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut rust.storage);
            for at in 0..SLOTS {
                let from = POOL_HEADER_SIZE + at * POOL_SLOT_SIZE;
                let slot: &mut PoolSlot =
                    bytemuck::from_bytes_mut(&mut bytes[from..from + POOL_SLOT_SIZE]);
                slot.header.generation = offset;
            }
        }
        rust
    }

    fn pool(&mut self) -> Pool<'_> {
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut self.storage)).unwrap()
    }

    fn engine_generation(&self, model_generation: u32) -> u32 {
        model_generation.wrapping_add(self.offset)
    }

    fn model_generation(&self, engine_generation: u32) -> u32 {
        engine_generation.wrapping_sub(self.offset)
    }

    fn claim(&mut self, exit: bool, privileged: bool) -> String {
        let claimed = if exit {
            self.pool()
                .claim::<ExitKind>(0, privileged)
                .map(|handle| (handle.index, handle.generation))
        } else {
            self.pool()
                .claim::<PositionKind>(0, privileged)
                .map(|handle| (handle.index, handle.generation))
        };
        match claimed {
            Ok((index, generation)) => {
                let generation = self.model_generation(generation);
                self.issued.push((exit, index, generation));
                format!("ok {index} {generation}")
            }
            Err(error) => format!("err {}", error_name(error)),
        }
    }

    fn release(&mut self, exit: bool, index: u32, generation: u32) -> String {
        let generation = self.engine_generation(generation);
        let released = if exit {
            self.pool().release(ExitHandle::new(index, generation))
        } else {
            self.pool().release(PositionHandle::new(index, generation))
        };
        match released {
            Ok(()) => "ok".to_string(),
            Err(error) => format!("err {}", error_name(error)),
        }
    }

    fn resolve(&mut self, exit: bool, index: u32, generation: u32) -> String {
        let generation = self.engine_generation(generation);
        let pool = self.pool();
        let found = if exit {
            pool.resolve(ExitHandle::new(index, generation)).is_some()
        } else {
            pool.resolve(PositionHandle::new(index, generation))
                .is_some()
        };
        found.to_string()
    }

    fn state(&mut self) -> String {
        let pool = self.pool();
        let header = pool.header();
        let handed_out = &pool.slots()[..header.bump as usize];
        let retired = handed_out
            .iter()
            .filter(|slot| slot.header.tag == SLOT_UNUSED)
            .count();
        let head = match header.free_head.checked_sub(1) {
            Some(head) => head.to_string(),
            None => "-".to_string(),
        };
        format!(
            "state {} {} {} {} {} {} {}",
            header.capacity,
            header.bump,
            header.live_position,
            header.live_exit,
            header.free_len,
            head,
            retired
        )
    }

    fn issued_at(&self, pick: usize, flip_kind: bool) -> Option<(bool, u32, u32)> {
        if self.issued.is_empty() {
            return None;
        }
        let (exit, index, generation) = self.issued[pick % self.issued.len()];
        Some((exit != flip_kind, index, generation))
    }
}

fn tally(reply: &str) {
    match reply {
        "true" => count(RESOLVED),
        "false" => count(NOT_RESOLVED),
        "err KindLimit" => count(KIND_LIMIT),
        "err Full" => count(FULL),
        "err ReserveOnly" => count(RESERVE_ONLY),
        "err StaleHandle" => count(STALE_HANDLE),
        "err Capacity" => count(CAPACITY),
        _ => {
            if let Some(handle) = reply.strip_prefix("ok ") {
                count(CLAIMED);
                if !handle.ends_with(" 0") {
                    count(REUSED);
                }
            }
        }
    }
}

/// Sends one line to the model and requires its answer and its summary to equal the
/// Rust pool's.
fn exchange(
    model: &mut Model,
    rust: &mut Rust,
    line: &str,
    rust_reply: &str,
) -> Result<(), String> {
    let (reply, state) = model.ask(line)?;
    if reply != rust_reply {
        return Err(format!(
            "`{line}`: the model answered `{reply}`, the pool `{rust_reply}`"
        ));
    }
    let rust_state = rust.state();
    if state != rust_state {
        return Err(format!(
            "`{line}`: the model's pool is `{state}`, the Rust pool is `{rust_state}`"
        ));
    }
    tally(&reply);
    Ok(())
}

fn run_case(binary: &str, case: &Case) -> Result<(), String> {
    let mut model = Model::start(binary)?;
    let mut rust = Rust::new(case.max_gen);
    if case.max_gen != u32::MAX {
        count(SMALL_MAX_GEN_CASE);
        let line = format!("maxgen {}", case.max_gen);
        let (reply, _) = model.ask(&line)?;
        if reply != "ok" {
            return Err(format!("`{line}`: the model answered `{reply}`"));
        }
    }
    let grown = match rust.pool().grow(case.capacity) {
        Ok(()) => "ok".to_string(),
        Err(error) => format!("err {}", error_name(error)),
    };
    exchange(
        &mut model,
        &mut rust,
        &format!("grow {}", case.capacity),
        &grown,
    )?;
    rust.pool().set_limits(case.limits.0, case.limits.1);
    set_limits_lines(&mut model, &mut rust, case.limits)?;
    rust.pool().set_reserve(case.reserve);
    exchange(
        &mut model,
        &mut rust,
        &format!("reserve {}", case.reserve),
        "ok",
    )?;
    for step in &case.steps {
        run_step(&mut model, &mut rust, case.max_gen, step)?;
    }
    if !rust.state().ends_with(" 0") {
        count(RETIRED_CASE);
    }
    Ok(())
}

fn set_limits_lines(model: &mut Model, rust: &mut Rust, limits: (u32, u32)) -> Result<(), String> {
    exchange(model, rust, &format!("limit position {}", limits.0), "ok")?;
    exchange(model, rust, &format!("limit exit {}", limits.1), "ok")
}

fn run_step(model: &mut Model, rust: &mut Rust, max_gen: u32, step: &Step) -> Result<(), String> {
    match *step {
        Step::Claim { exit, privileged } => {
            let reply = rust.claim(exit, privileged);
            let line = format!("claim {} {}", kind_name(exit), u8::from(privileged));
            exchange(model, rust, &line, &reply)
        }
        Step::ReleaseIssued { pick, flip_kind } => match rust.issued_at(pick, flip_kind) {
            Some((exit, index, generation)) => release_line(model, rust, exit, index, generation),
            None => Ok(()),
        },
        Step::ReleaseAny {
            exit,
            index,
            generation,
        } => release_line(model, rust, exit, index, generation.min(max_gen)),
        Step::ResolveIssued { pick, flip_kind } => match rust.issued_at(pick, flip_kind) {
            Some((exit, index, generation)) => resolve_line(model, rust, exit, index, generation),
            None => Ok(()),
        },
        Step::ResolveAny {
            exit,
            index,
            generation,
        } => resolve_line(model, rust, exit, index, generation.min(max_gen)),
        Step::Grow(capacity) => {
            let reply = match rust.pool().grow(capacity) {
                Ok(()) => "ok".to_string(),
                Err(error) => format!("err {}", error_name(error)),
            };
            exchange(model, rust, &format!("grow {capacity}"), &reply)
        }
        Step::SetLimits(position, exit) => {
            rust.pool().set_limits(position, exit);
            set_limits_lines(model, rust, (position, exit))
        }
        Step::SetReserve(reserve) => {
            rust.pool().set_reserve(reserve);
            exchange(model, rust, &format!("reserve {reserve}"), "ok")
        }
    }
}

fn release_line(
    model: &mut Model,
    rust: &mut Rust,
    exit: bool,
    index: u32,
    generation: u32,
) -> Result<(), String> {
    let reply = rust.release(exit, index, generation);
    let line = format!("release {index} {generation} {}", kind_name(exit));
    exchange(model, rust, &line, &reply)
}

fn resolve_line(
    model: &mut Model,
    rust: &mut Rust,
    exit: bool,
    index: u32,
    generation: u32,
) -> Result<(), String> {
    let reply = rust.resolve(exit, index, generation);
    let line = format!("resolve {index} {generation} {}", kind_name(exit));
    exchange(model, rust, &line, &reply)
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_slot_pool_agrees_with_the_lean_model() {
    let binary = model_binary();
    let config = Config {
        cases: CASES,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(REGRESSIONS_FILE))),
        ..Config::default()
    };
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&binary, &case).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    eprintln!(
        "answers: claimed {}, of them a reused slot {}, kind limit {}, full {}, reserve only {}, stale handle {}, capacity {}, resolved {}, not resolved {}; cases with a small maxgen {}, cases that retired a slot {}",
        counted(CLAIMED),
        counted(REUSED),
        counted(KIND_LIMIT),
        counted(FULL),
        counted(RESERVE_ONLY),
        counted(STALE_HANDLE),
        counted(CAPACITY),
        counted(RESOLVED),
        counted(NOT_RESOLVED),
        counted(SMALL_MAX_GEN_CASE),
        counted(RETIRED_CASE),
    );
    for class in [
        CLAIMED,
        REUSED,
        KIND_LIMIT,
        FULL,
        RESERVE_ONLY,
        STALE_HANDLE,
        CAPACITY,
        RESOLVED,
        NOT_RESOLVED,
        SMALL_MAX_GEN_CASE,
        RETIRED_CASE,
    ] {
        assert!(
            counted(class) > 0,
            "no generated case reached class {class}"
        );
    }
}
