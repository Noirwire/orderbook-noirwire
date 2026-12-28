//! The funding clock against the Lean model of it. The model is an executable that reads
//! one operation per line from stdin and answers each with one line, then the clock's
//! state on a second line after `start`, `book` and `settle` (protocol at the top of
//! `lean/FundingClockMain.lean`).
//!
//! Each random case is a market and a sequence of events: settles at later and earlier
//! times, new marks fresh, stale and from the future, the oracle's health, the exchange's
//! pause changing without a settle (placed by its record), the market's pause and its
//! session changing after a settle, as `change_session` does, the house position moving
//! after a settle, as `house_moved` does, a restart of the clock and a new funding index.
//! Every settle goes to the engine's `settle_clock` and to the model's `settleClock`; the
//! number of steps that ended and the clock and index after it must be identical, and so
//! must the refusal of a market with no interval. The users' net lots the model reads are
//! minus the clock's `house_net_lots`, and the changes, the pause the last settle saw and
//! the two change times come from the engine's clock and the exchange's record.
//!
//! Half of the cases resume the exchange only after the clock saw its last pause change
//! (`saw_last_pause_change`, as the next layout requires), so a settle finds at most two
//! changes; the other half let changes pile up, the case of
//! `pause_schedule_counterexample`. `apply_steps` and `step_units` are compared on their
//! own as well. Sizes are kept where no engine figure overflows: the model has unbounded
//! integers and the engine's refusals on overflow are not compared. A stopped clock
//! (`stop_clock`) is not modelled. The test is ignored so a plain `cargo test` needs no
//! Lean; `make lean` builds the model and runs it with `NOIRWIRE_LEAN_FUNDING_CLOCK` set
//! to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_FUNDING_CLOCK";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_funding_clock.txt";
const CASES: u32 = 1_500;
const MOST_EVENTS: usize = 40;
const START: i64 = 1_000_000;
/// An asset class whose market may close, so `change_session` accepts both sessions.
const CLOSING_CLASS: u8 = 1;

#[derive(Clone, Debug)]
struct Market {
    interval: i64,
    mark: u64,
    age: i64,
    max_age: i64,
    healthy: bool,
    rate: FundingRateParams,
    house: i64,
}

#[derive(Clone, Debug)]
enum Event {
    /// A settle this many seconds after the last event.
    Settle(i64),
    /// A settle this many seconds before the last event.
    SettleEarlier(i64),
    /// A new mark published this many seconds before now (negative: in the future).
    Mark(u64, i64),
    Health(bool),
    /// The exchange's pause flips this many seconds later, recorded and settling nothing.
    ExchangePause(i64),
    /// A settle this many seconds later, then the market's pause flips.
    MarketPause(i64),
    /// A settle this many seconds later, then the session flips.
    Session(i64),
    /// A settle this many seconds later, then the house position moves by the lots.
    House(i64, i64),
    /// The market's funding interval changes, settling nothing.
    Interval(i64),
    /// The clock restarts this many seconds later.
    Start(i64),
    Book(i64, i32),
    Apply(i64, i32, i128, u64),
    Units(u64, i64, u32),
}

#[derive(Clone, Debug)]
struct Case {
    market: Market,
    /// Whether the exchange resumes only after the clock saw its last pause change.
    guarded: bool,
    events: Vec<Event>,
}

/// The engine's clock and book, the inputs a settle reads, and the exchange's pause record.
struct Rig {
    clock: FundingClock,
    book: BookHeader,
    inputs: StepInputs,
    now: i64,
}

impl Rig {
    /// The market at `now`, its mark published `m.age` seconds before.
    fn new(m: &Market, now: i64) -> Rig {
        let mut clock = FundingClock::zeroed();
        clock.house_net_lots = m.house;
        Rig {
            clock,
            book: BookHeader::zeroed(),
            inputs: StepInputs {
                interval: m.interval,
                mark: m.mark,
                publish_time: now - m.age,
                max_price_age: m.max_age,
                healthy: m.healthy,
                market_paused: false,
                exchange_paused: false,
                pauses: PauseRecord::default(),
                rate: m.rate,
            },
            now,
        }
    }

