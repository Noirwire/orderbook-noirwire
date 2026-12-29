//! Exit firing against the Lean model of it (`lean/NoirWire/ExitFire.lean`). The model is an
//! executable that reads one operation per line from stdin and answers each with one line
//! (protocol at the top of `lean/ExitFireMain.lean`).
//!
//! One perp market with its heap and pool, three traders, a liquidity seat that quotes a
//! deep bid and ask one tick either side of the mark, and a seat that fills the traders'
//! resting orders. The traders trade against the quotes, set exits on their positions,
//! place resting orders that carry exits, have them filled or cancel them, and passes fire
//! at marks that move between 950 and 1,050. Every operation is sent to the engine and to
//! the model, and after each one every trader's position and live exits (`exit_views`:
//! kind, trigger, state, lots closed, lots armed, opening lots counted, size and share) must
//! agree, as must each answer: whether a set or an order's exits were refused, which order
//! a fill met, and how many records a pass fired and the lots they closed.
//!
//! The quotes are deep and every exit's worst price is far past the mark, so every close
//! fills in full, which the model assumes. The orders that carry exits rest between 830 and
//! 880 or between 1,120 and 1,170, never reached by the marks or the quotes, and the quotes
//! are taken off while one of them is filled, so that fill meets that order alone. A case
//! makes at most eight exits, so no pass runs short of its budgets for stale records and
//! chores, which the model leaves out. Not covered: partial fills and refused closes, the
//! retry lane, expiry, worst prices and bands, the minimum size, room refusals, and more
//! than one market.
//!
//! The tests are ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs them with `NOIRWIRE_LEAN_EXIT_FIRE` set to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::cell::RefCell;

const VARIABLE: &str = "NOIRWIRE_LEAN_EXIT_FIRE";
const REGRESSIONS: &str = "proptest-regressions/lean_exit_fire.txt";
const CASES: u32 = 400;
const RETRY: i64 = 10;
const HEAP_CAP: u32 = 64;
const PAGE_SLOTS: u32 = 64;
const TRADERS: usize = 3;
const TICK: u64 = 10;
const START: u64 = 1_000;
const DEPTH: u64 = 100_000;
const SECRET: [u8; 16] = [7; 16];
/// Exits a case makes at most.
const EXITS: usize = 8;
/// Orders carrying exits a case places at most, each at its own price.
const ORDERS: u64 = 6;

/// Passes that fired, passes that fired all the steps they were given, sets and orders
/// refused, exits armed by their order's fills, exits parked after closing all their fills
/// gave them, exits armed again by new fills after closing lots, and an order's exit left
/// without a record as best effort.
static REACHED: ClassCounts<8> = ClassCounts::new();
const FIRED: usize = 0;
const FIRED_ALL: usize = 1;
const SET_REFUSED: usize = 2;
const ORDER_REFUSED: usize = 3;
const ARMED_BY_FILLS: usize = 4;
const PARKED: usize = 5;
const REARMED: usize = 6;
const BEST_EFFORT: usize = 7;

fn page(slots: u32) -> Vec<u64> {
    let bytes = Pool::byte_len(slots as usize).unwrap();
    let mut storage = vec![0u64; bytes / 8];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage)).unwrap();
    pool.grow(slots).unwrap();
    pool.set_limits(u32::MAX, u32::MAX);
    storage
}

fn store<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
) -> OverflowStore<'a> {
    let mut supplied = pages
        .iter_mut()
        .map(|page| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()));
    let pages: [Option<&mut [u8]>; HOME_PAGES] = core::array::from_fn(|_| supplied.next());
    let mut store = OverflowStore::new(rows, pages, undo).unwrap();
    store.set_group_waits(GroupWaits::known(0));
    store
}

fn risks_of(w: &World) -> Vec<MarketRisk> {
    let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
    for market in &w.markets {
        risks[usize::from(market.params.market_id)] =
            MarketRisk::new(&market.params, &market.price, &market.book);
    }
    risks
}

