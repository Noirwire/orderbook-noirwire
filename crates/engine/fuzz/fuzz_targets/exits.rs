//! Decodes the input into two perp markets, each with its own trigger heap, the sidecar rows
//! and eight pool pages of a size the input picks, a seat that makes markets and five
//! traders, and whether a market slot claims its two places as it comes into use, as while
//! attached exits are open; then a list of steps: a set of exits, a replacement or a cancel
//! by handle (the seat's own, another seat's or one released since), a cancel of all, a
//! list asked for by a stranger, a trader's order, an order that carries exits, a cancel of
//! a resting order, the maker's quotes, a move of the mark and a pass that fires what it
//! crosses, a move of the clock to about when the first record waiting to be tried again is
//! due (a second before, at, or a second after) and a pass at the same mark, a move of the
//! clock and a reap, and a seat given back, perhaps with its exits still listed, then taken
//! by a new owner (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, section 12).
//!
//! Checked after every step: money is conserved; each heap passes its own audit and agrees
//! with every list, holds no more entries than records, keeps two places for every seat,
//! and every entry names a live exit of its market; each page counts exactly its live exit
//! slots, every one owned by an open seat homed there, and its records of a market are as
//! many as that market's heap holds; a seat lists at most `EXIT_LIMIT` exits a position,
//! only exits it was handed, with the fields they were set with, never one that expired or
//! whose position ended, and every exit nothing has touched since it was set; an entry of a
//! standalone exit that left a heap never comes back (one that rides on an order leaves the
//! heap while it waits and is armed again by a fill). Every exit gets a receipt secret no
//! other exit has, so each fired order that fills is traced to the one exit that placed it,
//! for the whole run: one armed as its pass began or riding on an order, never a standalone
//! one gone from its heap. An exit fires again, in the same pass or a later one, only once
//! its retry delay has run from the last time it filled, or, riding on an order, once a
//! fill of its seat's resting orders armed it again.
//!
//! Every pass is checked against its heap as it found it and left it, so the retry delay
//! is held from both sides: a record the pass moves to wait for a retry waits exactly the
//! delay; a record that was not due (a retry time still to come, a trigger the mark does
//! not cross) is left where it was or released, never taken; a pass that ends with steps
//! and budgets to spare leaves nothing due, so a record is tried once its time has come;
//! and a pass takes no more records than were due as it began, unless a fill armed an
//! exit that rides on an order. Its fired orders paid the fee seat exactly their taker
//! fees and moved money only between the seats their fills name.
//!
//! A refused call changes nothing; a replacement leaves exactly the new exit; a stranger
//! lists nothing; a fired order fills at most `FIRED_ORDER_FILLS` makers and never grows
//! its seat; a seat with an exit listed is never given back, and a seat given back keeps no
//! exit.
#![no_main]

mod world;

use bytemuck::Zeroable;
use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

const MARKETS_HERE: usize = 2;
const TRADERS: u32 = 5;
const STEPS: usize = 40;
/// Seconds before a record whose order left its position standing is tried again.
const RETRY: i64 = 10;
/// The steps the program gives an order.
const ORDER_STEPS: u32 = 13;

fn page(slots: u32) -> Vec<u64> {
    let mut words = vec![0u64; Pool::byte_len(slots as usize).unwrap() / 8];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
    pool.grow(slots).unwrap();
    pool.set_limits(u32::MAX, u32::MAX);
    words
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

/// The ledger, the markets, the sidecar, the pages and one heap a market. Positions stay
/// in the seats' inline slots: there are fewer markets than slots.
#[derive(Clone)]
struct Rig {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heaps: Vec<Vec<u8>>,
    places: bool,
}

type SetResult = EngineResult<Result<[Option<ExitHandle>; EXITS_PER_CALL], EngineError>>;

impl Rig {
    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        for heap in &self.heaps {
            bytes.extend_from_slice(heap);
        }
        bytes
    }

    fn mark(&self, m: usize) -> Option<u64> {
        let market = &self.w.markets[m];
        MarketRisk::new(&market.params, &market.price, &market.book).usable_mark(self.w.now)
    }

    fn set(&mut self, m: usize, trader: Trader, specs: &[ExitSpec]) -> SetResult {
        let (now, mark) = (self.w.now, self.mark(m));
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let view = self.w.markets[m].view();
        let parents = Parents::of(&view, now);
        set_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            mark,
            now,
            trader,
            specs,
            Some(&parents),
        )
    }

    fn replace(
        &mut self,
        m: usize,
        trader: Trader,
        handle: ExitHandle,
        spec: &ExitSpec,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let (now, mark) = (self.w.now, self.mark(m));
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let view = self.w.markets[m].view();
        let parents = Parents::of(&view, now);
        replace_exit(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            mark,
            now,
            trader,
            handle,
            spec,
            Some(&parents),
        )
    }

    fn cancel(
        &mut self,
        m: usize,
        trader: Trader,
        handle: ExitHandle,
    ) -> EngineResult<Result<(), EngineError>> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        cancel_exit(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            m as u8,
            trader,
            handle,
        )
    }

    fn cancel_all_exits(&mut self, m: usize, trader: Trader) -> EngineResult<u32> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        cancel_exits(&mut self.w.seats, &mut store, &mut heap, m as u8, trader)
    }

    fn reap(&mut self, m: usize, seat: u32, max: usize) -> EngineResult<u32> {
        let now = self.w.now;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let view = self.w.markets[m].view();
        let parents = Parents::of(&view, now);
        reap_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            seat,
            m as u8,
            now,
            max,
            Some(&parents),
        )
    }

    fn views(&self, m: usize, trader: Trader) -> EngineResult<ExitViews> {
        let mut rig = self.clone();
        let store = store(&mut rig.rows, &mut rig.pages, &mut rig.undo);
        let view = rig.w.markets[m].view();
        let parents = Parents::of(&view, rig.w.now);
        exit_views(
            &rig.w.seats,
            &store,
            m as u8,
            trader,
            rig.w.now,
            Some(&parents),
        )
    }

    fn place(&mut self, m: usize, trader: Trader, order: &NewOrder) -> EngineResult<PlaceOutcome> {
        let w = &mut self.w;
        let risks = w.risks();
        let env = Env {
            max_steps: ORDER_STEPS,
            ..w.env(&risks)
        };
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let mut view = w.markets[m].view();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader,
            order,
            MinimumNotional::ClosingExempt,
            Trading::Open,
            true,
            Some(&mut heap),
            &mut w.fills,
        )
    }

    fn check_attached(
        &mut self,
        m: usize,
        trader: Trader,
        order: &NewOrder,
        specs: &[ExitSpec],
    ) -> EngineResult<Result<AttachPlan, EngineError>> {
        let (now, mark) = (self.w.now, self.mark(m));
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let view = self.w.markets[m].view();
        let parents = Parents::of(&view, now);
        check_attached(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            mark,
            now,
            trader,
            order,
            specs,
            Some(&parents),
        )
    }

    fn attach(
        &mut self,
        m: usize,
        trader: Trader,
        specs: &[ExitSpec],
        plan: &AttachPlan,
        resting: Option<u64>,
    ) -> EngineResult<[AttachedExit; EXITS_PER_CALL]> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let mut view = self.w.markets[m].view();
        attach_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &mut view,
            trader,
            specs,
            plan,
            resting,
        )
    }

    fn cancel_resting(&mut self, m: usize, trader: Trader, sequence: u64) -> EngineResult<()> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let w = &mut self.w;
        let mut view = w.markets[m].view();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cancel_order(&mut ledger, &mut view, Some(&mut store), trader, sequence)
    }

    fn cancel_resting_all(&mut self, m: usize, trader: Trader) -> EngineResult<u32> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let w = &mut self.w;
        let mut view = w.markets[m].view();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cancel_all(&mut ledger, &mut view, Some(&mut store), trader, u32::MAX)
    }

    /// One pass on market `m`, with what each order it placed did.
    fn fire(
        &mut self,
        m: usize,
        pass: Pass,
        seen: &mut Vec<(Vec<Fill>, PlaceOutcome)>,
    ) -> EngineResult<ExitPass> {
        let w = &mut self.w;
        let risks = w.risks();
        let env = Env {
            max_steps: pass.max_steps,
            ..w.env(&risks)
        };
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heaps[m]).unwrap();
        let mut view = w.markets[m].view();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        fire_exits(
            &mut heap,
            &mut ledger,
            &mut view,
            &mut journal,
            &mut store,
            &env,
            pass.trading,
            &mut w.fills,
            &FireRules {
                max: pass.max,
                retry_delay: RETRY,
            },
            |fills, outcome| seen.push((fills.as_slice().to_vec(), *outcome)),
        )
    }

    fn withdraw_all(&mut self, trader: Trader) {
        let amount = self.w.seats[trader.seat as usize].collateral;
        if amount <= 0 {
            return;
        }
        let w = &mut self.w;
        let risks = w.risks();
        let env = w.env(&risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let taken = withdraw(
            &mut ledger,
            Some(&mut store),
            &env,
            trader,
            Asset::Collateral,
            amount as u64,
        );
        if taken.is_ok() {
            w.deposited -= i128::from(amount);
        }
    }

    /// Gives the seat back as its owner leaving does, or as the blind release does.
    fn give_back(&mut self, trader: Trader, blind: bool) {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        if blind {
            let released = release_empty_seats_listing(
                &mut ledger,
                trader.seat,
                1,
                Some(&mut self.rows),
                |_, _| false,
            );
            assert!(released.is_ok(), "the blind release failed");
        } else {
            let _ = close_seat_pooled(&mut ledger, trader, &mut self.rows);
        }
    }
}