    fn state_line(&self) -> String {
        let c = &self.clock;
        format!(
            "state {} {} {} {} {} {} {} {}",
            c.due,
            c.touch,
            c.stepped_at,
            c.rate,
            c.integral(),
            c.open_seconds,
            self.book.funding_index,
            self.book.funding_carry
        )
    }

    fn settle_line(&self, at: i64) -> String {
        let i = &self.inputs;
        let r = &i.rate;
        let changes = i.pauses.changes.wrapping_sub(self.clock.pauses_seen);
        format!(
            "settle {at} {} {} {changes} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            u8::from(self.clock.session == SESSION_OPEN),
            u8::from(i.market_paused),
            self.clock.exchange_paused,
            u8::from(i.exchange_paused),
            i.pauses.last_change,
            i.pauses.previous_change,
            i.interval,
            i.mark,
            i.publish_time,
            i.max_price_age,
            u8::from(i.healthy),
            -i128::from(self.clock.house_net_lots),
            r.base_micro_bp,
            r.skew_max_micro_bp,
            r.scale_atoms,
            r.mult_ppm,
            r.cap_bps
        )
    }

    fn settle(&mut self, at: i64) -> String {
        match settle_clock(&mut self.clock, &mut self.book, &self.inputs, at) {
            Ok(steps) => format!("ended {steps}"),
            Err(error) => format!("engine error {error:?}"),
        }
    }
}

impl LeanProcess {
    /// The model's reply, and its state line when the reply carries one.
    fn ask(&mut self, line: &str, with_state: bool) -> Result<(String, Option<String>), String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        let state = if with_state && !reply.starts_with("error") {
            Some(self.read_line()?)
        } else {
            None
        };
        Ok((reply, state))
    }
}

/// Sends `line` and checks the model's reply against `ours` and, when the model carries a
/// state, the engine's state against it.
fn exchange(
    model: &mut LeanProcess,
    rig: &Rig,
    line: &str,
    ours: &str,
    with_state: bool,
) -> Result<(), String> {
    let (reply, state) = model.ask(line, with_state)?;
    let refused_alike = ours == "engine error InvalidMarketParams" && reply.starts_with("error");
    if reply != ours && !refused_alike {
        return Err(format!("{line}: reply: engine {ours:?}, model {reply:?}"));
    }
    if let Some(state) = state {
        let our_state = rig.state_line();
        if our_state != state {
            return Err(format!(
                "{line}: state: engine {our_state:?}, model {state:?}"
            ));
        }
    }
    Ok(())
}

/// Settles that charged a step, found one or two pause changes, found three or more, were
/// refused for want of an interval, and came before the last one.
static SETTLES: ClassCounts<5> = ClassCounts::new();
const CHARGED: usize = 0;
const FEW_CHANGES: usize = 1;
const MANY_CHANGES: usize = 2;
const NO_INTERVAL: usize = 3;
const IN_THE_PAST: usize = 4;

fn settle_both(model: &mut LeanProcess, rig: &mut Rig, at: i64) -> Result<(), String> {
    let line = rig.settle_line(at);
    let changes = rig
        .inputs
        .pauses
        .changes
        .wrapping_sub(rig.clock.pauses_seen);
    let index = (rig.book.funding_index, rig.book.funding_carry);
    let past = at <= rig.clock.touch;
    let ours = rig.settle(at);
    let charged = index != (rig.book.funding_index, rig.book.funding_carry);
    for (class, hit) in [
        (CHARGED, charged),
        (FEW_CHANGES, (1..=2).contains(&changes) && !past),
        (MANY_CHANGES, changes >= 3 && !past),
        (NO_INTERVAL, rig.inputs.interval <= 0),
        (IN_THE_PAST, past),
    ] {
        if hit {
            SETTLES.count(class);
        }
    }
    exchange(model, rig, &line, &ours, true)
}

fn later(rig: &mut Rig, seconds: i64) {
    rig.now += seconds;
}