fn env_of<'a>(w: &World, risks: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: true,
        max_steps: 8,
        markets: risks,
        hash: sha,
    }
}

/// A perp with no fee or funding, and bands wide enough for the resting orders to be
/// filled at any mark the cases reach.
fn market() -> MarketParams {
    MarketParams {
        taker_fee_bps: 0,
        funding_cap_bps: 0,
        im_bps: 3_000,
        band_bps: 2_500,
        ..perp_params(0)
    }
}

/// An order resting with exits on it, as the test placed it.
#[derive(Clone, Copy, Debug)]
struct Resting {
    seq: u64,
    seat: u32,
    bid: bool,
    price: u64,
    left: u64,
}

struct Rig {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heap: Vec<u8>,
    traders: Vec<u32>,
    quoter: u32,
    filler: u32,
    resting: Vec<Resting>,
    orders: u64,
    exits: usize,
}

impl Rig {
    fn new() -> Rig {
        let mut w = World::new(8, 16);
        let params = market();
        assert!(params.check().is_ok(), "{params:?}");
        w.add_market(params);
        let traders = (0..TRADERS)
            .map(|_| funded(&mut w, 1_000_000_000))
            .collect();
        let quoter = funded(&mut w, 1_000_000_000_000);
        let filler = funded(&mut w, 1_000_000_000_000);
        let mut heap = vec![0u8; TriggerHeap::byte_len(HEAP_CAP).unwrap()];
        TriggerHeap::init(&mut heap, HEAP_CAP).unwrap();
        let seats = w.seats.len();
        let mut rig = Rig {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(PAGE_SLOTS)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
            traders,
            quoter,
            filler,
            resting: Vec::new(),
            orders: 0,
            exits: 0,
        };
        rig.set_mark(START);
        rig
    }

    fn mark(&self) -> u64 {
        self.w.markets[0].price.price
    }

    fn base(&self, seat: u32) -> i64 {
        self.w.slot(seat, 0).base
    }

    fn place(&mut self, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = env_of(w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let mut view = w.markets[0].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            false,
            Some(&mut heap),
            &mut w.fills,
        )
    }

    /// The quoter takes its quotes off, or puts them back one tick either side of the mark.
    fn quotes(&mut self, on: bool) {
        self.w.cancel_all(0, self.quoter, 8).unwrap();
        if on {
            let mark = self.mark();
            let quoter = self.quoter;
            self.place(quoter, limit(Side::Bid, mark - TICK, DEPTH))
                .unwrap();
            self.place(quoter, limit(Side::Ask, mark + TICK, DEPTH))
                .unwrap();
        }
    }

    fn set_mark(&mut self, price: u64) {
        let now = self.w.now;
        self.w.markets[0].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
        self.quotes(true);
    }

    /// The trader buys (`lots` above zero) or sells from the quotes.
    fn trade(&mut self, seat: u32, lots: i64) {
        let mark = self.mark();
        let order = if lots > 0 {
            ioc(Side::Bid, mark + TICK, lots.unsigned_abs())
        } else {
            ioc(Side::Ask, mark - TICK, lots.unsigned_abs())
        };
        let outcome = self.place(seat, order).unwrap();
        assert_eq!(outcome.filled, lots.unsigned_abs());
        self.quotes(true);
    }