fn ledger<'a>(header: &'a mut LedgerHeader, seats: &'a mut [Seat]) -> LedgerMut<'a> {
    LedgerMut { header, seats }
}

#[derive(Clone, Copy)]
struct Pass {
    max: usize,
    max_steps: u32,
    trading: Trading,
}

/// An exit the fuzzer was handed, as its set, its replacement or its order asked for it.
#[derive(Clone, Copy, Debug)]
struct Issued {
    seat: u32,
    market: usize,
    handle: u64,
    kind: u8,
    trigger: u64,
    /// The worst price asked for; zero asks for the default.
    worst: u64,
    expiry: i64,
    /// The fixed size of an exit set on part of the position; zero otherwise.
    lots: u32,
    attached: bool,
    /// Nothing that could change it has happened since it was handed out: it is listed.
    sure: bool,
    /// Whether it fires as the mark falls, once a list has shown it.
    below: Option<bool>,
    executed: u32,
    secret: [u8; 16],
}

/// An exit handed out in the run, followed to the end of the run by its own receipt secret.
#[derive(Clone, Copy)]
struct Tracked {
    market: usize,
    owner: HeapOwner,
    secret: [u8; 16],
    /// Whether it rode on an order.
    attached: bool,
    /// When an order it placed last filled.
    fired_at: Option<i64>,
    /// A resting order of its seat on its market filled since an order it placed last
    /// filled, which may arm an exit that rides on an order again at once.
    refilled: bool,
}

impl Tracked {
    fn of(exit: &Issued) -> Self {
        Tracked {
            market: exit.market,
            owner: HeapOwner {
                seat: exit.seat,
                slot: exit.handle as u32,
                generation: (exit.handle >> 32) as u32,
            },
            secret: exit.secret,
            attached: exit.attached,
            fired_at: None,
            refilled: false,
        }
    }

    fn placed(&self, fill: &Fill) -> bool {
        receipt(digest, &self.secret, fill.fill_seq, ROLE_TAKER) == fill.taker_receipt
    }
}

struct State {
    r: Rig,
    maker: u32,
    first: u32,
    issued: Vec<Issued>,
    /// Every exit handed out in the run, each under a secret no other exit has.
    tracked: Vec<Tracked>,
    /// Heap entries seen once and gone since, which may never come back.
    gone: Vec<(usize, HeapOwner)>,
    /// Each heap's entries at the last check.
    armed: Vec<Vec<HeapOwner>>,
    keys_made: u8,
    secrets_made: u64,
}

/// What a step did beyond what the positions show: the seats it filled on a market, the
/// resting orders it filled, by seat, market and sequence, and the exits it handed out.
#[derive(Default)]
struct Done {
    touched: Vec<(u32, usize)>,
    made: Vec<(u32, usize, u64)>,
    fresh: Vec<Issued>,
}

impl Done {
    fn filled(&mut self, m: usize, fills: &[Fill]) {
        self.touched_by(m, fills);
        let makers = fills
            .iter()
            .map(|fill| (fill.maker_seat, m, fill.maker_sequence));
        self.made.extend(makers);
    }

    /// The seats `fills` name, as a pass's fills, whose makers `check_fired_once` follows
    /// fill by fill.
    fn touched_by(&mut self, m: usize, fills: &[Fill]) {
        for fill in fills {
            self.touched.push((fill.maker_seat, m));
            self.touched.push((fill.taker_seat, m));
        }
    }
}

fn trader_of(w: &World, seat: u32) -> Trader<'_> {
    Trader {
        seat,
        owner: &w.keys[seat as usize],
    }
}

fn base(w: &World, seat: u32, m: usize) -> i64 {
    Wide::inline(w.seats[seat as usize])
        .slot(m)
        .map_or(0, |slot| slot.base)
}