/// A call that settles the clock first is refused only as the settle is: for a market with
/// no interval, and then it changes nothing.
fn refused_only_without_interval(
    result: EngineResult<()>,
    inputs: &StepInputs,
    what: &str,
) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(EngineError::InvalidMarketParams) if inputs.interval <= 0 => Ok(()),
        Err(error) => Err(format!("{what} refused {error:?}")),
    }
}

fn run_event(
    model: &mut LeanProcess,
    rig: &mut Rig,
    guarded: bool,
    event: &Event,
) -> Result<(), String> {
    match *event {
        Event::Settle(seconds) => {
            later(rig, seconds);
            settle_both(model, rig, rig.now)
        }
        Event::SettleEarlier(seconds) => settle_both(model, rig, rig.now - seconds),
        Event::Mark(mark, age) => {
            rig.inputs.mark = mark;
            rig.inputs.publish_time = rig.now - age;
            Ok(())
        }
        Event::Health(healthy) => {
            rig.inputs.healthy = healthy;
            Ok(())
        }
        Event::ExchangePause(seconds) => {
            later(rig, seconds);
            let resuming = rig.inputs.exchange_paused;
            if guarded && resuming && !saw_last_pause_change(&rig.clock, &rig.inputs.pauses) {
                settle_both(model, rig, rig.now)?;
            }
            let record = &mut rig.inputs.pauses;
            record.previous_change = record.last_change;
            record.last_change = rig.now;
            record.changes += 1;
            rig.inputs.exchange_paused = !resuming;
            Ok(())
        }
        Event::MarketPause(seconds) => {
            later(rig, seconds);
            settle_both(model, rig, rig.now)?;
            rig.inputs.market_paused = !rig.inputs.market_paused;
            Ok(())
        }
        Event::Session(seconds) => {
            later(rig, seconds);
            settle_both(model, rig, rig.now)?;
            let next = if rig.clock.session == SESSION_OPEN {
                SESSION_CLOSED
            } else {
                SESSION_OPEN
            };
            let (clock, book) = (&mut rig.clock, &mut rig.book);
            let changed =
                change_session(clock, book, &rig.inputs, rig.now, true, CLOSING_CLASS, next);
            refused_only_without_interval(changed, &rig.inputs, "change_session")
        }
        Event::House(seconds, delta) => {
            later(rig, seconds);
            settle_both(model, rig, rig.now)?;
            let (clock, book) = (&mut rig.clock, &mut rig.book);
            let moved = house_moved(clock, book, &rig.inputs, rig.now, true, delta);
            refused_only_without_interval(moved, &rig.inputs, "house_moved")
        }
        Event::Interval(interval) => {
            rig.inputs.interval = interval;
            Ok(())
        }
        Event::Start(seconds) => {
            later(rig, seconds);
            let line = format!("start {} {}", rig.now, rig.inputs.interval);
            let ours = match start_clock(&mut rig.clock, rig.inputs.interval, rig.now) {
                Ok(()) => "ok".to_string(),
                Err(error) => format!("engine error {error:?}"),
            };
            exchange(model, rig, &line, &ours, true)
        }
        Event::Book(index, carry) => {
            rig.book.funding_index = index;
            rig.book.funding_carry = carry;
            exchange(model, rig, &format!("book {index} {carry}"), "ok", true)
        }
        Event::Apply(index, carry, units, count) => {
            let (i, c) = apply_steps(index, carry, units, count);
            let line = format!("apply {index} {carry} {units} {count}");
            exchange(model, rig, &line, &format!("apply {i} {c}"), false)
        }
        Event::Units(mark, rate, seconds) => {
            let ours = match step_units(mark, rate, seconds) {
                Some(units) => format!("units {units}"),
                None => "units none".to_string(),
            };
            let line = format!("units {mark} {rate} {seconds}");
            exchange(model, rig, &line, &ours, false)
        }
    }
}

/// Starts the clock at `now` and runs every event; returns the funding index at the end.
fn run_from(binary: &str, case: &Case, now: i64) -> Result<i64, String> {
    let mut model = LeanProcess::start(binary)?;
    let mut rig = Rig::new(&case.market, now);
    run_event(&mut model, &mut rig, case.guarded, &Event::Start(0))?;
    for (step, event) in case.events.iter().enumerate() {
        run_event(&mut model, &mut rig, case.guarded, event)
            .map_err(|why| format!("event {step} {event:?}: {why}"))?;
    }
    Ok(rig.book.funding_index)
}