    fn set(&mut self, seat: u32, spec: ExitSpec) -> bool {
        let key = self.w.key(seat);
        let mark = Some(self.mark());
        let now = self.w.now;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        let set = set_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            mark,
            now,
            Trader { seat, owner: &key },
            &[spec],
            Some(&parents),
        )
        .unwrap();
        set.is_ok()
    }

    /// The trader's order with `specs` riding on it, judged before it runs and given its
    /// exits once it rests: its sequence, and for each spec whether it got a record, or
    /// was best effort, which an exit waiting for fills may not be. `None` when the exits
    /// were refused and nothing was placed.
    fn order(
        &mut self,
        seat: u32,
        order: NewOrder,
        specs: &[ExitSpec],
    ) -> Option<(u64, Vec<bool>)> {
        let key = self.w.key(seat);
        let mark = Some(self.mark());
        let now = self.w.now;
        let plan = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[0].as_mut();
            let parents = Parents::of(&view, now);
            check_attached(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader { seat, owner: &key },
                &order,
                specs,
                Some(&parents),
            )
            .unwrap()
        };
        let plan = plan.ok()?;
        let placed = self.place(seat, order).unwrap();
        assert_eq!(placed.filled, 0, "an order carrying exits rests in full");
        let seq = placed.resting_order_seq.expect("the order rests");
        let attached = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let mut view = self.w.markets[0].as_mut();
            attach_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &mut view,
                Trader { seat, owner: &key },
                specs,
                &plan,
                Some(seq),
            )
            .unwrap()
        };
        let made = attached
            .iter()
            .take(specs.len())
            .map(|exit| match exit {
                Ok(Some(_)) => true,
                Err(EngineError::HeapBestEffortFull) => false,
                other => panic!("an exit was not attached: {other:?}"),
            })
            .collect();
        Some((seq, made))
    }

    /// The filler takes `lots` of the best resting order on one side, with the quotes off.
    fn fill(&mut self, bid: bool, lots: u64) -> Option<u64> {
        let best = self
            .resting
            .iter()
            .enumerate()
            .filter(|(_, r)| r.bid == bid)
            .max_by_key(|(_, r)| if bid { r.price } else { u64::MAX - r.price })
            .map(|(at, r)| (at, *r))?;
        let (at, target) = best;
        let lots = lots.min(target.left);
        self.quotes(false);
        let side = if bid { Side::Ask } else { Side::Bid };
        let filler = self.filler;
        let outcome = self.place(filler, ioc(side, target.price, lots)).unwrap();
        assert_eq!(
            outcome.filled, lots,
            "the fill met the order it aimed at alone"
        );
        self.quotes(true);
        if lots == target.left {
            self.resting.remove(at);
        } else {
            self.resting[at].left -= lots;
        }
        Some(target.seq)
    }

    fn cancel(&mut self, seat: u32, seq: u64) {
        let key = self.w.key(seat);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[0].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cancel_order(
            &mut ledger,
            &mut view,
            Some(&mut store),
            Trader { seat, owner: &key },
            seq,
        )
        .unwrap();
    }

    fn fire(&mut self, max: usize) -> ExitPass {
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = env_of(w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let mut view = w.markets[0].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        fire_exits(
            &mut heap,
            &mut ledger,
            &mut view,
            &mut journal,
            &mut store,
            &env,
            Trading::Open,
            &mut w.fills,
            &FireRules {
                max,
                retry_delay: RETRY,
            },
            |_: &Fills, _: &PlaceOutcome| {},
        )
        .unwrap()
    }

    fn views(&mut self, seat: u32) -> Vec<ExitView> {
        let key = self.w.key(seat);
        let now = self.w.now;
        let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        exit_views(
            &self.w.seats,
            &store,
            0,
            Trader { seat, owner: &key },
            now,
            Some(&parents),
        )
        .unwrap()
        .listed()
        .to_vec()
    }

    /// The heap and every record agree.
    fn audit(&mut self) {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let mut heap = self.heap.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let heap = TriggerHeap::open(&mut heap).unwrap();
        audit_exits(&heap, &store, &self.w.seats, 0, self.w.now).unwrap();
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    TakeProfit,
    StopLoss,
}

/// Where a trigger sits: `ticks` from the mark on the side the exit fires toward, or past
/// the mark on the side it has already crossed.
#[derive(Clone, Copy, Debug)]
struct Trigger {
    kind: Kind,
    ticks: u64,
    crossed: bool,
}

#[derive(Clone, Debug)]
enum Op {
    Mark(i64),
    Trade {
        trader: usize,
        lots: i64,
    },
    Set {
        trader: usize,
        trigger: Trigger,
        size: u32,
    },
    Order {
        trader: usize,
        bid: bool,
        lots: u64,
        exits: Vec<(Trigger, u16)>,
    },
    Fill {
        bid: bool,
        lots: u64,
    },
    Cancel {
        pick: usize,
    },
    Pass {
        max: usize,
    },
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::TakeProfit => "tp",
        Kind::StopLoss => "sl",
    }
}