fn bases(w: &World) -> Vec<[i64; MARKETS_HERE]> {
    (0..w.seats.len() as u32)
        .map(|seat| core::array::from_fn(|m| base(w, seat, m)))
        .collect()
}

fn owner_of(seat: u32, handle: ExitHandle) -> HeapOwner {
    HeapOwner {
        seat,
        slot: handle.index + 1,
        generation: handle.generation,
    }
}

fn stage(input: &mut Input) -> State {
    let markets = (0..MARKETS_HERE as u8).map(|id| perp(id, 0, 0)).collect();
    let seats = RESERVED_SEATS + TRADERS as usize + 1;
    let mut w = World::new(seats, markets);
    let journal =
        fire_journal_entries(15).max(place_journal_entries(15, Trading::Stopped, true).unwrap());
    w.journal = vec![JournalEntry::zeroed(); journal];
    let slots = 4 + u32::from(input.byte() % 21);
    let cap = 2 * seats as u32 + u32::from(input.byte() % 13);
    let heaps = (0..MARKETS_HERE)
        .map(|_| {
            let mut heap = vec![0u8; TriggerHeap::byte_len(cap).unwrap()];
            TriggerHeap::init(&mut heap, cap).unwrap();
            heap
        })
        .collect();
    let maker = w.funded(PLENTY);
    let first = w.funded(collateral(input));
    for _ in 1..TRADERS {
        let collateral = collateral(input);
        w.funded(collateral);
    }
    let mut st = State {
        r: Rig {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(slots)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heaps,
            places: input.flag(),
        },
        maker,
        first,
        issued: Vec::new(),
        tracked: Vec::new(),
        gone: Vec::new(),
        armed: vec![Vec::new(); MARKETS_HERE],
        keys_made: 0,
        secrets_made: 0,
    };
    for seat in first..first + TRADERS {
        for m in 0..MARKETS_HERE {
            let lots = i64::from(input.byte() % 13) - 6;
            open(&mut st.r, m, seat, maker, lots);
        }
    }
    st
}

fn collateral(input: &mut Input) -> u64 {
    1_000 + 200 * u64::from(input.byte())
}

/// The seat takes `lots` from the maker at the mark, long when positive.
fn open(r: &mut Rig, m: usize, seat: u32, maker: u32, lots: i64) -> Vec<Fill> {
    if lots == 0 {
        return Vec::new();
    }
    let price = r.w.markets[m].price.price;
    let (seat_side, maker_side) = if lots > 0 {
        (Side::Bid, Side::Ask)
    } else {
        (Side::Ask, Side::Bid)
    };
    let size = lots.unsigned_abs();
    let quote = order(maker_side, OrderType::Limit, price, size);
    let w = r.w.clone();
    let _ = r.place(m, trader_of(&w, maker), &quote);
    let mut fills = r.w.fills.as_slice().to_vec();
    let take = order(seat_side, OrderType::ImmediateOrCancel, price, size);
    let _ = r.place(m, trader_of(&w, seat), &take);
    fills.extend_from_slice(r.w.fills.as_slice());
    let _ = r.cancel_resting_all(m, trader_of(&w, maker));
    fills
}

/// A receipt secret no other exit of the run has: the count of secrets made so far in its
/// first eight bytes, which under the world's stand-in hash are a receipt's eight bytes.
fn unique_secret(made: &mut u64) -> [u8; 16] {
    *made += 1;
    let mut secret = [0u8; 16];
    secret[..8].copy_from_slice(&made.to_le_bytes());
    secret
}

/// An exit of either kind with receipt secret `secret`; its trigger mostly on the side of
/// the mark it protects a position of side `long` from, sometimes on the wrong side or
/// anywhere.
fn spec(input: &mut Input, mark: u64, now: i64, long: Option<bool>, secret: [u8; 16]) -> ExitSpec {
    let kind = if input.flag() {
        EXIT_TAKE_PROFIT
    } else {
        EXIT_STOP_LOSS
    };
    let pick = input.byte();
    let offset = 10 * (1 + u64::from(pick % 40));
    let above = match long {
        Some(long) if pick % 5 != 0 => (kind == EXIT_TAKE_PROFIT) == long,
        _ => pick % 2 == 0,
    };
    let trigger = match input.byte() % 16 {
        15 => 10 * input.within(0, 300),
        _ if above => mark + offset,
        _ => mark.saturating_sub(offset),
    };
    let detail = input.byte();
    let worst = match detail % 4 {
        3 => (trigger + 10 * u64::from(detail / 4 % 8)).saturating_sub(10 * u64::from(detail / 32)),
        _ => 0,
    };
    let timing = input.byte();
    let expiry = match timing % 8 {
        7 => now + 1 + i64::from(timing / 8),
        6 => now - i64::from(timing / 8 % 3),
        _ => 0,
    };
    let sizing = input.byte();
    let whole = sizing % 3 != 2;
    ExitSpec {
        kind,
        flags: if whole { SPEC_WHOLE } else { 0 },
        share_bps: 0,
        size: if whole { 0 } else { u32::from(sizing / 3 % 15) },
        trigger,
        worst,
        expiry,
        secret,
    }
}

/// `spec` as an order's exit: a share of what it opens, or the whole of it.
fn attached_spec(input: &mut Input, mark: u64, now: i64, long: bool, secret: [u8; 16]) -> ExitSpec {
    let plain = spec(input, mark, now, Some(long), secret);
    let whole = input.flag();
    ExitSpec {
        flags: if whole { SPEC_WHOLE } else { 0 },
        share_bps: if whole {
            0
        } else {
            input.within(1, 10_000) as u16
        },
        size: 0,
        ..plain
    }
}

fn issued(seat: u32, m: usize, handle: ExitHandle, spec: &ExitSpec, attached: bool) -> Issued {
    Issued {
        seat,
        market: m,
        handle: stored_handle(handle).unwrap(),
        kind: spec.kind,
        trigger: spec.trigger,
        worst: spec.worst,
        expiry: spec.expiry,
        lots: if attached || spec.flags & SPEC_WHOLE != 0 {
            0
        } else {
            spec.size
        },
        attached,
        sure: true,
        below: None,
        executed: 0,
        secret: spec.secret,
    }
}

fn is_room(error: EngineError) -> bool {
    matches!(
        error,
        EngineError::PoolFull
            | EngineError::PoolReserveOnly
            | EngineError::PoolKindLimit
            | EngineError::HeapBestEffortFull
            | EngineError::HeapFull
    )
}