fn run_case(binary: &str, case: &Case) -> Result<(), String> {
    run_from(binary, case, START).map(|_| ())
}

fn rate_settings() -> impl Strategy<Value = FundingRateParams> {
    (0..=100u16, 0..=1_000u32, 0..=1_000u32, 1..=1_000_000u32)
        .prop_flat_map(|(cap, base_part, skew_part, mult)| {
            let cap_micro = u64::from(cap) * 1_000_000;
            let part = |p: u32| u32::try_from(cap_micro * u64::from(p) / 1_000).unwrap();
            let scale = prop_oneof![Just(1u64), 1..=1_000_000u64, Just(10_000_000_000u64),];
            (Just((cap, part(base_part), part(skew_part), mult)), scale)
        })
        .prop_map(|((cap, base, skew, mult), scale)| FundingRateParams {
            base_micro_bp: base,
            skew_max_micro_bp: skew,
            scale_atoms: scale,
            mult_ppm: mult,
            cap_bps: cap,
        })
}

fn interval() -> impl Strategy<Value = i64> {
    prop_oneof![
        2 => prop::sample::select(vec![1i64, 2, 3, 7]),
        3 => prop::sample::select(vec![60i64, 100, 3_600]),
        1 => 1..=7_200i64,
    ]
}

fn mark() -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0u64),
        4 => 1..=1_000_000u64,
        2 => Just(150_000_000u64),
        1 => 1..=1_000_000_000_000u64,
    ]
}

fn market() -> impl Strategy<Value = Market> {
    (
        interval(),
        mark(),
        -5..=200i64,
        prop_oneof![Just(0i64), Just(60i64), 1..=7_200i64],
        prop_oneof![5 => Just(true), 1 => Just(false)],
        rate_settings(),
        prop_oneof![Just(0i64), -1_000_000..=1_000_000i64],
    )
        .prop_map(
            |(interval, mark, age, max_age, healthy, rate, house)| Market {
                interval,
                mark,
                age,
                max_age,
                healthy,
                rate,
                house,
            },
        )
}

fn gap(interval: i64) -> BoxedStrategy<i64> {
    prop_oneof![
        3 => 0..=interval,
        3 => 0..=3 * interval,
        1 => Just(0i64),
        1 => Just(interval),
        1 => 0..=1_000 * interval,
    ]
    .boxed()
}

fn event(m: &Market) -> BoxedStrategy<Event> {
    let i = m.interval;
    prop_oneof![
        10 => gap(i).prop_map(Event::Settle),
        1 => (1..=2 * i).prop_map(Event::SettleEarlier),
        3 => (mark(), -5..=3 * m.max_age.max(1)).prop_map(|(mark, age)| Event::Mark(mark, age)),
        1 => any::<bool>().prop_map(Event::Health),
        5 => gap(i).prop_map(Event::ExchangePause),
        2 => gap(i).prop_map(Event::MarketPause),
        2 => gap(i).prop_map(Event::Session),
        3 => (gap(i), -1_000_000..=1_000_000i64).prop_map(|(s, d)| Event::House(s, d)),
        1 => prop_oneof![interval(), Just(0i64), Just(-1i64)].prop_map(Event::Interval),
        1 => gap(i).prop_map(Event::Start),
        1 => (-1_000_000_000i64..=1_000_000_000, any::<i32>())
            .prop_map(|(index, carry)| Event::Book(index, carry)),
        1 => (
            -(1i64 << 50)..=(1i64 << 50),
            any::<i32>(),
            -(1i128 << 40)..=(1i128 << 40),
            0..=(1u64 << 20),
        )
            .prop_map(|(i, c, u, n)| Event::Apply(i, c, u, n)),
        1 => (0..=(1u64 << 40), -(1i64 << 36)..=(1i64 << 36), any::<u32>())
            .prop_map(|(m, r, s)| Event::Units(m, r, s)),
    ]
    .boxed()
}

