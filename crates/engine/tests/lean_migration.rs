//! The move to the next layout against the Lean model of it. The model is an executable that
//! reads one operation per line from stdin and answers each with its result, then the state
//! on a second line (protocol at the top of `lean/MigrationMain.lean`).
//!
//! The engine side is the current layout's seats, markets, a real trigger book per market
//! id, custody and the pause flag, with the move driven through the engine's `Migration`,
//! `Census`, `clear_triggers`, `require_no_trigger`, `meter_at_switch` and
//! `Migration::require_switch`, in the order `v4_migration.rs` calls them: the count reads
//! its window on a copy of the census and record, checks the trigger books, then ends or
//! records the census, and keeps nothing when any check refuses. The program's gate is the
//! test's: a current layout operation is `LayoutNotActive` unless the current layout runs,
//! and a move operation unless it is frozen.
//!
//! Each case builds an exchange (at least one perp market, seats holding paired positions
//! so the lots match the open interest, or off by one, with spot tags, collateral, spot
//! balances and now and then an overflow or isolated byte or a slot tagged with a market id
//! at which no market exists), then runs the move's script with steps dropped and any
//! operations of either layout put anywhere: freezes, clears, counts of any size, the six
//! builds, the meter, the switch, aborts, pauses, custody, funding, seat changes and
//! trigger records. Custody and the meter cap are drawn around what the seats are owed.
//!
//! How the model's operations are sent to the engine:
//!
//! - `build <part>`: 0 the root record and statistics (with the markets it names), 1 the
//!   risk pages, 2 the pool pages, 3 the sidecar with the pool on, 4 each perp's heap at two
//!   entries a seat, 5 each perp's extension. `meter` also writes the deposit cursor.
//! - A trigger is a take profit, then a stop loss, of the seat on the perp's book; a third
//!   record for the same seat and market is not expressible and is not sent.
//! - A switch before the root record exists is refused by the program's account loader
//!   before `require_switch`; the test answers the model's `MigrationIncomplete` for it.
//! - The census reads the markets the exchange lists, as the model does; the program reads
//!   them from the root record step, which its count waits for.
//!
//! Not covered: the program's account checks (loader, derivation, ledger busy) and its
//! count's wait for the root record step, the statistics carried, the deposit cursor, and
//! an exchange with no perp market.
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_MIGRATION` set to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::{perp_params, MARK, START};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_MIGRATION";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_migration.txt";
const CASES: u32 = 800;
const MOST_SEATS: u32 = 40;
const MOST_MARKETS: usize = 4;
const PARTS: u8 = 6;
const TOKEN: usize = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Current,
    Frozen,
    Next,
}

#[derive(Clone, Copy, Debug, Default)]
struct SlotSpec {
    tag: u8,
    base: i64,
    quote: i64,
    checkpoint: i64,
    lots: u64,
    orders: u8,
}

#[derive(Clone, Debug, Default)]
struct SeatSpec {
    open: bool,
    collateral: i64,
    available: u64,
    locked: u64,
    overflow: u8,
    isolated: u8,
    slots: Vec<SlotSpec>,
}

#[derive(Clone, Debug)]
enum Step {
    Seat(SeatSpec),
    /// Sets the collateral of the seat at this index (taken modulo the seats).
    Reseat(usize, i64),
    Market(bool, i64, u64),
    /// Sets the funding index of the market at this index, keeping its open interest.
    Fund(usize, i64),
    /// A trigger record on the perp at this index of the perps and the seat at this index.
    Trigger(usize, usize),
    Pause(bool),
    /// Custody at what the seats are owed now plus this, never below zero.
    Custody(i64),
    Freeze,
    Clear(u8),
    Build(u8),
    Count(u32),
    /// The meter cap at what the census booked plus this, never below zero.
    Meter(i64),
    Switch,
    Abort,
}

struct Rig {
    seats: Vec<Seat>,
    markets: Vec<(bool, i64, u64)>,
    books: Vec<Vec<u64>>,
    triggers: Vec<(u8, u32)>,
    custody: u64,
    paused: bool,
    layout: Layout,
    record: Migration,
    census: Census,
    built: u8,
    meter: Option<Meter>,
}

fn seat_of(spec: &SeatSpec) -> Seat {
    let mut seat = Seat::zeroed();
    if spec.open {
        seat.status = SEAT_OPEN;
    }
    seat.collateral = spec.collateral;
    seat.spot[TOKEN] = TokenBalance {
        available: spec.available,
        locked: spec.locked,
    };
    seat.overflow_count = spec.overflow;
    seat.isolated = spec.isolated;
    for (at, slot) in spec.slots.iter().enumerate().take(SEAT_SLOTS) {
        seat.slot_markets[at] = slot.tag;
        seat.slot_orders[at] = slot.orders;
        seat.perp[at] = PerpSlot {
            base: slot.base,
            quote: slot.quote,
            funding_checkpoint: slot.checkpoint,
            open_bid_lots: slot.lots,
            open_ask_lots: 0,
        };
    }
    seat
}

fn seat_line(spec: &SeatSpec) -> String {
    let mut line = format!(
        "{} {} {} {} {} {}",
        u8::from(spec.open),
        spec.collateral,
        spec.available,
        spec.locked,
        spec.overflow,
        spec.isolated
    );
    for s in spec.slots.iter().take(SEAT_SLOTS) {
        let slot = format!(
            " {}:{}:{}:{}:{}:{}",
            s.tag, s.base, s.quote, s.checkpoint, s.lots, s.orders
        );
        line.push_str(&slot);
    }
    line
}

/// A refusal by the program's layout gate, or by the engine.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    LayoutNotActive,
    Engine(EngineError),
}

impl From<EngineError> for Refused {
    fn from(error: EngineError) -> Refused {
        Refused::Engine(error)
    }
}

type Outcome = Result<(), Refused>;

fn done(result: &Outcome) -> String {
    match result {
        Ok(()) => "ok".into(),
        Err(Refused::LayoutNotActive) => "err LayoutNotActive".into(),
        Err(Refused::Engine(error)) => format!("err {error:?}"),
    }
}

/// The trigger request of `kind` for a long of the seat `plain` holds.
fn request(kind: Kind) -> TriggerInput {
    let (trigger_price, worst_price) = match kind {
        Kind::TakeProfit => (MARK + 100, MARK + 50),
        Kind::StopLoss => (MARK - 50, MARK - 100),
    };
    TriggerInput {
        kind,
        trigger_price,
        worst_price,
        size: TriggerSize::WholePosition,
        expiry: 0,
        secret: [9; 16],
    }
}

impl Rig {
    fn new() -> Rig {
        let books = (0..MARKETS)
            .map(|market| {
                let mut mem = vec![0u64; book_len(MOST_SEATS as usize).unwrap().div_ceil(8)];
                let id = u8::try_from(market).unwrap();
                TriggerBook::init(bytemuck::cast_slice_mut(&mut mem), id, MOST_SEATS).unwrap();
                mem
            })
            .collect();
        Rig {
            seats: Vec::new(),
            markets: Vec::new(),
            books,
            triggers: Vec::new(),
            custody: 0,
            paused: false,
            layout: Layout::Current,
            record: Migration::zeroed(),
            census: Census::zeroed(),
            built: 0,
            meter: None,
        }
    }

    fn book(&mut self, market: u8) -> TriggerBook<'_> {
        TriggerBook::open(bytemuck::cast_slice_mut(
            &mut self.books[usize::from(market)],
        ))
        .unwrap()
    }

    fn perps(&self) -> Vec<u8> {
        (0u8..)
            .zip(&self.markets)
            .filter(|(_, market)| market.0)
            .map(|(id, _)| id)
            .collect()
    }

    fn mask(&self, perps_only: bool) -> u8 {
        (0..self.markets.len())
            .filter(|at| !perps_only || self.markets[*at].0)
            .fold(0u8, |mask, at| mask | (1 << at))
    }

    fn funding(&self) -> (FundingIndices, OpenInterest) {
        let mut funding = [None; MARKETS];
        let mut open_interest = [None; MARKETS];
        for (at, (perp, index, oi)) in self.markets.iter().enumerate() {
            if *perp {
                funding[at] = Some(*index);
                open_interest[at] = Some(*oi);
            }
        }
        (funding, open_interest)
    }

    /// What the seats are owed now, or nothing when a seat cannot be read.
    fn owed(&self) -> Option<i128> {
        let mut census = Census::new(u32::try_from(self.seats.len()).unwrap());
        let (funding, _) = self.funding();
        for seat in &self.seats {
            census.read(seat, self.mask(false), &funding, TOKEN).ok()?;
        }
        Some(census.owed())
    }

    /// Whether every part but the heaps is built and the meter written, so that a switch
    /// refused misses the heap step alone.
    fn heaps_alone_missing(&self) -> bool {
        let heaps = 1u8 << 4;
        self.built == ((1u8 << PARTS) - 1) & !heaps && self.meter.is_some()
    }

    /// Whether a count of `n` seats refused only for a slot tagged with a market id at
    /// which no market exists: its window reads once every id names a market.
    fn refused_for_a_tag_alone(&self, n: u32) -> bool {
        let (funding, _) = self.funding();
        let mut census = self.census;
        let from = census.cursor;
        let to = from.saturating_add(n).min(self.record.seats);
        self.seats[from as usize..to as usize]
            .iter()
            .all(|seat| census.read(seat, u8::MAX, &funding, TOKEN).is_ok())
    }

    fn current(&self) -> Outcome {
        match self.layout {
            Layout::Current => Ok(()),
            _ => Err(Refused::LayoutNotActive),
        }
    }

    fn frozen(&self) -> Outcome {
        match self.layout {
            Layout::Frozen => Ok(()),
            _ => Err(Refused::LayoutNotActive),
        }
    }

    fn count(&mut self, n: u32) -> Outcome {
        self.frozen()?;
        if !(1..=u32::from(COUNT_SEATS_PER_CALL)).contains(&n) {
            return Err(EngineError::MigrationCountRange.into());
        }
        self.record.require_cleared()?;
        let (mut census, mut record) = (self.census, self.record);
        if census.seats != record.seats || census.cursor != record.counted {
            return Err(EngineError::MigrationStepOrder.into());
        }
        let (markets, (funding, open_interest)) = (self.mask(false), self.funding());
        let from = census.cursor;
        let to = from.saturating_add(n).min(record.seats);
        let window = &self.seats[from as usize..to as usize];
        if window.is_empty() {
            return Err(EngineError::MigrationStepOrder.into());
        }
        for seat in window {
            census.read(seat, markets, &funding, TOKEN)?;
        }
        for market in self.perps() {
            let book = self.book(market);
            for seat in from..to {
                require_no_trigger(&book, seat)?;
            }
        }
        if census.cursor == census.seats {
            record.finish_census(&mut census, &open_interest)?;
        } else {
            record.record_count(&census);
        }
        (self.census, self.record) = (census, record);
        Ok(())
    }

    fn clear(&mut self, market: u8) -> Outcome {
        self.frozen()?;
        let Some((from, to)) = self.record.clear_window(market)? else {
            return Ok(());
        };
        clear_triggers(&mut self.book(market), from, to)
            .unwrap_or_else(|why| panic!("clear_triggers refused {why:?}"));
        self.triggers
            .retain(|(m, seat)| !(*m == market && (from..to).contains(seat)));
        Ok(self.record.record_cleared(market, to)?)
    }

    fn build(&mut self, part: u8) -> Outcome {
        self.frozen()?;
        let seats = self.record.seats;
        let (markets, perps) = (self.mask(false), self.perps());
        let record = &mut self.record;
        match part {
            0 => {
                record.steps |= STEP_ROOT4 | STEP_STATS4;
                record.markets = markets;
            }
            1 => record.risk_pages = RISK_PAGES_ALL,
            2 => {
                for page in 1..=u32::try_from(HOME_PAGES).unwrap() {
                    let homed = homed_seats(page, seats)?;
                    record.record_page(page, homed, homed)?;
                }
            }
            3 => {
                record.sidecar_rows = seats;
                record.steps |= STEP_SIDECAR;
            }
            4 => {
                for market in perps {
                    record.record_heap(market, seats * PLACES_PER_SEAT)?;
                }
            }
            _ => record.exts = record.perps,
        }
        self.built |= 1 << part;
        Ok(())
    }

    fn meter(&mut self, cap: u64) -> Outcome {
        self.frozen()?;
        if !self.record.is_counted() {
            return Err(EngineError::MigrationStepOrder.into());
        }
        let meter = meter_at_switch(self.record.booked, cap)?;
        if self.custody < self.record.booked {
            return Err(EngineError::MigrationCustodyShort.into());
        }
        self.meter = Some(meter);
        self.record.steps |= STEP_CURSOR | STEP_METER;
        Ok(())
    }

    fn switch(&mut self) -> Outcome {
        self.frozen()?;
        if self.built & 1 == 0 {
            return Err(EngineError::MigrationIncomplete.into());
        }
        let zero = Meter::zeroed();
        let built = |part: u8| self.built & (1 << part) != 0;
        let perps = self.mask(true);
        let at = Switch {
            paused: self.paused,
            seats: u32::try_from(self.seats.len()).unwrap(),
            perps,
            created_mask: u64::from(self.mask(false)),
            perp_mask: u64::from(perps),
            market_ext_mask: if built(5) { u64::from(perps) } else { 0 },
            gates: 0,
            pool_on: built(3),
            published_heaps: self.record.heap_capacity,
            meter: self.meter.as_ref().unwrap_or(&zero),
            custody: self.custody,
        };
        self.record.require_switch(&at)?;
        self.layout = Layout::Next;
        Ok(())
    }

    fn state_line(&mut self) -> Result<String, String> {
        for market in self.perps() {
            for seat in 0..MOST_SEATS {
                let listed = self
                    .triggers
                    .iter()
                    .filter(|t| **t == (market, seat))
                    .count();
                let book = self.book(market);
                let held = [Kind::TakeProfit, Kind::StopLoss]
                    .iter()
                    .filter(|kind| book.record(seat, **kind).is_some())
                    .count();
                if listed != held {
                    return Err(format!(
                        "book {market} seat {seat}: {held} records, {listed} listed"
                    ));
                }
            }
        }
        let (r, c) = (&self.record, &self.census);
        let layout = match self.layout {
            Layout::Current => "current",
            Layout::Frozen => "frozen",
            Layout::Next => "next",
        };
        let cap = self
            .meter
            .map_or("-".to_string(), |meter| meter.cap.to_string());
        let cleared = (r.cleared & self.mask(true)).count_ones();
        let mut line = format!(
            "state {layout} {} {} {} {} {} {} {} {} {} {} {cap} {cleared}",
            u8::from(self.paused),
            self.custody,
            r.seats,
            c.cursor,
            u8::from(c.is_finished()),
            c.owed(),
            c.collateral(),
            c.fees,
            c.insurance,
            r.booked
        );
        for at in 0..self.markets.len() {
            line.push_str(&format!(" m{at}:{}:{}", c.long[at], c.short[at]));
        }
        for (market, seat) in &self.triggers {
            line.push_str(&format!(" t{market}:{seat}"));
        }
        Ok(line)
    }
}

/// Switches, aborts, counts that read part of the ledger, clears that left records on
/// other seats, and refusals for an unconvertible seat, a tag naming no market, a sum off,
/// a cap below the sum, custody short, and a switch missing the heap step alone. A live
/// trigger at the count is out of reach: the count waits for every perp to be cleared,
/// which drops every record.
static REACHED: ClassCounts<10> = ClassCounts::new();
const SWITCHED: usize = 0;
const ABORTED: usize = 1;
const PART_COUNTED: usize = 2;
const UNCONVERTIBLE: usize = 3;
const SUM_MISMATCH: usize = 4;
const CAP_BELOW: usize = 5;
const CUSTODY_SHORT: usize = 6;
const HEAPS_MISSING: usize = 7;
const CLEARED_SOME: usize = 8;
const UNNAMED_TAG: usize = 9;

fn classify(step: &Step, result: &Outcome, rig: &Rig) {
    let class = match (step, result) {
        (Step::Switch, Ok(())) => SWITCHED,
        (Step::Abort, Ok(())) => ABORTED,
        (Step::Count(_), Ok(())) if !rig.census.is_finished() => PART_COUNTED,
        (Step::Clear(_), Ok(())) if !rig.triggers.is_empty() => CLEARED_SOME,
        (Step::Switch, Err(Refused::Engine(EngineError::MigrationIncomplete)))
            if rig.heaps_alone_missing() =>
        {
            HEAPS_MISSING
        }
        (Step::Count(n), Err(Refused::Engine(EngineError::MigrationSeatUnconvertible)))
            if rig.refused_for_a_tag_alone(*n) =>
        {
            UNNAMED_TAG
        }
        (_, Err(Refused::Engine(error))) => match error {
            EngineError::MigrationSeatUnconvertible => UNCONVERTIBLE,
            EngineError::MigrationSumMismatch => SUM_MISMATCH,
            EngineError::MigrationCapBelowBooked => CAP_BELOW,
            EngineError::MigrationCustodyShort => CUSTODY_SHORT,
            _ => return,
        },
        _ => return,
    };
    REACHED.count(class);
}

/// Runs `step` on the engine: the line for the model and the engine's answer, or nothing
/// when the step is not sent.
fn run_engine(rig: &mut Rig, step: &Step) -> Option<(String, String)> {
    let (line, result) = match step {
        Step::Seat(spec) => {
            let result = rig.current();
            if result.is_ok() {
                rig.seats.push(seat_of(spec));
            }
            (format!("seat {}", seat_line(spec)), result)
        }
        Step::Reseat(at, collateral) => {
            if rig.seats.is_empty() {
                return None;
            }
            let at = at % rig.seats.len();
            let mut seat = rig.seats[at];
            seat.collateral = *collateral;
            let result = rig.current();
            if result.is_ok() {
                rig.seats[at] = seat;
            }
            let spec = spec_of(&seat);
            (format!("reseat {at} {}", seat_line(&spec)), result)
        }
        Step::Market(perp, funding, oi) => {
            if rig.markets.len() >= MOST_MARKETS {
                return None;
            }
            let result = rig.current();
            if result.is_ok() {
                rig.markets.push((*perp, *funding, *oi));
            }
            (format!("market {} {funding} {oi}", u8::from(*perp)), result)
        }
        Step::Fund(at, funding) => {
            if rig.markets.is_empty() {
                return None;
            }
            let at = at % rig.markets.len();
            let oi = rig.markets[at].2;
            let result = rig.current();
            if result.is_ok() {
                rig.markets[at].1 = *funding;
            }
            (format!("fund {at} {funding} {oi}"), result)
        }
        Step::Trigger(perp, seat) => {
            let perps = rig.perps();
            if perps.is_empty() || rig.seats.is_empty() {
                return None;
            }
            let market = perps[perp % perps.len()];
            let seat = u32::try_from(seat % rig.seats.len()).unwrap();
            if seat >= MOST_SEATS {
                return None;
            }
            let free = [Kind::TakeProfit, Kind::StopLoss]
                .into_iter()
                .find(|kind| rig.book(market).record(seat, *kind).is_none())?;
            let result = rig.current();
            if result.is_ok() {
                let mut plain = Seat::zeroed();
                plain.owner = [0x77; 32];
                plain.status = SEAT_OPEN;
                plain.slot_markets[0] = market + 1;
                plain.perp[0].base = 100;
                let trader = Trader {
                    seat,
                    owner: &plain.owner,
                };
                let params = perp_params(market);
                rig.book(market)
                    .set_trigger(trader, &plain, &params, Some(MARK), START, &request(free))
                    .unwrap();
                rig.triggers.push((market, seat));
            }
            (format!("trigger {market} {seat}"), result)
        }
        Step::Pause(on) => {
            let result = rig.current();
            if result.is_ok() {
                rig.paused = *on;
            }
            (format!("pause {}", u8::from(*on)), result)
        }
        Step::Custody(extra) => {
            let owed = rig.owed().unwrap_or(0);
            let custody = u64::try_from((owed + i128::from(*extra)).max(0)).unwrap();
            let result = rig.current();
            if result.is_ok() {
                rig.custody = custody;
            }
            (format!("custody {custody}"), result)
        }
        Step::Freeze => {
            let result = rig.current().and_then(|()| {
                if !rig.paused {
                    return Err(EngineError::MigrationNotPaused.into());
                }
                let seats = u32::try_from(rig.seats.len()).unwrap();
                rig.record = rig.record.freeze(seats, rig.mask(true))?;
                rig.census = Census::new(seats);
                (rig.built, rig.meter, rig.layout) = (0, None, Layout::Frozen);
                Ok(())
            });
            ("freeze".into(), result)
        }
        Step::Clear(market) => (format!("clear {market}"), rig.clear(*market)),
        Step::Build(part) => (format!("build {part}"), rig.build(*part)),
        Step::Count(n) => (format!("count {n}"), rig.count(*n)),
        Step::Meter(extra) => {
            let cap =
                u64::try_from((i128::from(rig.record.booked) + i128::from(*extra)).max(0)).unwrap();
            (format!("meter {cap}"), rig.meter(cap))
        }
        Step::Switch => ("switch".into(), rig.switch()),
        Step::Abort => {
            let result = rig.frozen();
            if result.is_ok() {
                rig.layout = Layout::Current;
            }
            ("abort".into(), result)
        }
    };
    classify(step, &result, rig);
    Some((line, done(&result)))
}

fn spec_of(seat: &Seat) -> SeatSpec {
    SeatSpec {
        open: seat.status == SEAT_OPEN,
        collateral: seat.collateral,
        available: seat.spot[TOKEN].available,
        locked: seat.spot[TOKEN].locked,
        overflow: seat.overflow_count,
        isolated: seat.isolated,
        slots: (0..SEAT_SLOTS)
            .map(|at| SlotSpec {
                tag: seat.slot_markets[at],
                base: seat.perp[at].base,
                quote: seat.perp[at].quote,
                checkpoint: seat.perp[at].funding_checkpoint,
                lots: seat.perp[at].open_bid_lots,
                orders: seat.slot_orders[at],
            })
            .collect(),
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

fn run(binary: &str, steps: &[Step]) -> Result<Rig, String> {
    let mut model = LeanProcess::start(binary)?;
    let mut rig = Rig::new();
    for (at, step) in steps.iter().enumerate() {
        let Some((line, ours)) = run_engine(&mut rig, step) else {
            continue;
        };
        let (theirs, state) = model.ask(&line)?;
        if ours != theirs {
            return Err(format!(
                "step {at} {line}: engine {ours:?}, model {theirs:?}"
            ));
        }
        let engine = rig
            .state_line()
            .map_err(|why| format!("step {at} {line}: {why}"))?;
        if engine != state {
            return Err(format!(
                "step {at} {line}: state: engine {engine:?}, model {state:?}"
            ));
        }
    }
    Ok(rig)
}

/// The exchange: markets, then seats holding positions paired long against short, `base`
/// lots each, so every perp's open interest is its long lots, or off by one.
fn exchange() -> impl Strategy<Value = Vec<Step>> {
    let market = (prop::bool::weighted(0.75), -100..=100i64);
    let seat = (
        prop_oneof![6 => 0..=1_000_000i64, 1 => -1_000_000..=0i64],
        (0..=100_000u64, 0..=10_000u64),
        prop_oneof![400 => Just((0u8, 0u8)), 1 => Just((1, 0)), 1 => Just((0, 1))],
        prop::collection::vec(
            (-10_000..=10_000i64, -100..=100i64, 0..=5u64, 0..=3u8),
            MOST_MARKETS,
        ),
        prop::bool::weighted(0.9),
        prop_oneof![200 => Just(None), 1 => (0..MARKETS, 0..=3u8).prop_map(Some)],
    );
    (
        prop::collection::vec(market, 1..=MOST_MARKETS),
        prop::collection::vec(seat, 2..=MOST_SEATS as usize),
        prop::collection::vec((0..MOST_MARKETS, 1..=100i64, 0..64usize, 0..64usize), 0..=8),
        prop::collection::vec(prop_oneof![20 => Just(0i64), 1 => -1..=1i64], MOST_MARKETS),
        prop::bool::weighted(0.05),
    )
        .prop_map(|(mut markets, seats, pairs, skews, dirty_spot)| {
            markets[0].0 = true;
            let mut bases = vec![[0i64; MOST_MARKETS]; seats.len()];
            for (market, base, long, short) in pairs {
                let (long, short) = (long % seats.len(), short % seats.len());
                if markets.get(market).is_some_and(|m| m.0) && long != short {
                    bases[long][market] += base;
                    bases[short][market] -= base;
                }
            }
            let mut steps = Vec::new();
            for (at, (perp, funding)) in markets.iter().enumerate() {
                let oi: i64 = bases.iter().map(|b| b[at].max(0)).sum();
                let oi = u64::try_from((oi + skews[at]).max(0)).unwrap();
                steps.push(Step::Market(*perp, *funding, if *perp { oi } else { 0 }));
            }
            for (
                index,
                (collateral, (available, locked), (overflow, isolated), slots, open, unnamed),
            ) in seats.into_iter().enumerate()
            {
                let mut spec = SeatSpec {
                    open,
                    collateral,
                    available,
                    locked,
                    overflow,
                    isolated,
                    slots: Vec::new(),
                };
                for (market, (perp, _)) in markets.iter().enumerate() {
                    let (quote, checkpoint, lots, orders) = slots[market];
                    let base = bases[index][market];
                    let tag = u8::try_from(market + 1).unwrap();
                    let slot = if *perp && (base != 0 || orders > 0) {
                        SlotSpec {
                            tag,
                            base,
                            quote: if base == 0 { 0 } else { quote },
                            checkpoint,
                            lots,
                            orders,
                        }
                    } else if !*perp && orders > 0 {
                        let lots = if dirty_spot { lots.max(1) } else { 0 };
                        SlotSpec {
                            tag,
                            lots,
                            orders,
                            ..SlotSpec::default()
                        }
                    } else {
                        continue;
                    };
                    spec.slots.push(slot);
                }
                if let Some((gap, orders)) = unnamed {
                    let id = markets.len() + gap % (MARKETS - markets.len());
                    let tag = u8::try_from(id + 1).unwrap();
                    spec.slots.push(SlotSpec {
                        tag,
                        orders,
                        ..SlotSpec::default()
                    });
                }
                steps.push(Step::Seat(spec));
            }
            steps
        })
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        2 => any::<bool>().prop_map(Step::Pause),
        2 => Just(Step::Freeze),
        3 => (0..=9u8).prop_map(Step::Clear),
        3 => (0..PARTS).prop_map(Step::Build),
        3 => prop_oneof![Just(0u32), 1..=12u32, Just(40), Just(1_024), Just(1_025)].prop_map(Step::Count),
        2 => prop_oneof![Just(0i64), -2..=2i64, Just(1 << 40)].prop_map(Step::Meter),
        2 => Just(Step::Switch),
        2 => Just(Step::Abort),
        2 => prop_oneof![Just(0i64), -2..=2i64, Just(1 << 40)].prop_map(Step::Custody),
        3 => (0..4usize, 0..64usize).prop_map(|(m, s)| Step::Trigger(m, s)),
        1 => (0..4usize, -100..=100i64).prop_map(|(m, f)| Step::Fund(m, f)),
        1 => (0..64usize, -1_000..=1_000_000i64).prop_map(|(s, c)| Step::Reseat(s, c)),
        1 => (0..=1_000i64).prop_map(|c| Step::Seat(SeatSpec { open: true, collateral: c, ..SeatSpec::default() })),
        1 => (any::<bool>(), -100..=100i64, 0..=3u64).prop_map(|(p, f, oi)| Step::Market(p, f, oi)),
    ]
}

/// The move as an operator runs it, for an exchange whose perps are among the first
/// `MOST_MARKETS` ids.
fn script() -> Vec<Step> {
    let mut steps = vec![Step::Custody(0), Step::Pause(true), Step::Freeze];
    for market in 0..MOST_MARKETS {
        let market = u8::try_from(market).unwrap();
        steps.extend([Step::Clear(market), Step::Clear(market)]);
    }
    steps.push(Step::Count(MOST_SEATS));
    steps.extend((0..PARTS).map(Step::Build));
    steps.extend([Step::Meter(0), Step::Switch]);
    steps
}

fn any_case() -> impl Strategy<Value = Vec<Step>> {
    let kept = prop::collection::vec(prop::bool::weighted(0.92), script().len());
    let extra = prop::collection::vec((0..=script().len(), any_step()), 0..=12);
    (exchange(), kept, extra).prop_map(|(mut steps, kept, extra)| {
        let mut moved: Vec<Option<Step>> = script()
            .into_iter()
            .zip(kept)
            .map(|(step, keep)| keep.then_some(step))
            .collect();
        for (at, step) in extra.into_iter().rev() {
            moved.insert(at.min(moved.len()), Some(step));
        }
        steps.extend(moved.into_iter().flatten());
        steps
    })
}

fn long(market: u8, base: i64) -> SlotSpec {
    SlotSpec {
        tag: market + 1,
        base,
        ..SlotSpec::default()
    }
}

fn plain(collateral: i64, slots: Vec<SlotSpec>) -> Step {
    Step::Seat(SeatSpec {
        open: true,
        collateral,
        slots,
        ..SeatSpec::default()
    })
}

/// Fee seat, insurance seat and two traders on one perp: 5 lots long against 5 short.
fn small() -> Vec<Step> {
    vec![
        Step::Market(true, 10, 5),
        plain(70, vec![]),
        plain(30, vec![]),
        plain(1_000, vec![long(0, 5)]),
        plain(1_000, vec![long(0, -5)]),
    ]
}

fn then(mut first: Vec<Step>, rest: Vec<Step>) -> Vec<Step> {
    first.extend(rest);
    first
}

/// Named sequences for the edges the model's theorems single out.
fn vectors() -> Vec<(&'static str, Vec<Step>)> {
    use Step::*;
    let move_all = || then(script(), vec![]);
    vec![
        ("the whole move", then(small(), move_all())),
        (
            "a freeze while running",
            then(small(), vec![Freeze, Pause(true), Freeze, Freeze]),
        ),
        (
            "the current layout is shut while frozen",
            then(
                small(),
                vec![
                    Pause(true),
                    Freeze,
                    Pause(false),
                    Custody(5),
                    Trigger(0, 2),
                    Market(true, 0, 0),
                    Fund(0, 3),
                    Reseat(2, 1),
                    Abort,
                    Pause(false),
                ],
            ),
        ),
        (
            "an abort gives every account back",
            then(
                small(),
                vec![
                    Trigger(0, 2),
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Count(4),
                    Abort,
                    Pause(false),
                    Trigger(0, 3),
                    Fund(0, 11),
                    Pause(true),
                    Freeze,
                    Count(4),
                    Clear(0),
                    Count(4),
                ],
            ),
        ),
        (
            "every record is dropped by the clear before the count",
            then(
                small(),
                vec![
                    Trigger(0, 3),
                    Trigger(0, 3),
                    Trigger(0, 1),
                    Pause(true),
                    Freeze,
                    Count(4),
                    Clear(1),
                    Clear(0),
                    Count(1),
                    Count(1),
                    Count(2),
                ],
            ),
        ),
        (
            "a count past the last seat and of none",
            then(
                small(),
                vec![
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Count(0),
                    Count(1_025),
                    Count(1_024),
                    Count(1),
                ],
            ),
        ),
        (
            "an unconvertible seat stops the count where it stands",
            then(
                small(),
                vec![
                    Seat(SeatSpec {
                        open: true,
                        overflow: 1,
                        ..SeatSpec::default()
                    }),
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Count(2),
                    Count(3),
                    Count(1),
                ],
            ),
        ),
        (
            "open interest off by one",
            then(
                vec![Market(true, 0, 6)],
                then(small()[1..].to_vec(), move_all()),
            ),
        ),
        (
            "custody one atom short",
            then(small(), then(vec![Custody(-1)], move_all()[1..].to_vec())),
        ),
        (
            "a cap one below the sum",
            then(
                small(),
                vec![
                    Custody(0),
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Count(9),
                    Meter(-1),
                    Meter(0),
                    Switch,
                ],
            ),
        ),
        (
            "a switch with a part missing",
            then(
                small(),
                vec![
                    Custody(0),
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Count(9),
                    Build(0),
                    Build(1),
                    Build(3),
                    Build(4),
                    Build(5),
                    Meter(0),
                    Switch,
                    Build(2),
                    Switch,
                    Switch,
                    Abort,
                ],
            ),
        ),
        (
            "a spot tag with nothing on it",
            then(
                vec![Market(true, 0, 0), Market(false, 0, 0)],
                vec![
                    plain(
                        0,
                        vec![SlotSpec {
                            tag: 2,
                            orders: 2,
                            ..SlotSpec::default()
                        }],
                    ),
                    plain(
                        0,
                        vec![SlotSpec {
                            tag: 2,
                            lots: 1,
                            ..SlotSpec::default()
                        }],
                    ),
                    Pause(true),
                    Freeze,
                    Clear(0),
                    Clear(1),
                    Count(1),
                    Count(1),
                ],
            ),
        ),
        (
            "a negative sum",
            then(
                vec![Market(true, 0, 0)],
                vec![plain(-1, vec![]), Pause(true), Freeze, Clear(0), Count(1)],
            ),
        ),
        (
            "clears in windows of 32 seats",
            then(
                vec![Market(true, 0, 0)],
                then(
                    (0..33).map(|c| plain(c, vec![])).collect(),
                    vec![
                        Trigger(0, 32),
                        Trigger(0, 31),
                        Pause(true),
                        Freeze,
                        Clear(0),
                        Count(40),
                        Clear(0),
                        Clear(0),
                        Count(40),
                    ],
                ),
            ),
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_migration_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "migration");
    for (name, steps) in vectors() {
        run(&binary, &steps).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
    let moved = run(&binary, &then(small(), script())).unwrap();
    assert_eq!(
        (moved.layout, moved.record.booked),
        (Layout::Next, 2_100),
        "the whole move"
    );
}

/// A switch whose only missing step is the heaps is `MigrationIncomplete`, as the model
/// answers: no heap capacity recorded since the freeze is a step missing
/// (`Migration::require_switch` 3). A zeroed slot tagged with a market id below `MARKETS`
/// at which no market exists stops the count `MigrationSeatUnconvertible` on its seat, as
/// the model's `slotOk` refuses it (`Census::read`).
#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn a_switch_missing_its_heap_step_is_incomplete_and_a_tag_naming_no_market_is_unconvertible() {
    use Step::*;
    let binary = model_binary(VARIABLE, "migration");
    let heaps = then(
        small(),
        vec![
            Custody(0),
            Pause(true),
            Freeze,
            Clear(0),
            Count(9),
            Build(0),
            Build(1),
            Build(2),
            Build(3),
            Build(5),
            Meter(0),
            Switch,
        ],
    );
    let mut rig = run(&binary, &heaps).unwrap_or_else(|why| panic!("the heap step: {why}"));
    assert_eq!(rig.switch(), Err(EngineError::MigrationIncomplete.into()));
    let tag = vec![
        Market(true, 0, 0),
        plain(
            0,
            vec![SlotSpec {
                tag: 3,
                ..SlotSpec::default()
            }],
        ),
        Pause(true),
        Freeze,
        Clear(0),
        Count(1),
    ];
    let mut rig = run(&binary, &tag).unwrap_or_else(|why| panic!("a tag naming no market: {why}"));
    assert_eq!(
        rig.count(1),
        Err(EngineError::MigrationSeatUnconvertible.into())
    );
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_migration_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "migration");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&any_case(), |steps| {
            run(&binary, &steps)
                .map(|_| ())
                .map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let classes = [
        SWITCHED,
        ABORTED,
        PART_COUNTED,
        UNCONVERTIBLE,
        SUM_MISMATCH,
        CAP_BELOW,
        CUSTODY_SHORT,
        HEAPS_MISSING,
        CLEARED_SOME,
        UNNAMED_TAG,
    ];
    for class in classes {
        assert!(REACHED.counted(class) > 0, "no step of class {class}");
    }
}