fn kind_code(kind: Kind) -> u8 {
    match kind {
        Kind::TakeProfit => EXIT_TAKE_PROFIT,
        Kind::StopLoss => EXIT_STOP_LOSS,
    }
}

/// The trigger price of `trigger` for an exit closing a long (or a short) at `mark`, and a
/// worst price far past the mark on the side the close fills.
fn prices(trigger: Trigger, long: bool, mark: u64) -> (u64, u64) {
    let up = matches!(trigger.kind, Kind::TakeProfit) == long;
    let up = up != trigger.crossed;
    let price = if up {
        mark + trigger.ticks * TICK
    } else {
        mark - trigger.ticks * TICK
    };
    let worst = if long { TICK } else { 4 * START };
    (price, worst)
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<String, String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("the model did not read {line:?}"));
        }
        Ok(reply)
    }
}

type Shown = (i64, Vec<[u64; 8]>);

fn model_shown(reply: &str) -> Result<Shown, String> {
    let words: Vec<i128> = reply
        .split(' ')
        .skip(1)
        .map(|word| word.parse().map_err(|_| format!("cannot read {reply:?}")))
        .collect::<Result<_, _>>()?;
    let base = i64::try_from(words[0]).map_err(|_| format!("bad lots in {reply:?}"))?;
    let mut views: Vec<[u64; 8]> = words[2..]
        .chunks(8)
        .map(|chunk| core::array::from_fn(|at| chunk[at] as u64))
        .collect();
    views.sort();
    Ok((base, views))
}

fn engine_shown(rig: &mut Rig, seat: u32) -> Shown {
    let mut views: Vec<[u64; 8]> = rig
        .views(seat)
        .iter()
        .map(|view| {
            [
                u64::from(view.kind),
                view.trigger,
                u64::from(view.state),
                u64::from(view.executed),
                u64::from(view.armed),
                u64::from(view.cum),
                u64::from(view.lots),
                u64::from(view.share_bps),
            ]
        })
        .collect();
    views.sort();
    (rig.base(seat), views)
}