fn any_case() -> impl Strategy<Value = Case> {
    market().prop_flat_map(|m| {
        let events = prop::collection::vec(event(&m), 0..=MOST_EVENTS);
        (Just(m), any::<bool>(), events).prop_map(|(market, guarded, events)| Case {
            market,
            guarded,
            events,
        })
    })
}

/// `pause_schedule_counterexample`'s market, its clock started at 0: one basis point per
/// eight hours, the step due at 100, the mark published at 100 and usable for 60 seconds.
fn pause_example() -> Market {
    Market {
        interval: 100,
        mark: 1_000_000_000,
        age: -100,
        max_age: 60,
        healthy: true,
        rate: FundingRateParams {
            base_micro_bp: 1_000_000,
            skew_max_micro_bp: 0,
            scale_atoms: 1,
            mult_ppm: 1_000_000,
            cap_bps: 100,
        },
        house: 0,
    }
}

/// The exchange pauses at 90, resumes at 91 and pauses at 92, with a settle at 95 and 100,
/// and with one more at 89 when `early`.
fn pause_schedule(early: bool) -> Vec<Event> {
    let mut events = Vec::new();
    let mut at = 0;
    let mut to = |t: i64| {
        let gap = t - at;
        at = t;
        gap
    };
    if early {
        events.push(Event::Settle(to(89)));
    }
    for t in [90, 91, 92] {
        events.push(Event::ExchangePause(to(t)));
    }
    events.push(Event::Settle(to(95)));
    events.push(Event::Settle(to(100)));
    events
}

fn pause_case(guarded: bool, early: bool) -> Case {
    Case {
        market: pause_example(),
        guarded,
        events: pause_schedule(early),
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_funding_clock_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "funding clock");
    let late = run_from(&binary, &pause_case(false, false), 0).unwrap();
    let early = run_from(&binary, &pause_case(false, true), 0).unwrap();
    assert_eq!((late, early), (3, 312), "pause_schedule_counterexample");
    let resumed_late = run_from(&binary, &pause_case(true, false), 0).unwrap();
    let resumed_early = run_from(&binary, &pause_case(true, true), 0).unwrap();
    assert_eq!(
        resumed_late, resumed_early,
        "a guarded resume charges the same"
    );
    let vectors = [
        ("no interval", vec![Event::Interval(0), Event::Settle(10)]),
        ("a step at its end exactly", vec![Event::Settle(100)]),
        ("a thousand steps at once", vec![Event::Settle(100_000)]),
        (
            "settle in the past",
            vec![Event::Settle(150), Event::SettleEarlier(120)],
        ),
        (
            "a session closed for a step",
            vec![
                Event::Session(10),
                Event::Settle(300),
                Event::Session(5),
                Event::Settle(300),
            ],
        ),
        (
            "stale then fresh mark",
            vec![
                Event::Mark(5, 500),
                Event::Settle(250),
                Event::Mark(5, 0),
                Event::Settle(100),
            ],
        ),
        (
            "house moves mid step",
            vec![
                Event::House(30, 1_000),
                Event::House(30, -3_000),
                Event::Settle(200),
            ],
        ),
        (
            "carry at its edge",
            vec![
                Event::Book(-7, 65_535),
                Event::Settle(500),
                Event::Book(7, -65_535),
            ],
        ),
    ];
    let market = Market {
        interval: 100,
        mark: 150_000_000,
        age: 0,
        max_age: 60,
        healthy: true,
        rate: pause_example().rate,
        house: -500,
    };
    for (name, events) in vectors {
        let case = Case {
            market: market.clone(),
            guarded: true,
            events,
        };
        run_case(&binary, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_funding_clock_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "funding clock");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&binary, &case)
                .map_err(|why| TestCaseError::fail(format!("{why}\nmarket {:?}", case.market)))
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    for class in [CHARGED, FEW_CHANGES, MANY_CHANGES, NO_INTERVAL, IN_THE_PAST] {
        assert!(SETTLES.counted(class) > 0, "no settle of class {class}");
    }
}