/// A handle for a cancel or a replacement: one of the seat's own, another seat's, one gone
/// since, or any number.
fn pick_handle(st: &State, input: &mut Input, seat: u32, m: usize) -> ExitHandle {
    let own: Vec<u64> = st
        .issued
        .iter()
        .filter(|e| e.seat == seat && e.market == m)
        .map(|e| e.handle)
        .collect();
    let others: Vec<u64> = st
        .issued
        .iter()
        .filter(|e| e.seat != seat)
        .map(|e| e.handle)
        .collect();
    let gone: Vec<u64> = st
        .gone
        .iter()
        .filter(|(_, owner)| owner.seat == seat)
        .map(|(_, owner)| u64::from(owner.slot) | u64::from(owner.generation) << 32)
        .collect();
    let pick =
        |list: &[u64], at: u8| (!list.is_empty()).then(|| list[usize::from(at) % list.len()]);
    let at = input.byte();
    let stored = match input.byte() % 6 {
        3 => pick(&others, at),
        4 => pick(&gone, at),
        5 => Some(input.within(1, 30) | input.within(0, 3) << 32),
        _ => pick(&own, at),
    };
    stored
        .and_then(handle_from_stored)
        .unwrap_or(ExitHandle::new(0, 0))
}

fn set_step(st: &mut State, input: &mut Input, seat: u32, m: usize, done: &mut Done) {
    let r = &mut st.r;
    let mark = r.w.markets[m].price.price;
    let count = match input.byte() % 8 {
        7 => input.within(0, 9) as usize,
        5 | 6 => input.within(2, 8) as usize,
        _ => 1,
    };
    let long = side_of(base(&r.w, seat, m));
    let specs: Vec<ExitSpec> = (0..count)
        .map(|_| {
            let secret = unique_secret(&mut st.secrets_made);
            spec(input, mark, r.w.now, long, secret)
        })
        .collect();
    let owner = if input.byte() % 16 == 15 {
        [0xEE; 32]
    } else {
        r.w.keys[seat as usize]
    };
    let before = r.snapshot();
    let reaped = {
        let mut copy = r.clone();
        let _ = copy.reap(m, seat, usize::from(EXIT_LIMIT));
        copy.snapshot()
    };
    let set = r.set(
        m,
        Trader {
            seat,
            owner: &owner,
        },
        &specs,
    );
    match set {
        Ok(Ok(handles)) => {
            for (spec, handle) in specs.iter().zip(handles) {
                let handle = handle.expect("a set hands out a handle for every spec");
                done.fresh.push(issued(seat, m, handle, spec, false));
            }
        }
        Ok(Err(error)) if is_room(error) => {
            assert!(
                reaped == r.snapshot(),
                "a set refused for room wrote past its reap"
            );
        }
        _ => assert!(before == r.snapshot(), "a refused set changed state"),
    }
}

fn replace_step(st: &mut State, input: &mut Input, seat: u32, m: usize, done: &mut Done) {
    let handle = pick_handle(st, input, seat, m);
    let r = &mut st.r;
    let mark = r.w.markets[m].price.price;
    let long = side_of(base(&r.w, seat, m));
    let secret = unique_secret(&mut st.secrets_made);
    let mut spec = spec(input, mark, r.w.now, long, secret);
    if let Some(old) = st
        .issued
        .iter()
        .find(|e| e.seat == seat && e.market == m && e.handle == stored_handle(handle).unwrap_or(0))
    {
        if input.byte() % 4 != 0 {
            spec.kind = old.kind;
        }
    }
    let before = r.snapshot();
    let w = r.w.clone();
    match r.replace(m, trader_of(&w, seat), handle, &spec) {
        Ok(Ok(new)) => {
            assert!(new != handle, "a replacement kept its handle");
            let old = stored_handle(handle).unwrap();
            let had = st.issued.len();
            st.issued.retain(|e| !(e.seat == seat && e.handle == old));
            assert!(
                st.issued.len() + 1 == had,
                "a replacement took an exit never handed out"
            );
            done.fresh.push(issued(seat, m, new, &spec, false));
        }
        _ => assert!(
            before == st.r.snapshot(),
            "a refused replacement changed state"
        ),
    }
}

fn cancel_step(st: &mut State, input: &mut Input, seat: u32, m: usize) {
    let handle = pick_handle(st, input, seat, m);
    let r = &mut st.r;
    let before = r.snapshot();
    let w = r.w.clone();
    match r.cancel(m, trader_of(&w, seat), handle) {
        Ok(Ok(())) => {
            let old = stored_handle(handle).unwrap();
            st.issued.retain(|e| !(e.seat == seat && e.handle == old));
        }
        _ => assert!(before == st.r.snapshot(), "a refused cancel changed state"),
    }
}

fn order_step(st: &mut State, input: &mut Input, seat: u32, m: usize, done: &mut Done) {
    let r = &mut st.r;
    let mark = r.w.markets[m].price.price;
    let side = if input.flag() { Side::Bid } else { Side::Ask };
    let order_type = match input.byte() % 3 {
        0 => OrderType::ImmediateOrCancel,
        _ => OrderType::Limit,
    };
    let price = (mark + 10 * input.within(0, 8)).saturating_sub(10 * input.within(0, 8));
    let mut new = order(side, order_type, price, input.within(1, 12));
    new.reduce_only = input.byte() % 5 == 4;
    let w = r.w.clone();
    let trader = trader_of(&w, seat);
    let carried = input.byte() % 3 == 2;
    if !carried {
        let before = r.snapshot();
        if r.place(m, trader, &new).is_err() {
            assert!(before == r.snapshot(), "a refused order changed state");
        }
        done.filled(m, r.w.fills.as_slice());
        return;
    }
    let count = 1 + usize::from(input.byte() % 3);
    let opens_long = side == Side::Bid;
    let specs: Vec<ExitSpec> = (0..count)
        .map(|_| {
            let secret = unique_secret(&mut st.secrets_made);
            attached_spec(input, mark, w.now, opens_long, secret)
        })
        .collect();
    let Ok(Ok(plan)) = r.check_attached(m, trader, &new, &specs) else {
        return;
    };
    let placed = r.place(m, trader, &new);
    done.filled(m, r.w.fills.as_slice());
    let resting = placed.ok().and_then(|outcome| outcome.resting_order_seq);
    let outcomes = r.attach(m, trader, &specs, &plan, resting).unwrap();
    for (spec, outcome) in specs.iter().zip(outcomes) {
        if let Ok(Some(handle)) = outcome {
            done.fresh.push(issued(seat, m, handle, spec, true));
        }
    }
}

fn side_of(lots: i64) -> Option<bool> {
    (lots != 0).then_some(lots > 0)
}