/// Sends `op` to the engine and the model, unless the case may not take it now, and returns
/// the line the model was sent with the classes the step reached.
fn step(
    rig: &mut Rig,
    model: &mut LeanProcess,
    op: &Op,
) -> Result<Option<(String, Vec<usize>)>, String> {
    let mark = rig.mark();
    let mut reached = Vec::new();
    let line = match op {
        Op::Mark(ticks) => {
            let price = START.saturating_add_signed(ticks * TICK as i64);
            rig.set_mark(price);
            let line = format!("mark {price}");
            expect(model, &line, "ok")?;
            line
        }
        Op::Trade { trader, lots } => {
            let seat = rig.traders[*trader];
            rig.trade(seat, *lots);
            let line = format!("trade {seat} {lots}");
            expect(model, &line, "ok")?;
            line
        }
        Op::Set {
            trader,
            trigger,
            size,
        } => {
            if rig.exits >= EXITS {
                return Ok(None);
            }
            let seat = rig.traders[*trader];
            let long = rig.base(seat) >= 0;
            let (price, worst) = prices(*trigger, long, mark);
            let spec = ExitSpec {
                kind: kind_code(trigger.kind),
                flags: if *size == 0 { SPEC_WHOLE } else { 0 },
                size: *size,
                trigger: price,
                worst,
                secret: SECRET,
                ..ExitSpec::default()
            };
            let set = rig.set(seat, spec);
            let line = format!("set {seat} {} {price} {size}", kind_word(trigger.kind));
            expect(model, &line, if set { "set 1" } else { "set 0" })?;
            if set {
                rig.exits += 1;
            } else {
                reached.push(SET_REFUSED);
            }
            line
        }
        Op::Order {
            trader,
            bid,
            lots,
            exits,
        } => {
            let seat = rig.traders[*trader];
            let open = rig.w.seats[seat as usize].open_order_count(0).unwrap_or(0);
            if rig.exits + exits.len() > EXITS || rig.orders >= ORDERS || open >= 4 {
                return Ok(None);
            }
            let price = if *bid {
                880 - rig.orders * TICK
            } else {
                1_120 + rig.orders * TICK
            };
            let specs: Vec<ExitSpec> = exits
                .iter()
                .map(|(trigger, share)| {
                    let (trigger_price, worst) = prices(*trigger, *bid, mark);
                    ExitSpec {
                        kind: kind_code(trigger.kind),
                        share_bps: *share,
                        trigger: trigger_price,
                        worst,
                        secret: SECRET,
                        ..ExitSpec::default()
                    }
                })
                .collect();
            let side = if *bid { Side::Bid } else { Side::Ask };
            let placed = rig.order(seat, limit(side, price, *lots), &specs);
            let listed: Vec<String> = specs
                .iter()
                .zip(exits)
                .map(|(spec, (trigger, share))| {
                    format!("{} {} {share}", kind_word(trigger.kind), spec.trigger)
                })
                .collect();
            let seq = placed.as_ref().map_or(0, |(seq, _)| *seq);
            let line = format!(
                "order {seat} {seq} {} {price} {lots} {} {}",
                u8::from(*bid),
                specs.len(),
                listed.join(" ")
            );
            let answer = match &placed {
                Some((_, made)) => {
                    let marks: Vec<&str> =
                        made.iter().map(|&m| if m { "1" } else { "0" }).collect();
                    format!("order 1 {}", marks.join(" "))
                }
                None => "order 0".to_string(),
            };
            expect(model, &line, &answer)?;
            match placed {
                Some((seq, made)) => {
                    if made.contains(&false) {
                        reached.push(BEST_EFFORT);
                    }
                    rig.orders += 1;
                    rig.exits += specs.len();
                    rig.resting.push(Resting {
                        seq,
                        seat,
                        bid: *bid,
                        price,
                        left: *lots,
                    });
                }
                None => reached.push(ORDER_REFUSED),
            }
            line
        }
        Op::Fill { bid, lots } => {
            let met = rig.fill(*bid, *lots);
            let line = format!("fill {} {lots}", u8::from(*bid));
            let answer = match met {
                Some(seq) => format!("fill {seq}"),
                None => "fill none".to_string(),
            };
            expect(model, &line, &answer)?;
            line
        }
        Op::Cancel { pick } => {
            if rig.resting.is_empty() {
                return Ok(None);
            }
            let at = pick % rig.resting.len();
            let target = rig.resting.remove(at);
            rig.cancel(target.seat, target.seq);
            let line = format!("cancel {}", target.seq);
            expect(model, &line, "ok")?;
            line
        }
        Op::Pass { max } => {
            let pass = rig.fire(*max);
            let line = format!("pass {max}");
            expect(
                model,
                &line,
                &format!("pass {} {}", pass.fired, pass.filled_lots),
            )?;
            if pass.fired > 0 {
                reached.push(FIRED);
            }
            if pass.fired as usize == *max {
                reached.push(FIRED_ALL);
            }
            line
        }
    };
    rig.audit();
    for at in 0..TRADERS {
        let seat = rig.traders[at];
        let engine = engine_shown(rig, seat);
        let model_says = model_shown(&model.ask(&format!("show {seat}"))?)?;
        if engine != model_says {
            return Err(format!(
                "after `{line}`, seat {seat}: the engine shows {engine:?}, the model {model_says:?}"
            ));
        }
        for view in &engine.1 {
            let [_, _, state, executed, _, cum, _, share] = *view;
            if state == u64::from(EXIT_VIEW_ARMED) && share > 0 {
                reached.push(ARMED_BY_FILLS);
            }
            if state == u64::from(EXIT_VIEW_WAITING) && cum > 0 {
                reached.push(PARKED);
            }
            if executed > 0 && state == u64::from(EXIT_VIEW_ARMED) {
                reached.push(REARMED);
            }
        }
    }
    Ok(Some((line, reached)))
}

fn expect(model: &mut LeanProcess, line: &str, engine: &str) -> Result<(), String> {
    let answer = model.ask(line)?;
    if answer != engine {
        return Err(format!(
            "`{line}`: the engine answers `{engine}`, the model `{answer}`"
        ));
    }
    Ok(())
}

/// Runs the operations on a fresh rig and a fresh model, and returns the classes reached.
fn run_case(binary: &str, ops: &[Op]) -> Result<Vec<usize>, String> {
    let mut model = LeanProcess::start(binary)?;
    let mut rig = Rig::new();
    let mut sent = Vec::new();
    let mut reached = Vec::new();
    for op in ops {
        match step(&mut rig, &mut model, op) {
            Ok(Some((line, classes))) => {
                sent.push(line);
                reached.extend(classes);
            }
            Ok(None) => {}
            Err(why) => {
                return Err(format!(
                    "{why}\nlines sent (paste into noirwire-exit-fire):\n  {}",
                    sent.join("\n  ")
                ))
            }
        }
    }
    Ok(reached)
}

fn any_trigger() -> impl Strategy<Value = Trigger> {
    (any::<bool>(), 1u64..=4, prop::bool::weighted(0.1)).prop_map(|(take, ticks, crossed)| {
        Trigger {
            kind: if take {
                Kind::TakeProfit
            } else {
                Kind::StopLoss
            },
            ticks,
            crossed,
        }
    })
}

fn any_op() -> impl Strategy<Value = Op> {
    let trader = 0..TRADERS;
    prop_oneof![
        3 => (-5i64..=5).prop_map(Op::Mark),
        3 => (trader.clone(), prop_oneof![-15i64..=-1, 1i64..=15])
            .prop_map(|(trader, lots)| Op::Trade { trader, lots }),
        2 => (trader.clone(), any_trigger(), prop_oneof![2 => Just(0u32), 1 => 1u32..=8])
            .prop_map(|(trader, trigger, size)| Op::Set { trader, trigger, size }),
        3 => (
            trader.clone(),
            any::<bool>(),
            1u64..=10,
            any_trigger(),
            prop::option::of(any_trigger()),
            prop::sample::select(vec![2_500u16, 5_000, 10_000]),
        )
            .prop_map(|(trader, bid, lots, first, second, share)| {
                let mut exits = vec![(first, share)];
                if let Some(second) = second {
                    let kind = match first.kind {
                        Kind::TakeProfit => Kind::StopLoss,
                        Kind::StopLoss => Kind::TakeProfit,
                    };
                    exits.push((Trigger { kind, ..second }, 10_000));
                }
                Op::Order { trader, bid, lots, exits }
            }),
        4 => (any::<bool>(), 1u64..=8).prop_map(|(bid, lots)| Op::Fill { bid, lots }),
        1 => (0usize..8).prop_map(|pick| Op::Cancel { pick }),
        4 => (1usize..=4).prop_map(|max| Op::Pass { max }),
    ]
}

fn sl(ticks: u64) -> Trigger {
    Trigger {
        kind: Kind::StopLoss,
        ticks,
        crossed: false,
    }
}

fn tp(ticks: u64) -> Trigger {
    Trigger {
        kind: Kind::TakeProfit,
        ticks,
        crossed: false,
    }
}

fn trade(trader: usize, lots: i64) -> Op {
    Op::Trade { trader, lots }
}