/// The maker's quotes on market `m`: each a bid or an ask a few ticks from the mark.
fn quote_step(st: &mut State, input: &mut Input, m: usize, done: &mut Done) {
    let r = &mut st.r;
    let mark = r.w.markets[m].price.price;
    let w = r.w.clone();
    let maker = trader_of(&w, st.maker);
    for _ in 0..1 + input.byte() % 4 {
        let quote = input.byte();
        let gap = 10 * u64::from(quote / 2 % 12);
        let (side, price) = if quote % 2 == 0 {
            (Side::Bid, mark.saturating_sub(gap).max(10))
        } else {
            (Side::Ask, mark + gap)
        };
        let size = 1 + u64::from(input.byte() % 10);
        let _ = r.place(m, maker, &order(side, OrderType::Limit, price, size));
        done.filled(m, r.w.fills.as_slice());
    }
}

/// A new mark: mostly just across the trigger of an exit the seat's list showed, sometimes
/// anywhere near the old one.
fn next_mark(st: &State, input: &mut Input, m: usize) -> u64 {
    let aim = input.byte();
    let nudge = 10 * u64::from(aim / 8 % 4);
    let listed: Vec<&Issued> = st.issued.iter().filter(|e| e.market == m).collect();
    match (aim % 4, listed.len()) {
        (3, _) | (_, 0) => {
            let old = st.r.w.markets[m].price.price;
            (old + 10 * u64::from(input.byte() % 64))
                .saturating_sub(320)
                .max(10)
        }
        (_, count) => {
            let exit = listed[usize::from(input.byte()) % count];
            match exit.below {
                Some(true) => exit.trigger.saturating_sub(nudge).max(10),
                Some(false) => exit.trigger + nudge,
                None if aim % 2 == 0 => exit.trigger.saturating_sub(nudge).max(10),
                None => exit.trigger + nudge,
            }
        }
    }
}

fn fire_step(st: &mut State, input: &mut Input, m: usize, done: &mut Done) {
    let mark = next_mark(st, input, m);
    st.r.w.set_mark(m, mark);
    if input.flag() {
        quote_step(st, input, m, done);
    }
    run_pass(st, input, m, done);
}

/// The clock moved to a second before, at or a second after the time the retry region's
/// root of market `m` waits for, never back, every mark published again where it was,
/// perhaps new quotes, and a pass; with no record waiting, a pass where the clock is.
fn retry_step(st: &mut State, input: &mut Input, m: usize, done: &mut Done) {
    let root = {
        let mut bytes = st.r.heaps[m].clone();
        let heap = TriggerHeap::open(&mut bytes).unwrap();
        heap.peek(HeapRegion::Retry).unwrap()
    };
    let offset = i64::from(input.byte() % 3) - 1;
    if let Some(root) = root {
        let due = root.key as i64 + offset;
        advance(st, (due - st.r.w.now).max(0));
    }
    if input.flag() {
        quote_step(st, input, m, done);
    }
    run_pass(st, input, m, done);
}

/// A pass the input sizes: its fires, its steps an order, and whether the exchange takes
/// new risk.
fn pick_pass(input: &mut Input) -> Pass {
    let budget = input.byte();
    let steps = input.byte();
    Pass {
        max: match budget % 16 {
            15 => usize::from(budget / 16 % 7),
            _ => 1 + usize::from(budget % MAX_FIRES_PER_PASS as u8),
        },
        max_steps: match steps % 4 {
            3 => 1 + u32::from(steps / 4 % 15),
            _ => ORDER_STEPS,
        },
        trading: if steps / 64 == 3 {
            Trading::Stopped
        } else {
            Trading::Open
        },
    }
}

/// A heap entry: its region, its owner and its key.
type Entry = (HeapRegion, HeapOwner, u64);

/// Every entry of market `m`'s heap.
fn heap_entries(r: &Rig, m: usize) -> Vec<Entry> {
    let mut bytes = r.heaps[m].clone();
    let heap = TriggerHeap::open(&mut bytes).unwrap();
    let reader = heap.reader();
    let mut entries = Vec::new();
    for region in HeapRegion::ALL {
        let len = heap.len(region).unwrap();
        if len == 0 {
            continue;
        }
        reader
            .audit_range(region, 0, len as u16, |entry| {
                entries.push((region, entry.owner, entry.key));
                Ok(())
            })
            .unwrap();
    }
    entries
}

/// Whether a pass at `mark` and `now` may take the entry: one in a region that fires as the
/// mark rises once the mark is at or above its trigger, one that fires as it falls once
/// the mark is at or below its trigger, and one waiting for a retry once its time is not
/// after `now`.
fn is_due(&(region, _, key): &Entry, mark: u64, now: i64) -> bool {
    match region {
        HeapRegion::ExitAbove => mark >= region.value(key),
        HeapRegion::ExitBelow => region.value(key) >= mark,
        HeapRegion::Retry => i64::try_from(key).is_ok_and(|at| at <= now),
        HeapRegion::StopAbove | HeapRegion::StopBelow => false,
    }
}

/// The pass at `mark` found `before` in market `m`'s heap and left what the heap holds
/// now: every record it moved to wait for a retry waits until exactly `now + RETRY`; every
/// record that was not due is where it was, under the same key, or released; a pass that
/// ended with steps and budgets to spare left nothing due; and, unless a fill armed an
/// exit that rides on an order, it took (fired, moved for want of a resting order, or moved
/// back from waiting) no more records than were due as it began.
fn check_retry_timing(
    r: &Rig,
    m: usize,
    mark: u64,
    before: &[Entry],
    pass: ExitPass,
    refilled: bool,
) {
    let now = r.w.now;
    let retry_at = (now + RETRY) as u64;
    let after = heap_entries(r, m);
    for entry in after
        .iter()
        .filter(|(region, ..)| *region == HeapRegion::Retry)
    {
        let kept = before.contains(entry);
        assert!(
            kept || entry.2 == retry_at,
            "a record waits until {} to be tried again, not {retry_at}: {entry:?}",
            entry.2
        );
    }
    for entry in before.iter().filter(|entry| !is_due(entry, mark, now)) {
        let stayed = after.contains(entry);
        let released = after.iter().all(|(_, owner, _)| *owner != entry.1);
        assert!(
            stayed || released,
            "a pass at {mark} and {now} took a record that was not due: {entry:?}"
        );
    }
    if !pass.saturated {
        let left = after.iter().find(|entry| is_due(entry, mark, now));
        assert!(
            left.is_none(),
            "a pass with steps to spare left a record due at {mark} and {now}: {left:?}"
        );
    }
    if !refilled {
        let due = before
            .iter()
            .filter(|entry| is_due(entry, mark, now))
            .count();
        let taken = pass.fired + pass.unmatched + pass.promoted;
        assert!(
            taken as usize <= due,
            "a pass took {taken} records with {due} due: {pass:?}"
        );
    }
}