fn set(trader: usize, trigger: Trigger, size: u32) -> Op {
    Op::Set {
        trader,
        trigger,
        size,
    }
}

fn bid_with(trader: usize, lots: u64, exits: Vec<(Trigger, u16)>) -> Op {
    Op::Order {
        trader,
        bid: true,
        lots,
        exits,
    }
}

fn fill_bid(lots: u64) -> Op {
    Op::Fill { bid: true, lots }
}

fn pass(max: usize) -> Op {
    Op::Pass { max }
}

/// Named cases for the promises the model proves.
fn vectors() -> Vec<(&'static str, Vec<Op>, usize)> {
    vec![
        (
            "a stop and a take profit on one long: only the crossed one fires, the whole position",
            vec![
                trade(0, 10),
                set(0, sl(5), 0),
                set(0, tp(5), 4),
                Op::Mark(-5),
                pass(4),
            ],
            FIRED,
        ),
        (
            "a take profit set below the stop loss of the same long is refused",
            vec![
                trade(0, 10),
                set(0, sl(1), 0),
                Op::Mark(5),
                set(0, sl(1), 0),
                Op::Mark(-5),
                set(0, tp(1), 0),
            ],
            SET_REFUSED,
        ),
        (
            "an exit riding an order arms for its share of the fills and parks once it closed it",
            vec![
                bid_with(1, 8, vec![(tp(3), 5_000), (sl(3), 10_000)]),
                fill_bid(4),
                Op::Mark(3),
                pass(4),
            ],
            PARKED,
        ),
        (
            "a parked exit is armed again by its order's next fill and closes only its share",
            vec![
                bid_with(1, 8, vec![(tp(2), 5_000)]),
                fill_bid(4),
                Op::Mark(3),
                pass(4),
                fill_bid(4),
                pass(4),
            ],
            REARMED,
        ),
        (
            "a second take profit on an order of a seat that has one gets no record",
            vec![
                bid_with(2, 4, vec![(tp(2), 5_000)]),
                bid_with(2, 4, vec![(tp(3), 5_000), (sl(3), 10_000)]),
            ],
            BEST_EFFORT,
        ),
        (
            "more exits due than steps: the deepest crossing fires first, the rest next pass",
            vec![
                trade(0, 6),
                trade(1, 6),
                trade(2, -6),
                set(0, tp(1), 2),
                set(1, tp(4), 0),
                set(2, sl(2), 3),
                Op::Mark(5),
                pass(1),
                pass(1),
                pass(4),
            ],
            FIRED_ALL,
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn exit_firing_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "exit firing");
    for (name, ops, class) in vectors() {
        let reached = run_case(&binary, &ops).unwrap_or_else(|why| panic!("{name}: {why}"));
        assert!(reached.contains(&class), "{name}: reached {reached:?}");
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn exit_firing_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "exit firing");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS)
    };
    let binary = RefCell::new(binary);
    TestRunner::new(config)
        .run(&prop::collection::vec(any_op(), 1..=30), |ops| {
            let reached = run_case(&binary.borrow(), &ops).map_err(TestCaseError::fail)?;
            reached.into_iter().for_each(|class| REACHED.count(class));
            Ok(())
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let classes = [
        ("a pass fired", FIRED),
        ("a pass fired every step", FIRED_ALL),
        ("a set refused", SET_REFUSED),
        ("an order's exits refused", ORDER_REFUSED),
        ("armed by fills", ARMED_BY_FILLS),
        ("parked after closing", PARKED),
        ("best effort on an order", BEST_EFFORT),
    ];
    let counts: Vec<String> = classes
        .iter()
        .map(|(name, class)| format!("{name} {}", REACHED.counted(*class)))
        .collect();
    eprintln!(
        "cases: {}, armed again after closing {} (a named vector reaches it every run)",
        counts.join(", "),
        REACHED.counted(REARMED)
    );
    for (name, class) in classes {
        assert!(REACHED.counted(class) > 0, "no case reached: {name}");
    }
}