/// The resting orders of market `m` that carry exits, by sequence.
fn attached_orders(w: &World, m: usize) -> Vec<u64> {
    let market = &w.markets[m];
    let bids = &market.bids[..market.book.bid_count as usize];
    let asks = &market.asks[..market.book.ask_count as usize];
    let carry = bids
        .iter()
        .chain(asks)
        .filter(|o| o.flags & ORDER_FLAG_ATTACHED != 0);
    carry.map(|o| o.sequence).collect()
}

/// One pass on market `m` at its mark, sized by the input, and every check of a pass.
fn run_pass(st: &mut State, input: &mut Input, m: usize, done: &mut Done) {
    let pass = pick_pass(input);
    let mark = st.r.w.markets[m].price.price;
    let usable = st.r.mark(m);
    let armed_before = st.armed[m].clone();
    let before = st.r.snapshot();
    let entries = heap_entries(&st.r, m);
    let carriers = attached_orders(&st.r.w, m);
    let positions = bases(&st.r.w);
    let (footprint, reserved) = (st.r.w.footprint(), st.r.w.reserved());
    let mut seen = Vec::new();
    let fired = st.r.fire(m, pass, &mut seen).unwrap();
    if fired.idle.is_some() || fired == ExitPass::default() {
        assert!(
            before == st.r.snapshot(),
            "a pass that did nothing changed state"
        );
    }
    assert!(
        fired.fired as usize <= pass.max,
        "a pass took {} steps",
        fired.fired
    );
    assert!(fired.placed <= fired.fired && seen.len() == fired.placed as usize);
    let mut running: Vec<i64> = positions.iter().map(|held| held[m]).collect();
    for (fills, _) in &seen {
        assert!(
            fills.len() as u32 <= FIRED_ORDER_FILLS,
            "a fired order filled {}",
            fills.len()
        );
        done.touched_by(m, fills);
        let Some(first) = fills.first() else {
            continue;
        };
        let taker = first.taker_seat as usize;
        let size: u64 = fills.iter().map(|fill| fill.size).sum();
        let was = running[taker];
        let closes = match first.taker_side {
            Side::Bid => was < 0,
            Side::Ask => was > 0,
        };
        let within = closes && size <= was.unsigned_abs();
        assert!(
            within,
            "a fired order of seat {taker} took {size} lots against {was}"
        );
        for fill in fills {
            assert!(fill.taker_seat as usize == taker && fill.taker_side == first.taker_side);
            let signed = match fill.taker_side {
                Side::Bid => fill.size as i64,
                Side::Ask => -(fill.size as i64),
            };
            running[taker] += signed;
            running[fill.maker_seat as usize] -= signed;
        }
    }
    let now: Vec<i64> = (0..running.len() as u32)
        .map(|seat| base(&st.r.w, seat, m))
        .collect();
    assert!(
        running == now,
        "a pass moved a position beyond its orders' fills"
    );
    let fills: Vec<Fill> = seen
        .iter()
        .flat_map(|(fills, _)| fills.iter().cloned())
        .collect();
    let fee_paid = seen.iter().map(|(_, outcome)| outcome.fee_paid).sum();
    let params = st.r.w.markets[m].params;
    st.r.w.check_fees(&params, &fills, fee_paid, reserved);
    st.r.w
        .check_footprint(Call::Fire, &Roles::filled(None, &fills), &footprint);
    if let (None, Some(usable)) = (fired.idle, usable) {
        let refilled = fills
            .iter()
            .any(|fill| carriers.contains(&fill.maker_sequence));
        check_retry_timing(&st.r, m, usable, &entries, fired, refilled);
    }
    check_fired_once(st, m, &armed_before, &seen, &carriers);
    for exit in st.issued.iter_mut().filter(|e| e.market == m) {
        let crossed = match exit.below {
            Some(true) => mark <= exit.trigger,
            Some(false) => mark >= exit.trigger,
            None => true,
        };
        exit.sure &= !crossed;
    }
}

/// Lets `seconds` pass, every mark published again where it was; exits that expired by
/// then are no longer listed, and one that rides on an order may have changed.
fn advance(st: &mut State, seconds: i64) {
    let r = &mut st.r;
    r.w.now += seconds;
    for m in 0..MARKETS_HERE {
        let mark = r.w.markets[m].price.price;
        r.w.set_mark(m, mark);
    }
    let now = r.w.now;
    st.issued.retain(|e| e.expiry == 0 || now <= e.expiry);
    for exit in st.issued.iter_mut().filter(|e| e.attached) {
        exit.sure = false;
    }
}

fn clock_step(st: &mut State, input: &mut Input) {
    advance(st, input.within(1, 40) as i64);
    let seat = st.first + u32::from(input.byte()) % TRADERS;
    let m = usize::from(input.byte()) % MARKETS_HERE;
    let before = st.r.snapshot();
    match st.r.reap(m, seat, input.within(1, 32) as usize) {
        Ok(0) | Err(_) => assert!(
            before == st.r.snapshot(),
            "a reap that released nothing changed state"
        ),
        Ok(_) => {}
    }
}

/// The seat tries to empty itself and leave: perhaps its exits cancelled first, its orders
/// cancelled, its positions closed against the maker's quotes, perhaps a reap, all its
/// collateral withdrawn; then it is given back, and perhaps taken by a new owner.
fn release_step(st: &mut State, input: &mut Input, seat: u32, done: &mut Done) {
    let cancel_first = input.flag();
    let reap_first = input.flag();
    let blind = input.flag();
    let retake = input.flag();
    let r = &mut st.r;
    if !r.w.seats[seat as usize].is_open() {
        return;
    }
    let w = r.w.clone();
    let trader = trader_of(&w, seat);
    for m in 0..MARKETS_HERE {
        if cancel_first {
            r.cancel_all_exits(m, trader).unwrap();
        }
        r.cancel_resting_all(m, trader).unwrap();
        let held = base(&r.w, seat, m);
        if held != 0 {
            let fills = open(r, m, st.maker, seat, held);
            done.filled(m, &fills);
        }
        if reap_first {
            r.reap(m, seat, usize::from(EXIT_LIMIT)).unwrap();
        }
    }
    if cancel_first {
        st.issued.retain(|e| e.seat != seat);
    }
    r.withdraw_all(trader);
    let listing = exit_slots_of(&r.rows, seat).unwrap();
    r.give_back(trader, blind);
    let released = !r.w.seats[seat as usize].is_open();
    if listing.contains(&true) {
        assert!(!released, "a seat that lists an exit was given back");
    }
    if !released {
        return;
    }
    let after = exit_slots_of(&r.rows, seat).unwrap();
    assert!(!after.contains(&true), "a seat given back keeps an exit");
    st.issued.retain(|e| e.seat != seat);
    if retake {
        st.keys_made = st.keys_made.wrapping_add(1);
        let key = [0x80 | st.keys_made; 32];
        let taken = take_seat(&mut r.w.ledger(), &key).unwrap();
        r.w.keys[taken as usize] = key;
        r.w.deposit(taken, input.within(1_000, 30_000));
    }
}

fn step(st: &mut State, input: &mut Input) {
    let seat = st.first + u32::from(input.byte()) % TRADERS;
    let m = usize::from(input.byte()) % MARKETS_HERE;
    let positions = bases(&st.r.w);
    let orders = resting_orders(&st.r.w);
    let carriers: Vec<Vec<u64>> = (0..MARKETS_HERE)
        .map(|m| attached_orders(&st.r.w, m))
        .collect();
    let mut done = Done::default();
    match input.byte() % 18 {
        0..=2 => set_step(st, input, seat, m, &mut done),
        3 => replace_step(st, input, seat, m, &mut done),
        4 => cancel_step(st, input, seat, m),
        5 => {
            let r = &mut st.r;
            let before = r.snapshot();
            let w = r.w.clone();
            match r.cancel_all_exits(m, trader_of(&w, seat)) {
                Ok(0) | Err(_) => {
                    assert!(before == r.snapshot(), "a cancel of no exit changed state")
                }
                Ok(_) => st.issued.retain(|e| !(e.seat == seat && e.market == m)),
            }
        }
        6 => {
            let stranger = [0xEE; 32];
            let asked = st.r.views(
                m,
                Trader {
                    seat,
                    owner: &stranger,
                },
            );
            assert!(asked.is_err(), "a stranger read a seat's exits");
        }
        7..=9 => order_step(st, input, seat, m, &mut done),
        10 => {
            let r = &mut st.r;
            let w = r.w.clone();
            let market = &w.markets[m];
            let resting: Vec<u64> = market.bids[..market.book.bid_count as usize]
                .iter()
                .chain(&market.asks[..market.book.ask_count as usize])
                .filter(|o| o.seat == seat)
                .map(|o| o.sequence)
                .collect();
            if let Some(sequence) = resting.get(usize::from(input.byte()) % resting.len().max(1)) {
                r.cancel_resting(m, trader_of(&w, seat), *sequence).unwrap();
            }
        }
        11 => quote_step(st, input, m, &mut done),
        12 | 13 => fire_step(st, input, m, &mut done),
        14 => clock_step(st, input),
        15 | 16 => retry_step(st, input, m, &mut done),
        _ => release_step(st, input, seat, &mut done),
    }
    let still = resting_orders(&st.r.w);
    let left = orders.iter().filter(|order| !still.contains(order));
    done.touched.extend(left.map(|&(seat, m, _)| (seat, m)));
    settle(st, &positions, &carriers, done);
}

/// Every resting order of every market, by seat, market and sequence.
fn resting_orders(w: &World) -> Vec<(u32, usize, u64)> {
    let mut orders = Vec::new();
    for (m, market) in w.markets.iter().enumerate() {
        let bids = &market.bids[..market.book.bid_count as usize];
        let asks = &market.asks[..market.book.ask_count as usize];
        orders.extend(bids.iter().chain(asks).map(|o| (o.seat, m, o.sequence)));
    }
    orders
}

/// Folds a step into the model: an exit set on its own on a position that ended or flipped
/// can never be listed again, any other exit whose position moved, whose seat filled or
/// lost a resting order may have changed, an exit whose seat's resting order that carries
/// exits (`carriers`, of each market, as the step began) filled may be armed again, and
/// the exits the step handed out are listed.
fn settle(st: &mut State, positions: &[[i64; MARKETS_HERE]], carriers: &[Vec<u64>], done: Done) {
    for &(seat, m, sequence) in &done.made {
        if carriers[m].contains(&sequence) {
            refill(st, seat, m);
        }
    }
    for (seat, was) in positions.iter().enumerate() {
        let seat = seat as u32;
        for (m, was) in was.iter().enumerate() {
            let now = base(&st.r.w, seat, m);
            let ended = *was != 0 && now.signum() != was.signum();
            if ended {
                st.issued
                    .retain(|e| e.attached || !(e.seat == seat && e.market == m));
            }
            if ended || now != *was || done.touched.contains(&(seat, m)) {
                for exit in st
                    .issued
                    .iter_mut()
                    .filter(|e| e.seat == seat && e.market == m)
                {
                    exit.sure = false;
                }
            }
        }
    }
    st.tracked.extend(done.fresh.iter().map(Tracked::of));
    st.issued.extend(done.fresh);
}

/// The exits that ride on an order of `seat` on market `m` may be armed again: one of the
/// seat's resting orders that carries exits filled.
fn refill(st: &mut State, seat: u32, m: usize) {
    let riding = st.tracked.iter_mut().filter(|exit| exit.attached);
    for exit in riding.filter(|exit| exit.market == m && exit.owner.seat == seat) {
        exit.refilled = true;
    }
}

/// Every fired order that filled was placed by one exit handed out in the run, named by
/// its receipts: one armed in this market's heap as the pass began, never one that had
/// left the heap. An exit fires again, in this pass or a later one, only once its retry
/// delay has run from the last time an order it placed filled, or, riding on an order,
/// once a fill of one of its seat's resting orders that carry exits (`carriers`, as the
/// pass began) armed it again: the fills of the pass count in the order they were made.
fn check_fired_once(
    st: &mut State,
    m: usize,
    armed_before: &[HeapOwner],
    seen: &[(Vec<Fill>, PlaceOutcome)],
    carriers: &[u64],
) {
    let now = st.r.w.now;
    for (fills, _) in seen {
        check_one_fire(st, m, armed_before, fills, now);
        for fill in fills
            .iter()
            .filter(|fill| carriers.contains(&fill.maker_sequence))
        {
            refill(st, fill.maker_seat, m);
        }
    }
}

/// The fired order whose fills are `fills` was placed by one exit handed out in the run,
/// as `check_fired_once` says.
fn check_one_fire(st: &mut State, m: usize, armed_before: &[HeapOwner], fills: &[Fill], now: i64) {
    let Some(first) = fills.first() else {
        return;
    };
    let gone = st.gone.contains(&(m, first_owner(st, first)));
    let mut placers = st.tracked.iter_mut().filter(|exit| exit.placed(first));
    let Some(exit) = placers.next() else {
        panic!("a fired order of seat {} names no exit", first.taker_seat);
    };
    assert!(placers.next().is_none(), "two exits share a receipt");
    assert!(
        fills.iter().all(|fill| exit.placed(fill)),
        "one fired order carries the receipts of two exits"
    );
    assert!(
        exit.market == m && exit.owner.seat == first.taker_seat,
        "an exit fired for another market or seat"
    );
    assert!(
        exit.attached || armed_before.contains(&exit.owner),
        "an exit fired that was not armed: {:?}",
        exit.owner
    );
    assert!(
        !gone,
        "an exit fired after it left the heap: {:?}",
        exit.owner
    );
    if let Some(last) = exit.fired_at {
        let rearmed = exit.attached && exit.refilled;
        assert!(
            now >= last + RETRY || rearmed,
            "an exit fired again at {now}, {} after it last filled: {:?}",
            now - last,
            exit.owner
        );
    }
    exit.fired_at = Some(now);
    exit.refilled = false;
}

/// The owner of the one exit whose receipt `fill` carries, or a seat no exit has.
fn first_owner(st: &State, fill: &Fill) -> HeapOwner {
    let placer = st.tracked.iter().find(|exit| exit.placed(fill));
    placer.map_or(
        HeapOwner {
            seat: u32::MAX,
            slot: 0,
            generation: 0,
        },
        |exit| exit.owner,
    )
}

/// Each heap's own audit and its agreement with every list, its room for two places a
/// seat, and a reservation for every record a page holds of its market; and no entry of a
/// standalone exit that left it ever comes back.
fn check_heaps(st: &mut State) {
    let r = &st.r;
    let mut rows = r.rows.clone();
    let mut pages = r.pages.clone();
    let mut undo = r.undo.clone();
    let store = store(&mut rows, &mut pages, &mut undo);
    let records = page_records(r);
    for m in 0..MARKETS_HERE {
        let mut bytes = r.heaps[m].clone();
        let heap = TriggerHeap::open(&mut bytes).unwrap();
        audit_exits(&heap, &store, &r.w.seats, m as u8, r.w.now).unwrap();
        assert!(heap.holds_ledger_of(r.w.seats.len() as u32).unwrap());
        let reader = heap.reader();
        let mut entries = Vec::new();
        for region in HeapRegion::ALL {
            let len = heap.len(region).unwrap();
            if len == 0 {
                continue;
            }
            audit_heap_range(&reader, region, 0, len as u16, m as u8, |seat, handle| {
                let page = &r.pages[(home_page(seat)? - 1) as usize];
                exit_body_of(bytemuck::cast_slice(page), handle, seat)
            })
            .unwrap();
            reader
                .audit_range(region, 0, len as u16, |entry| {
                    entries.push(entry.owner);
                    Ok(())
                })
                .unwrap();
        }
        assert!(
            entries.len() as u32 <= heap.records().unwrap(),
            "heap records"
        );
        assert!(
            records[m] == heap.records().unwrap(),
            "page records of market {m}"
        );
        for owner in &entries {
            assert!(
                r.w.seats[owner.seat as usize].is_open(),
                "an exit outlived its seat"
            );
            let back = st.gone.contains(&(m, *owner));
            assert!(!back, "an entry that left the heap came back: {owner:?}");
        }
        for owner in &st.armed[m] {
            let rides = st
                .tracked
                .iter()
                .any(|exit| exit.attached && exit.market == m && exit.owner == *owner);
            if !rides && !entries.contains(owner) {
                st.gone.push((m, *owner));
            }
        }
        st.armed[m] = entries;
    }
}

/// Each page counts exactly its live exit slots, every one owned by an open seat homed
/// there; returns the exit records of each market across the pages.
fn page_records(r: &Rig) -> [u32; MARKETS_HERE] {
    let mut records = [0u32; MARKETS_HERE];
    for (at, page) in r.pages.iter().enumerate() {
        let mut words = page.clone();
        let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
        let mut live = 0u32;
        for slot in pool.slots() {
            if slot.header.tag != SLOT_LIVE || slot.header.kind != POOL_KIND_EXIT {
                continue;
            }
            live += 1;
            let owner = slot.header.owner_seat;
            assert!(
                r.w.seats[owner as usize].is_open(),
                "a slot outlived seat {owner}"
            );
            assert!(
                home_page(owner).unwrap() as usize == at + 1,
                "a slot off its home page"
            );
            if let Ok(record) = ExitRecord::read(&slot.body) {
                records[usize::from(record.market)] += 1;
            }
        }
        assert!(
            live == pool.header().live_exit,
            "page {at} counts its exits wrong"
        );
    }
    records
}

/// Every open seat lists at most `EXIT_LIMIT` exits a position, each one it was handed with
/// the fields it was set with and never one that left the heap, and every exit nothing has
/// touched since.
fn check_lists(st: &mut State) {
    for seat in st.first..st.r.w.seats.len() as u32 {
        if !st.r.w.seats[seat as usize].is_open() {
            continue;
        }
        for m in 0..MARKETS_HERE {
            let views = st.r.views(m, trader_of(&st.r.w, seat)).unwrap();
            let listed = views.listed();
            assert!(
                listed.len() <= usize::from(EXIT_LIMIT),
                "seat {seat} lists {}",
                listed.len()
            );
            for (at, view) in listed.iter().enumerate() {
                let twice = listed[..at].iter().any(|other| other.handle == view.handle);
                assert!(!twice, "a list shows one exit twice");
                let handle = handle_from_stored(view.handle).unwrap();
                let back = st.gone.contains(&(m, owner_of(seat, handle)));
                assert!(!back, "a list shows an exit that left the heap");
                let exit = st
                    .issued
                    .iter_mut()
                    .find(|e| e.seat == seat && e.market == m && e.handle == view.handle);
                let Some(exit) = exit else {
                    panic!("seat {seat} lists an exit it was not handed: {view:?}");
                };
                let same = view.kind == exit.kind
                    && view.trigger == exit.trigger
                    && view.expiry == exit.expiry
                    && (exit.worst == 0 || view.worst == exit.worst)
                    && view.lots == exit.lots
                    && (exit.attached || (view.parent_seq == 0 && view.share_bps == 0));
                assert!(same, "a listed exit is not the one handed out: {view:?}");
                if exit.lots != 0 {
                    assert!(view.executed <= exit.lots, "an exit closed past its size");
                }
                assert!(view.executed >= exit.executed, "an exit's closed lots fell");
                exit.executed = view.executed;
                exit.below = Some(view.flags & EXIT_VIEW_BELOW != 0);
            }
            let missing = st.issued.iter().find(|e| {
                e.seat == seat
                    && e.market == m
                    && e.sure
                    && listed.iter().all(|view| view.handle != e.handle)
            });
            assert!(
                missing.is_none(),
                "seat {seat} does not list {missing:?}: {listed:?}"
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut st = stage(&mut input);
    check_heaps(&mut st);
    for _ in 0..STEPS {
        if input.0.is_empty() {
            break;
        }
        step(&mut st, &mut input);
        st.r.w.check_conserved();
        check_heaps(&mut st);
        check_lists(&mut st);
    }
});
