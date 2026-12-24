//! Stop losses on the next layout (`docs/next-layout/01-seats-pool-and-conditional-orders.md`,
//! sections 6, 7, 10 and 12): an exit on an inline position takes one slot of kind exit
//! on the seat's home page and one entry of the market's heap, changing no byte of the
//! seat, and a pass anyone may run closes the position with the owner's own reduce-only
//! order once the mark crosses, then releases both.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const LOTS: u64 = 10;
const COUNTERPARTY: u64 = 10_000_000;
const HEAP_CAP: u32 = 16;
const SECRET: [u8; 16] = [7; 16];
const BUCKET_LEN: usize = 24;
const BUCKET_EXIT_HEAD: usize = 8;
const BUCKET_EXIT_COUNT: usize = 16;
const ROW_COUNT: usize = 120;
const BODY_EXIT_HEAD: usize = 56;
const BODY_GENERATION: usize = 64;
const BODY_EXIT_COUNT: usize = 72;
/// Seconds before a record whose close left its position standing is tried again.
const RETRY: i64 = 10;

/// A `World` with the sidecar rows, the eight pool pages, the undo scratch and the heap
/// of market 0. Every call that fails, or that the engine refuses as an outcome, must
/// leave every byte as it was, but for a set refused for room, which keeps the release of
/// the seat's own stale exits on the market; and after every call the heap and the
/// records must agree.
#[derive(Clone)]
struct Rig {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heap: Vec<u8>,
}

/// A page of `slots` slots with no kind limit and no reserve.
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
    OverflowStore::new(rows, pages, undo).unwrap()
}

fn risks_of(w: &World) -> Vec<MarketRisk> {
    let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
    for market in &w.markets {
        risks[usize::from(market.params.market_id)] =
            MarketRisk::new(&market.params, &market.price, &market.book);
    }
    risks
}

/// A perp without fees or funding, so every number below is position arithmetic.
fn perp(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.taker_fee_bps = 0;
    params.funding_cap_bps = 0;
    params
}

fn stop(trigger: u64) -> ExitSpec {
    ExitSpec {
        kind: EXIT_STOP_LOSS,
        flags: SPEC_WHOLE,
        trigger,
        secret: SECRET,
        ..ExitSpec::default()
    }
}

fn take_profit(trigger: u64) -> ExitSpec {
    ExitSpec {
        kind: EXIT_TAKE_PROFIT,
        ..stop(trigger)
    }
}

/// `spec` on a fixed `size` lots instead of the whole position.
fn sized(spec: ExitSpec, size: u32) -> ExitSpec {
    ExitSpec {
        flags: 0,
        size,
        ..spec
    }
}

impl Rig {
    fn new(markets: u8, page_slots: u32, heap_cap: u32) -> Rig {
        Rig::with_book(markets, page_slots, heap_cap, 8)
    }

    /// A rig whose books hold `book` orders a side.
    fn with_book(markets: u8, page_slots: u32, heap_cap: u32, book: usize) -> Rig {
        let seats = 24;
        let mut w = World::new(seats, book);
        for id in 0..markets {
            w.add_market(perp(id));
        }
        let mut heap = vec![0u8; TriggerHeap::byte_len(heap_cap).unwrap()];
        TriggerHeap::init(&mut heap, heap_cap).unwrap();
        Rig {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(page_slots)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
        }
    }

    fn open(&mut self, key: [u8; 32]) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        seat
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let free = self.w.header.free_head as u8;
        self.funded_as([200u8.wrapping_add(free); 32], amount)
    }

    fn funded_as(&mut self, key: [u8; 32], amount: u64) -> u32 {
        let seat = self.open(key);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
        seat
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes.extend_from_slice(&self.heap);
        bytes
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        self.place_under(m, seat, order, Trading::Open)
    }

    fn place_under(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        trading: Trading,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = env_of(w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let placed = place_order_under(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            trading,
            &mut w.fills,
        );
        self.check();
        placed
    }

    /// `buyer` takes `lots` from `seller`'s ask at `price`.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) {
        self.place(m, seller, limit(Side::Ask, price, lots))
            .unwrap();
        let outcome = self.place(m, buyer, ioc(Side::Bid, price, lots)).unwrap();
        assert_eq!(outcome.filled, lots);
    }

    /// `liquidator` takes over all it may of `target`'s position on market `m`, with the
    /// pool, at any price.
    fn liquidate(&mut self, m: usize, liquidator: u32, target: u32) -> LiquidationOutcome {
        let key = self.w.key(liquidator);
        let short = self.base(target, m) < 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = env_of(w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let outcome = liquidate(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader {
                seat: liquidator,
                owner: &key,
            },
            &request,
        )
        .unwrap();
        self.check();
        outcome
    }

    fn set_mark(&mut self, m: usize, price: u64) {
        let now = self.w.now;
        self.w.markets[m].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
    }

    fn mark(&self, m: usize) -> Option<u64> {
        let market = &self.w.markets[m];
        MarketRisk::new(&market.params, &market.price, &market.book).usable_mark(self.w.now)
    }

    fn set_all_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        specs: &[ExitSpec],
    ) -> EngineResult<Result<[Option<ExitHandle>; EXITS_PER_CALL], EngineError>> {
        let before = self.snapshot();
        let reaped = {
            let mut copy = self.clone();
            copy.reap_on(seat, m as u8, SEAT_SLOTS * usize::from(EXITS_PER_POSITION));
            copy.snapshot()
        };
        let mark = self.mark(m);
        let set = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            set_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &self.w.markets[m].params,
                mark,
                self.w.now,
                Trader {
                    seat,
                    owner: &owner,
                },
                specs,
            )
        };
        match set {
            Ok(Ok(_)) => {}
            Ok(Err(
                EngineError::PoolFull
                | EngineError::PoolReserveOnly
                | EngineError::PoolKindLimit
                | EngineError::HeapFull,
            )) => assert!(
                reaped == self.snapshot(),
                "a set refused for room wrote more than the release of the seat's stale exits"
            ),
            _ => assert!(before == self.snapshot(), "a refused exit changed state"),
        }
        self.check();
        set
    }

    fn set_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        spec: ExitSpec,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let set = self.set_all_as(m, seat, owner, &[spec])?;
        Ok(set.map(|handles| handles[0].unwrap()))
    }

    fn set(
        &mut self,
        m: usize,
        seat: u32,
        spec: ExitSpec,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let owner = self.w.key(seat);
        self.set_as(m, seat, owner, spec)
    }

    /// Sets a take profit and a stop loss in one call and returns their handles.
    fn set_pair(
        &mut self,
        m: usize,
        seat: u32,
        specs: [ExitSpec; 2],
    ) -> EngineResult<Result<[ExitHandle; 2], EngineError>> {
        let owner = self.w.key(seat);
        let set = self.set_all_as(m, seat, owner, &specs)?;
        Ok(set.map(|handles| handles.map(Option::unwrap)))
    }

    fn cancel_as(
        &mut self,
        m: u8,
        seat: u32,
        owner: [u8; 32],
        handle: ExitHandle,
    ) -> EngineResult<Result<(), EngineError>> {
        let before = self.snapshot();
        let cancelled = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            cancel_exit(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                m,
                Trader {
                    seat,
                    owner: &owner,
                },
                handle,
            )
        };
        if !matches!(cancelled, Ok(Ok(()))) {
            assert!(before == self.snapshot(), "a refused cancel changed state");
        }
        self.check();
        cancelled
    }

    fn cancel(
        &mut self,
        m: u8,
        seat: u32,
        handle: ExitHandle,
    ) -> EngineResult<Result<(), EngineError>> {
        let owner = self.w.key(seat);
        self.cancel_as(m, seat, owner, handle)
    }

    /// Releases up to `max` of the seat's records on market `m` that no longer protect a
    /// position, unchecked, and says how many went.
    fn reap_on(&mut self, seat: u32, m: u8, max: usize) -> u32 {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        reap_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            seat,
            m,
            self.w.now,
            max,
        )
        .unwrap()
    }

    /// Reaps up to `max` of the seat's records on market 0 and says how many went.
    fn reap(&mut self, seat: u32, max: usize) -> u32 {
        let before = self.snapshot();
        let released = self.reap_on(seat, 0, max);
        if released == 0 {
            assert!(
                before == self.snapshot(),
                "a reap that released nothing changed state"
            );
        }
        self.check();
        released
    }

    fn listing(&mut self, seat: u32) -> [bool; SEAT_SLOTS] {
        exit_slots_of(&self.rows, seat).unwrap()
    }

    /// Runs one pass on market 0 as `call` says and returns what the engine answered,
    /// with every fill it made added to `fills`. Nothing is checked.
    fn fire_as(&mut self, max: usize, call: Call, fills: &mut Vec<Fill>) -> EngineResult<ExitPass> {
        let w = &mut self.w;
        let mut risks = risks_of(w);
        if let Some(m) = call.without_market {
            risks[m] = MarketRisk::NONE;
        }
        let env = Env {
            max_steps: call.max_steps,
            ..env_of(w, &risks)
        };
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let mut view = w.markets[0].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let entries = call.journal.unwrap_or(w.journal.len());
        let mut journal = Journal::new(&mut w.journal[..entries]);
        fire_exits(
            &mut heap,
            &mut ledger,
            &mut view,
            &mut journal,
            &mut store,
            &env,
            call.trading,
            &mut w.fills,
            &FireRules {
                max,
                retry_delay: RETRY,
            },
            |made, _| fills.extend_from_slice(made.as_slice()),
        )
    }

    /// Runs one pass on market 0 and returns it with every fill it made.
    fn fire(&mut self, max: usize) -> (ExitPass, Vec<Fill>) {
        let before = self.snapshot();
        let mut fills = Vec::new();
        let pass = self.fire_as(max, Call::default(), &mut fills).unwrap();
        if pass.idle.is_some() || pass == ExitPass::default() {
            assert!(
                before == self.snapshot(),
                "a pass that did nothing changed state"
            );
        }
        self.check();
        (pass, fills)
    }

    /// The lots the seat holds on market `m`, inline or in the pool.
    fn base(&self, seat: u32, m: usize) -> i64 {
        self.wide(seat).slot(m).unwrap().base
    }

    /// The seat with its positions in the pool.
    fn wide(&self, seat: u32) -> Wide {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let stored = self.w.seats[seat as usize];
        Wide {
            seat: stored,
            overflow: store.load(seat, &stored).unwrap(),
        }
    }

    /// The bodies of the seat's positions in the pool, in its chain's order.
    fn pool_bodies(&self, seat: u32) -> Vec<[u8; POOL_BODY_SIZE]> {
        let overflow = self.wide(seat).overflow;
        let mut bytes = self.pages[(home_page(seat).unwrap() - 1) as usize].clone();
        let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
        (0..OVERFLOW_SLOTS)
            .filter(|entry| overflow.stored & (1 << entry) != 0)
            .map(|entry| *pool.resolve_owned(overflow.handles[entry], seat).unwrap())
            .collect()
    }

    /// The pool positions the seat counts in its byte 122, and the ones its row chains.
    fn pooled(&self, seat: u32) -> (u8, u8) {
        let row = seat as usize * SIDECAR_ROW_LEN;
        (
            self.w.seats[seat as usize].overflow_count,
            self.rows[row + ROW_COUNT],
        )
    }

    fn page_header(&self, seat: u32) -> PoolHeader {
        let mut bytes = self.pages[(home_page(seat).unwrap() - 1) as usize].clone();
        *Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes))
            .unwrap()
            .header()
    }

    /// The head and count of each of the seat's lists: its inline slots' buckets, then the
    /// bodies of its positions in the pool.
    fn lists(&self, seat: u32) -> Vec<(Option<ExitHandle>, u8)> {
        let row = &self.rows[seat as usize * SIDECAR_ROW_LEN..][..SIDECAR_ROW_LEN];
        let inline = (0..SEAT_SLOTS).map(|slot| {
            let bucket = slot * BUCKET_LEN;
            list_at(row, bucket + BUCKET_EXIT_HEAD, bucket + BUCKET_EXIT_COUNT)
        });
        let pooled = self
            .pool_bodies(seat)
            .into_iter()
            .map(|body| list_at(&body, BODY_EXIT_HEAD, BODY_EXIT_COUNT));
        inline.chain(pooled).collect()
    }

    fn records(&mut self) -> u32 {
        TriggerHeap::open(&mut self.heap)
            .unwrap()
            .records()
            .unwrap()
    }

    /// Entries in each of the heap's five regions, in `HeapRegion::ALL`'s order.
    fn lengths(&mut self) -> [u32; HEAP_REGIONS] {
        let heap = TriggerHeap::open(&mut self.heap).unwrap();
        HeapRegion::ALL.map(|region| heap.len(region).unwrap())
    }

    /// Moves the clock on by `seconds` and publishes `mark` on market 0 at the new time.
    fn later(&mut self, seconds: i64, mark: u64) {
        self.w.now += seconds;
        self.set_mark(0, mark);
    }

    fn exits_of(&self, seat: u32) -> u32 {
        self.lists(seat)
            .iter()
            .map(|(_, count)| u32::from(*count))
            .sum()
    }

    /// Every record on the seat's lists, by walking each from its head.
    fn listed(&self, seat: u32) -> Vec<ExitRecord> {
        let mut records = Vec::new();
        for (head, _) in self.lists(seat) {
            let mut next = head;
            while let Some(handle) = next {
                let record = self.record(seat, handle);
                next = record.next;
                records.push(record);
            }
        }
        records
    }

    fn record(&self, seat: u32, handle: ExitHandle) -> ExitRecord {
        let mut bytes = self.pages[(home_page(seat).unwrap() - 1) as usize].clone();
        let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
        ExitRecord::read(pool.resolve_owned(handle, seat).unwrap()).unwrap()
    }

    /// The heap's own audit, every record on a list armed in the heap where it says,
    /// and each page's live exits equal to the exits its seats' rows count.
    fn check(&mut self) {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let mut heap = self.heap.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let heap = TriggerHeap::open(&mut heap).unwrap();
        audit_exits(&heap, &store, &self.w.seats, 0).unwrap();
        let mut live = [0u32; HOME_PAGES];
        for at in 0..self.w.seats.len() as u32 {
            live[(home_page(at).unwrap() - 1) as usize] += self.exits_of(at);
        }
        for (at, held) in live.iter().enumerate() {
            let mut bytes = self.pages[at].clone();
            let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
            assert_eq!(pool.header().live_exit, *held, "live exits of page {at}");
        }
    }
}

/// How the program calls a pass: the step limit it gives, the journal entries it sizes
/// (all of the world's when `None`), a market whose risk row it leaves out, and whether
/// the exchange takes new risk.
#[derive(Clone, Copy)]
struct Call {
    max_steps: u32,
    journal: Option<usize>,
    without_market: Option<usize>,
    trading: Trading,
}

impl Default for Call {
    fn default() -> Self {
        Call {
            max_steps: 8,
            journal: None,
            without_market: None,
            trading: Trading::Open,
        }
    }
}

/// The list whose head handle is stored at `head` of `bytes` and whose count is at `count`.
fn list_at(bytes: &[u8], head: usize, count: usize) -> (Option<ExitHandle>, u8) {
    let stored = u64::from_le_bytes(bytes[head..head + 8].try_into().unwrap());
    (handle_from_stored(stored), bytes[count])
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

/// Seat 2 long `LOTS` on market 0 at the mark from seat 3, and seat 4, the bidder that
/// takes what a stop sells.
fn long_on_one_market() -> (Rig, u32, u32, u32) {
    let mut r = Rig::new(2, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(r.base(a, 0), LOTS as i64);
    (r, a, b, c)
}

/// Moves the mark to 940, below a stop at 950, and rests `lots` of bids there.
fn crossed_with_bids(r: &mut Rig, bidder: u32, lots: u64) {
    r.set_mark(0, 940);
    if lots > 0 {
        r.place(0, bidder, limit(Side::Bid, 940, lots)).unwrap();
    }
}

#[test]
fn a_stop_loss_takes_one_exit_slot_and_one_heap_entry_and_changes_no_seat_byte() {
    let (mut r, a, _, _) = long_on_one_market();
    let seat = r.w.seats[a as usize];
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(
        bytemuck::bytes_of(&r.w.seats[a as usize]),
        bytemuck::bytes_of(&seat)
    );
    let slot = seat.slot_index(0).unwrap();
    let record = r.record(a, handle);
    assert_eq!(record.trigger, 950);
    assert_eq!(
        record.worst, 850,
        "the default is 10% past the trigger, on the tick"
    );
    assert_eq!(record.flags, RECORD_WHOLE | RECORD_BELOW);
    assert_eq!(record.region, HeapRegion::ExitBelow.number());
    assert_eq!(record.exit_kind, EXIT_STOP_LOSS);
    assert_eq!(record.market, 0);
    assert_eq!(record.economic_gen, seat.generation(slot));
    assert_eq!(record.key_epoch, seat.seat_epoch());
    assert_eq!(record.secret, SECRET);
    assert_eq!(record.next, None);
    assert_eq!(r.records(), 1);
    assert_eq!(r.exits_of(a), 1);
    let stored = stored_handle(handle).unwrap();
    assert_eq!(handle_from_stored(stored), Some(handle));
    assert_eq!(stored & u64::from(u32::MAX), u64::from(handle.index) + 1);
}

#[test]
fn a_spec_that_contradicts_itself_is_an_error_and_nothing_is_written() {
    let (mut r, a, b, _) = long_on_one_market();
    let malformed = [
        ExitSpec {
            kind: 0,
            ..stop(950)
        },
        ExitSpec {
            kind: 3,
            ..stop(950)
        },
        ExitSpec {
            flags: SPEC_WHOLE | 2,
            ..stop(950)
        },
        ExitSpec {
            size: 5,
            ..stop(950)
        },
        ExitSpec {
            share_bps: 100,
            ..stop(950)
        },
    ];
    for spec in malformed {
        assert_eq!(r.set(0, a, spec), Err(EngineError::ExitInvalid), "{spec:?}");
    }
    let stranger = r.w.key(b);
    assert_eq!(
        r.set_as(0, a, stranger, stop(950)),
        Err(EngineError::NotSeatOwner)
    );
    let owner = r.w.key(a);
    for specs in [
        &[][..],
        &[take_profit(1_050), stop(950), stop(940)][..],
        &[
            take_profit(1_050),
            ExitSpec {
                share_bps: 100,
                ..stop(950)
            },
        ][..],
    ] {
        assert_eq!(
            r.set_all_as(0, a, owner, specs),
            Err(EngineError::ExitInvalid),
            "{} specs",
            specs.len()
        );
    }
    assert_eq!(r.records(), 0);
}

#[test]
fn an_exit_the_position_or_the_mark_does_not_allow_is_refused_and_nothing_is_written() {
    let (mut r, a, _, _) = long_on_one_market();
    let refused = |r: &mut Rig, spec: ExitSpec| r.set(0, a, spec).unwrap().unwrap_err();
    for spec in [
        take_profit(1_000),
        take_profit(950),
        ExitSpec {
            worst: 1_060,
            ..take_profit(1_050)
        },
        take_profit(1_810),
        sized(stop(950), 0),
        sized(stop(950), LOTS as u32 + 1),
        stop(1_000),
        stop(1_010),
        stop(955),
        stop(0),
        stop(MAX_PRICE + 10),
        stop(190),
        ExitSpec {
            worst: 960,
            ..stop(950)
        },
        ExitSpec {
            worst: 945,
            ..stop(950)
        },
        ExitSpec {
            expiry: -1,
            ..stop(950)
        },
        ExitSpec {
            expiry: r.w.now,
            ..stop(950)
        },
    ] {
        assert_eq!(refused(&mut r, spec), EngineError::ExitInvalid, "{spec:?}");
    }
    assert_eq!(
        r.set(1, a, stop(950)).unwrap(),
        Err(EngineError::ExitInvalid),
        "no position on market 1"
    );
    assert!(
        r.set(0, a, stop(200)).unwrap().is_ok(),
        "80% of the mark away is allowed"
    );
    assert_eq!(refused(&mut r, stop(950)), EngineError::ExitLimit);
    assert!(r.set(0, a, take_profit(1_800)).unwrap().is_ok());
    assert_eq!(refused(&mut r, take_profit(1_050)), EngineError::ExitLimit);
}

#[test]
fn an_exit_without_a_usable_mark_is_refused() {
    let (mut r, a, _, _) = long_on_one_market();
    r.w.now += 61;
    assert_eq!(r.mark(0), None);
    assert_eq!(
        r.set(0, a, stop(950)).unwrap(),
        Err(EngineError::ExitInvalid)
    );
}

#[test]
fn a_full_heap_or_a_full_home_page_refuses_the_exit() {
    let mut r = Rig::new(1, 8, 1);
    let a = r.funded(10_000);
    let b = r.funded(10_000);
    r.trade(0, a, b, MARK, LOTS);
    r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.set(0, b, stop(1_050)).unwrap(),
        Err(EngineError::HeapFull)
    );

    let mut r = Rig::new(1, 0, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(10_000);
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(r.set(0, a, stop(950)).unwrap(), Err(EngineError::PoolFull));
}

#[test]
fn a_stop_fires_once_the_mark_crosses_and_closes_the_whole_position_with_the_owners_order() {
    let (mut r, a, _, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.set_mark(0, 960);
    let (pass, _) = r.fire(4);
    assert_eq!(pass, ExitPass::default(), "not crossed yet");

    crossed_with_bids(&mut r, c, LOTS);
    let (pass, fills) = r.fire(4);
    assert_eq!(pass.fired, 1);
    assert_eq!(pass.placed, 1);
    assert_eq!(pass.filled_lots, LOTS);
    assert_eq!(pass.released, 1);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.base(c, 0), LOTS as i64);
    assert_eq!(fills.len(), 1);
    let fill = fills[0];
    assert_eq!((fill.taker_seat, fill.maker_seat), (a, c));
    assert_eq!(fill.taker_side, Side::Ask);
    assert_eq!(fill.price, 940);
    assert_eq!(
        fill.taker_receipt,
        receipt(sha, &SECRET, fill.fill_seq, ROLE_TAKER),
        "the order carries the owner's secret"
    );
    assert_eq!(r.records(), 0);
    assert_eq!(r.exits_of(a), 0);
}

#[test]
fn a_stale_mark_a_pause_or_a_bad_budget_fires_nothing() {
    let (mut r, a, _, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, LOTS);

    r.w.now += 61;
    assert_eq!(r.fire(4).0.idle, Some(ExitIdle::MarkNotUsable));
    r.set_mark(0, 940);

    r.w.paused = true;
    assert_eq!(r.fire(4).0.idle, Some(ExitIdle::ExchangePaused));
    r.w.paused = false;

    r.w.markets[0].params.status = STATUS_PAUSED;
    assert_eq!(r.fire(4).0.idle, Some(ExitIdle::MarketPaused));
    r.w.markets[0].params.status = 0;

    for max in [0, MAX_FIRES_PER_PASS + 1] {
        assert_eq!(r.fire(max).0.idle, Some(ExitIdle::BadBudget));
    }
    assert_eq!(r.base(a, 0), LOTS as i64);
    assert_eq!(r.fire(4).0.fired, 1);
    assert_eq!(r.base(a, 0), 0);
}

#[test]
fn a_stop_is_tried_once_a_pass_and_never_fires_again_once_spent() {
    let (mut r, a, _, c) = long_on_one_market();
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, 4);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.released, pass.retried),
        (1, 4, 0, 1)
    );
    assert_eq!(fills.len(), 1);
    assert_eq!(r.base(a, 0), 6);
    assert_eq!(r.records(), 1, "still armed for what is left");
    let record = r.record(a, handle);
    assert_eq!(
        (record.region, record.next_attempt),
        (HeapRegion::Retry.number(), r.w.now + RETRY)
    );

    let (pass, fills) = r.fire(4);
    assert_eq!(pass, ExitPass::default(), "not before its retry time");
    assert!(fills.is_empty());

    r.later(RETRY, 940);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.retried),
        (1, 0, 1),
        "nothing to fill against"
    );
    assert!(fills.is_empty());

    r.place(0, c, limit(Side::Bid, 940, 20)).unwrap();
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, 6, 1));
    assert_eq!(r.base(a, 0), 0);

    r.later(RETRY, 940);
    let (pass, fills) = r.fire(4);
    assert_eq!(pass, ExitPass::default());
    assert!(fills.is_empty());
    assert_eq!(r.base(c, 0), LOTS as i64);
}

#[test]
fn a_stop_sells_only_what_is_left_of_a_position_that_shrank() {
    let (mut r, a, b, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, 4);
    assert_eq!(r.base(a, 0), 6);
    crossed_with_bids(&mut r, c, 20);
    let (pass, _) = r.fire(4);
    assert_eq!(pass.filled_lots, 6);
    assert_eq!(r.base(a, 0), 0, "never short");
    assert_eq!(r.records(), 0);
}

#[test]
fn a_stop_on_a_position_closed_or_flipped_since_is_released_without_an_order() {
    for sold in [LOTS, 2 * LOTS] {
        let (mut r, a, b, c) = long_on_one_market();
        r.set(0, a, stop(950)).unwrap().unwrap();
        r.trade(0, b, a, MARK, sold);
        let left = LOTS as i64 - sold as i64;
        crossed_with_bids(&mut r, c, 20);
        let (pass, fills) = r.fire(4);
        assert_eq!((pass.fired, pass.placed, pass.released), (0, 0, 1));
        assert!(fills.is_empty());
        assert_eq!(r.base(a, 0), left);
        assert_eq!(r.records(), 0);
        assert_eq!(r.exits_of(a), 0);
    }
}

#[test]
fn a_stop_never_fires_for_a_position_opened_after_the_one_it_was_set_on() {
    let (mut r, a, b, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(r.base(a, 0), LOTS as i64, "the same lots on the same slot");
    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (0, 1));
    assert!(fills.is_empty());
    assert_eq!(r.base(a, 0), LOTS as i64);
}

#[test]
fn a_stop_never_fires_for_the_next_owner_of_its_seat() {
    let (mut r, a, b, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    let key = r.w.key(a);
    let collateral = r.w.seats[a as usize].collateral as u64;
    {
        let risks = risks_of(&r.w);
        let env = env_of(&r.w, &risks);
        let mut ledger = ledger(&mut r.w.header, &mut r.w.seats);
        withdraw(
            &mut ledger,
            None,
            &env,
            Trader {
                seat: a,
                owner: &key,
            },
            Asset::Collateral,
            collateral,
        )
        .unwrap();
        close_seat(
            &mut ledger,
            Trader {
                seat: a,
                owner: &key,
            },
        )
        .unwrap();
    }
    r.w.custody_collateral -= i128::from(collateral);
    let next = r.funded_as([99; 32], 10_000);
    assert_eq!(next, a, "the freed seat is taken again");
    assert_ne!(r.w.key(next), key);
    r.trade(0, next, b, MARK, LOTS);
    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (0, 1));
    assert!(fills.is_empty());
    assert_eq!(r.base(next, 0), LOTS as i64);
}

#[test]
fn a_stop_set_before_the_seat_moved_to_its_next_epoch_never_fires() {
    let (mut r, a, _, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    let key = r.w.key(a);
    reset_seat_epoch(
        &mut ledger(&mut r.w.header, &mut r.w.seats),
        Trader {
            seat: a,
            owner: &key,
        },
    )
    .unwrap();
    crossed_with_bids(&mut r, c, 20);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (0, 1));
    assert_eq!(r.base(a, 0), LOTS as i64);
}

#[test]
fn a_slot_that_still_lists_an_exit_is_not_given_to_another_market_until_the_exit_is_gone() {
    let mut r = Rig::new(6, 8, HEAP_CAP);
    let a = r.funded(100_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    for m in 0..4 {
        r.trade(m, a, b, MARK, LOTS);
    }
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    let flat = r.w.seats[a as usize];
    assert_eq!(flat.slot_index(0), Some(0), "flat, and still market 0's");

    r.trade(4, a, b, MARK, LOTS);
    let seat = r.w.seats[a as usize];
    assert_eq!(
        seat.slot_index(0),
        Some(0),
        "the slot that lists the exit is kept"
    );
    assert_eq!(seat.slot_index(4), None, "market 4 went to the pool");
    assert_eq!(r.base(a, 4), LOTS as i64);
    assert_eq!(r.exits_of(a), 1);

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.placed, pass.released),
        (0, 1),
        "stale: its position ended"
    );
    assert!(fills.is_empty());
    assert_eq!(r.base(a, 4), LOTS as i64);

    r.set_mark(0, MARK);
    r.trade(5, a, b, MARK, LOTS);
    assert_eq!(
        r.w.seats[a as usize].slot_index(5),
        Some(0),
        "once the exit is gone the slot is taken again"
    );
}

#[test]
fn the_deepest_crossing_fires_first_and_max_bounds_a_pass() {
    let (mut r, a, b, c) = long_on_one_market();
    let d = r.funded(10_000);
    r.trade(0, d, b, MARK, LOTS);
    r.set(0, a, stop(930)).unwrap().unwrap();
    r.set(0, d, stop(950)).unwrap().unwrap();
    r.set_mark(0, 920);
    r.place(0, c, limit(Side::Bid, 920, 2 * LOTS)).unwrap();
    let (pass, fills) = r.fire(1);
    assert_eq!(pass.fired, 1);
    assert_eq!(fills[0].taker_seat, d, "30 past its trigger against 10");
    assert_eq!(r.base(a, 0), LOTS as i64);
    let (pass, fills) = r.fire(1);
    assert_eq!(pass.fired, 1);
    assert_eq!(fills[0].taker_seat, a);
    assert_eq!(r.records(), 0);
}

/// Seat `x` buys one lot from `counterparty` at the mark and sets a stop at 990 whose
/// worst price is 990, so once the mark is under 990 its sell crosses no lower bid.
fn unfillable_stop(r: &mut Rig, x: u32, counterparty: u32) -> ExitHandle {
    r.trade(0, x, counterparty, MARK, 1);
    let spec = ExitSpec {
        worst: 990,
        ..stop(990)
    };
    r.set(0, x, spec).unwrap().unwrap()
}

#[test]
fn an_unfillable_root_does_not_hold_up_a_fillable_stop_behind_it() {
    let (mut r, v, b, c) = long_on_one_market();
    let x = r.funded(10_000);
    let stuck = unfillable_stop(&mut r, x, b);
    r.set(0, v, stop(980)).unwrap().unwrap();
    r.set_mark(0, 975);
    r.place(0, c, limit(Side::Bid, 970, LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!(r.base(v, 0), 0, "the stop behind the stuck one fills");
    assert_eq!(r.base(x, 0), 1, "the stuck one crosses no bid");
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.released),
        (2, LOTS, 1),
        "each tried once"
    );
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0].taker_seat, v);
    assert_eq!(
        r.lengths(),
        [0, 0, 0, 0, 1],
        "the stuck stop waits in the retry region"
    );
    assert_eq!(pass.retried, 1);
    let record = r.record(x, stuck);
    assert_eq!(
        (record.region, record.next_attempt),
        (HeapRegion::Retry.number(), r.w.now + RETRY)
    );
}

#[test]
fn a_stuck_long_root_does_not_hold_up_a_crossed_short_stop() {
    let (mut r, _, b, c) = long_on_one_market();
    let x = r.funded(10_000);
    let y = r.funded(10_000);
    unfillable_stop(&mut r, x, b);
    r.trade(0, b, y, MARK, LOTS);
    r.set_mark(0, 970);
    r.set(0, y, stop(980)).unwrap().unwrap();
    r.set_mark(0, 984);
    r.place(0, c, limit(Side::Ask, 990, LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!(r.base(y, 0), 0, "the short buys back, 4 past its trigger");
    assert_eq!(r.base(x, 0), 1, "the long 6 past its trigger stands");
    assert_eq!((pass.fired, pass.filled_lots), (2, LOTS));
    assert_eq!(fills[0].taker_seat, y);
    assert_eq!(r.lengths(), [0, 0, 0, 0, 1]);
}

#[test]
fn a_root_refused_for_margin_does_not_end_the_pass() {
    let (mut r, v, b, c) = long_on_one_market();
    let x = r.funded(1_300);
    r.trade(0, x, b, MARK, LOTS);
    r.place(0, x, limit(Side::Ask, 1_040, 15)).unwrap();
    r.set(0, x, stop(950)).unwrap().unwrap();
    r.set(0, v, stop(940)).unwrap().unwrap();
    r.set_mark(0, 900);
    r.place(0, c, limit(Side::Bid, 900, 2 * LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!(
        r.base(x, 0),
        LOTS as i64,
        "flat, its resting ask would stand alone without the margin for it"
    );
    assert_eq!(r.base(v, 0), 0, "the stop behind it fills");
    assert_eq!(
        (pass.fired, pass.placed, pass.filled_lots, pass.retried),
        (2, 1, LOTS, 1),
        "the refused order is no order"
    );
    assert_eq!(fills[0].taker_seat, v);
    assert_eq!(r.lengths(), [0, 0, 0, 0, 1]);
}

#[test]
fn a_retried_stop_the_mark_no_longer_crosses_goes_back_to_its_region() {
    let (mut r, _, b, c) = long_on_one_market();
    let x = r.funded(10_000);
    let handle = unfillable_stop(&mut r, x, b);
    r.set_mark(0, 985);
    r.fire(4);
    assert_eq!(r.lengths(), [0, 0, 0, 0, 1]);

    r.later(RETRY, MARK);
    let (pass, fills) = r.fire(4);
    assert!(fills.is_empty());
    assert_eq!(
        (pass.fired, pass.promoted),
        (0, 1),
        "a stop moved back is not tried"
    );
    assert_eq!(r.lengths(), [0, 1, 0, 0, 0]);
    assert_eq!(r.record(x, handle).region, HeapRegion::ExitBelow.number());

    r.set_mark(0, 985);
    r.place(0, c, limit(Side::Bid, 990, 1)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, 1, 1));
    assert_eq!(r.base(x, 0), 0);
    assert_eq!(r.lengths(), [0; HEAP_REGIONS]);
}

#[test]
fn with_fresh_stops_due_a_pass_spends_at_most_half_its_fires_on_retried_ones() {
    let mut r = Rig::new(1, 8, HEAP_CAP);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    for _ in 0..4 {
        let x = r.funded(10_000);
        unfillable_stop(&mut r, x, b);
    }
    let mut fresh = Vec::new();
    for _ in 0..3 {
        let v = r.funded(10_000);
        r.trade(0, v, b, MARK, LOTS);
        r.set(0, v, stop(980)).unwrap().unwrap();
        fresh.push(v);
    }
    r.set_mark(0, 985);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots), (4, 0));
    assert_eq!(r.lengths(), [0, 3, 0, 0, 4]);

    r.later(RETRY, 975);
    r.place(0, c, limit(Side::Bid, 970, 3 * LOTS)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.retried),
        (4, 2 * LOTS, 2)
    );
    let flat = fresh.iter().filter(|v| r.base(**v, 0) == 0).count();
    assert_eq!(flat, 2, "two of the four fires go to fresh stops");
    assert_eq!(r.lengths(), [0, 1, 0, 0, 4]);
}

#[test]
fn a_pass_moves_back_at_most_four_retried_stops_and_fires_the_fresh_one_behind_them() {
    let mut r = Rig::new(1, 8, HEAP_CAP);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    for _ in 0..PROMOTE_PER_PASS + 1 {
        let x = r.funded(10_000);
        unfillable_stop(&mut r, x, b);
    }
    r.set_mark(0, 985);
    r.fire(4);
    r.fire(1);
    assert_eq!(r.lengths(), [0, 0, 0, 0, 5]);

    let v = r.funded(20_000);
    r.later(2 * RETRY, 1_020);
    assert_eq!(
        r.w.now / RETRY % 2,
        0,
        "a window whose first step the retry lane leads"
    );
    r.trade(0, v, b, 1_020, LOTS);
    r.set(0, v, stop(1_000)).unwrap().unwrap();
    r.set_mark(0, 995);
    r.place(0, c, limit(Side::Bid, 990, LOTS)).unwrap();
    let (pass, _) = r.fire(1);
    assert_eq!(
        (pass.promoted, pass.fired, pass.filled_lots),
        (PROMOTE_PER_PASS as u32, 1, LOTS)
    );
    assert_eq!(r.base(v, 0), 0, "the fresh stop still fires");
    assert_eq!(r.lengths(), [0, 4, 0, 0, 1]);
}

#[test]
fn a_short_stops_above_the_mark_and_buys_back() {
    let (mut r, a, b, c) = long_on_one_market();
    let handle = r.set(0, b, stop(1_050)).unwrap().unwrap();
    let record = r.record(b, handle);
    assert_eq!(record.flags, RECORD_WHOLE);
    assert_eq!(
        record.worst, 1_160,
        "10% past 1,050 rounded up onto the tick"
    );
    assert_eq!(record.region, HeapRegion::ExitAbove.number());
    r.set_mark(0, 1_060);
    r.place(0, c, limit(Side::Ask, 1_060, LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots), (1, LOTS));
    assert_eq!(fills[0].taker_side, Side::Bid);
    assert_eq!(r.base(b, 0), 0);
    assert_eq!(r.base(a, 0), LOTS as i64);
}

#[test]
fn the_owner_cancels_its_stop_and_gets_back_everything_it_held() {
    let (mut r, a, _, c) = long_on_one_market();
    let seat = r.w.seats[a as usize];
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(r.cancel(0, a, handle), Ok(Ok(())));
    assert_eq!(r.records(), 0);
    assert_eq!(r.exits_of(a), 0);
    let mut heap = r.heap.clone();
    let heap = TriggerHeap::open(&mut heap).unwrap();
    assert_eq!(heap.len(HeapRegion::ExitBelow), Ok(0));
    let mut pool_bytes = r.pages[(home_page(a).unwrap() - 1) as usize].clone();
    let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut pool_bytes)).unwrap();
    assert!(pool.resolve_owned(handle, a).is_none(), "the slot is free");
    assert_eq!(pool.header().live_exit, 0);
    assert_eq!(r.w.seats[a as usize], seat, "no byte of the seat");

    assert_eq!(
        r.cancel(0, a, handle),
        Ok(Err(EngineError::ExitNotFound)),
        "twice"
    );
    crossed_with_bids(&mut r, c, 20);
    let (pass, _) = r.fire(4);
    assert_eq!(pass.fired, 0, "a cancelled stop never fires");
    assert_eq!(r.base(a, 0), LOTS as i64);
}

#[test]
fn a_handle_of_another_seat_another_market_or_a_slot_given_out_again_is_not_found() {
    let (mut r, a, b, _) = long_on_one_market();
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.cancel(0, b, handle),
        Ok(Err(EngineError::ExitNotFound)),
        "another seat"
    );
    assert_eq!(
        r.cancel(1, a, handle),
        Ok(Err(EngineError::ExitNotFound)),
        "another market"
    );
    assert_eq!(
        r.cancel_as(0, a, [1; 32], handle),
        Err(EngineError::NotSeatOwner),
        "not the seat's owner"
    );
    assert_eq!(r.records(), 1);

    assert_eq!(r.cancel(0, a, handle), Ok(Ok(())));
    let again = r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(again.index, handle.index, "the same slot");
    assert_ne!(again.generation, handle.generation);
    assert_eq!(
        r.cancel(0, a, handle),
        Ok(Err(EngineError::ExitNotFound)),
        "the old handle"
    );
    assert_eq!(r.records(), 1);
    assert_eq!(r.cancel(0, a, again), Ok(Ok(())));

    let mut neighbour = r.funded(10_000);
    while home_page(neighbour) != home_page(a) {
        neighbour = r.funded(10_000);
    }
    r.trade(0, neighbour, b, MARK, LOTS);
    let theirs = r.set(0, neighbour, stop(950)).unwrap().unwrap();
    assert_eq!(
        theirs.index, handle.index,
        "the same slot, now another seat's"
    );
    assert_eq!(r.cancel(0, a, handle), Ok(Err(EngineError::ExitNotFound)));
    assert_eq!(r.cancel(0, a, theirs), Ok(Err(EngineError::ExitNotFound)));
    assert_eq!(r.records(), 1);
}

#[test]
fn a_reap_releases_only_records_that_no_longer_protect_a_position() {
    let (mut r, a, b, c) = long_on_one_market();
    let d = r.funded(10_000);
    r.trade(0, d, b, MARK, LOTS);
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.set(0, d, stop(950)).unwrap().unwrap();
    assert_eq!(r.reap(a, 32), 0, "a live stop stays");
    assert_eq!(r.reap(c, 32), 0, "a seat with none");
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.reap(a, 0), 0, "a budget of none");
    assert_eq!(r.reap(d, 32), 0);
    assert_eq!(r.reap(a, 32), 1, "its position ended");
    assert_eq!(r.reap(a, 32), 0);
    assert_eq!((r.records(), r.exits_of(a), r.exits_of(d)), (1, 0, 1));
}

#[test]
fn a_set_releases_the_owners_stale_exits_on_the_market_before_it_counts_the_limit() {
    let (mut r, a, b, _) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(
        r.exits_of(a),
        1,
        "the stop of the position that ended is still listed"
    );
    assert_eq!(
        r.set(0, a, stop(1_050)).unwrap(),
        Err(EngineError::ExitInvalid),
        "a refused set releases nothing"
    );
    assert_eq!(r.exits_of(a), 1);

    r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!((r.exits_of(a), r.records()), (1, 1));
    assert_eq!(
        r.set(0, a, stop(940)).unwrap(),
        Err(EngineError::ExitLimit),
        "a live stop still counts"
    );
}

#[test]
fn a_heap_twice_the_ledger_never_refuses_a_pair_as_positions_end_and_open_again() {
    let mut r = Rig::new(1, 8, 48);
    let ledger_seats = r.w.seats.len() as u32;
    assert_eq!(
        TriggerHeap::open(&mut r.heap).unwrap().capacity(),
        2 * ledger_seats,
        "two entries a seat"
    );
    let traders = ledger_seats - 2;
    let seats: Vec<u32> = (0..traders).map(|_| r.funded(10_000)).collect();
    for round in 0..3 {
        for pair in seats.chunks(2) {
            let (long, short) = (pair[0], pair[1]);
            r.trade(0, long, short, MARK, LOTS);
            for (seat, take, stop_at) in [(long, 1_050, 950), (short, 950, 1_050)] {
                assert_eq!(
                    r.set_pair(0, seat, [take_profit(take), stop(stop_at)])
                        .unwrap()
                        .map(|_| ()),
                    Ok(()),
                    "seat {seat}, round {round}"
                );
            }
        }
        assert_eq!(
            r.records(),
            2 * traders,
            "two records a seat, round {round}"
        );
        for pair in seats.chunks(2) {
            r.trade(0, pair[1], pair[0], MARK, LOTS);
        }
    }
}

#[test]
fn an_expired_stop_is_released_by_a_reap_or_a_pass_without_an_order() {
    for by_pass in [false, true] {
        let (mut r, a, _, c) = long_on_one_market();
        let expiry = r.w.now + 5;
        let spec = ExitSpec {
            expiry,
            ..stop(950)
        };
        r.set(0, a, spec).unwrap().unwrap();
        r.w.now = expiry;
        r.set_mark(0, MARK);
        assert_eq!(r.reap(a, 32), 0, "not past its expiry yet");
        r.w.now = expiry + 1;
        if by_pass {
            crossed_with_bids(&mut r, c, 20);
            let (pass, fills) = r.fire(4);
            assert_eq!((pass.fired, pass.released), (0, 1));
            assert!(fills.is_empty());
        } else {
            r.set_mark(0, MARK);
            assert_eq!(r.reap(a, 32), 1);
        }
        assert_eq!((r.records(), r.exits_of(a)), (0, 0));
        assert_eq!(r.base(a, 0), LOTS as i64);
    }
}

#[test]
fn a_seat_that_lists_an_exit_is_neither_released_nor_closed_until_the_exit_is_gone() {
    let (mut r, a, b, _) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    let key = r.w.key(a);
    let trader = Trader {
        seat: a,
        owner: &key,
    };
    let collateral = r.w.seats[a as usize].collateral as u64;
    {
        let risks = risks_of(&r.w);
        let env = env_of(&r.w, &risks);
        let mut store = store(&mut r.rows, &mut r.pages, &mut r.undo);
        let mut ledger = ledger(&mut r.w.header, &mut r.w.seats);
        withdraw(
            &mut ledger,
            Some(&mut store),
            &env,
            trader,
            Asset::Collateral,
            collateral,
        )
        .unwrap();
    }
    r.w.custody_collateral -= i128::from(collateral);
    assert!(r.w.seats[a as usize].holds_nothing());
    let listing = r.listing(a);
    assert_eq!(listing, [true, false, false, false]);
    {
        let mut seats = ledger(&mut r.w.header, &mut r.w.seats);
        assert!(!release_if_empty_listing(&mut seats, a, Some(&listing)));
        assert!(
            !release_if_empty_listing(&mut seats, a, None),
            "lists it cannot see"
        );
        assert_eq!(
            close_seat_listing(&mut seats, trader, &listing),
            Err(EngineError::SeatNotEmpty)
        );
        assert!(seats.seats[a as usize].is_open());
    }

    assert_eq!(r.reap(a, 32), 1);
    let listing = r.listing(a);
    assert_eq!(listing, [false; SEAT_SLOTS]);
    let mut seats = ledger(&mut r.w.header, &mut r.w.seats);
    assert_eq!(close_seat_listing(&mut seats, trader, &listing), Ok(()));
    assert!(!seats.seats[a as usize].is_open());
}

#[test]
fn an_empty_seat_that_lists_no_exit_is_released_only_where_its_lists_are_seen() {
    let mut r = Rig::new(1, 8, HEAP_CAP);
    let a = r.open([42; 32]);
    let listing = r.listing(a);
    let mut seats = ledger(&mut r.w.header, &mut r.w.seats);
    assert!(!release_if_empty_listing(&mut seats, a, None));
    assert!(seats.seats[a as usize].is_open());
    assert!(release_if_empty_listing(&mut seats, a, Some(&listing)));
    assert!(!seats.seats[a as usize].is_open());
}

#[test]
fn a_take_profit_fires_only_once_the_mark_reaches_its_trigger_from_its_own_side() {
    let (mut r, a, _, c) = long_on_one_market();
    let handle = r.set(0, a, take_profit(1_050)).unwrap().unwrap();
    let record = r.record(a, handle);
    assert_eq!(record.exit_kind, EXIT_TAKE_PROFIT);
    assert_eq!(
        record.flags, RECORD_WHOLE,
        "a long's take profit fires above"
    );
    assert_eq!(record.region, HeapRegion::ExitAbove.number());
    assert_eq!(
        record.worst, 1_040,
        "25 bps under 1,050, rounded down onto the tick"
    );
    r.set_mark(0, 1_040);
    r.place(0, c, limit(Side::Bid, 1_040, 2 * LOTS)).unwrap();
    assert_eq!(r.fire(4).0, ExitPass::default(), "not reached yet");
    r.set_mark(0, 900);
    assert_eq!(
        r.fire(4).0,
        ExitPass::default(),
        "a fall never fires a long's take profit"
    );
    assert_eq!(r.base(a, 0), LOTS as i64);

    r.set_mark(0, 1_050);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, LOTS, 1));
    let fill = fills[0];
    assert_eq!(
        (fill.taker_seat, fill.taker_side, fill.price),
        (a, Side::Ask, 1_040)
    );
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.records(), 0);
}

#[test]
fn a_shorts_take_profit_fires_only_once_the_mark_falls_to_its_trigger() {
    let (mut r, a, b, c) = long_on_one_market();
    let handle = r.set(0, b, take_profit(950)).unwrap().unwrap();
    let record = r.record(b, handle);
    assert_eq!(record.flags, RECORD_WHOLE | RECORD_BELOW);
    assert_eq!(record.region, HeapRegion::ExitBelow.number());
    assert_eq!(
        record.worst, 960,
        "25 bps over 950, rounded up onto the tick"
    );
    r.set_mark(0, 960);
    r.place(0, c, limit(Side::Ask, 960, 2 * LOTS)).unwrap();
    assert_eq!(r.fire(4).0, ExitPass::default());
    r.set_mark(0, 1_100);
    assert_eq!(
        r.fire(4).0,
        ExitPass::default(),
        "a rise never fires a short's take profit"
    );

    r.set_mark(0, 950);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, LOTS, 1));
    let fill = fills[0];
    assert_eq!(
        (fill.taker_seat, fill.taker_side, fill.price),
        (b, Side::Bid, 960)
    );
    assert_eq!(r.base(b, 0), 0);
    assert_eq!(r.base(a, 0), LOTS as i64);
}

#[test]
fn a_take_profit_and_a_stop_loss_set_together_close_the_position_once_between_them() {
    let (mut r, a, _, c) = long_on_one_market();
    let [tp, sl] = r
        .set_pair(0, a, [take_profit(1_050), stop(950)])
        .unwrap()
        .unwrap();
    assert_eq!((r.records(), r.exits_of(a)), (2, 2));
    assert_eq!(r.lengths(), [1, 1, 0, 0, 0]);
    assert_eq!(
        r.record(a, sl).next,
        Some(tp),
        "the second spec heads the list"
    );
    assert_eq!(r.record(a, tp).next, None);

    crossed_with_bids(&mut r, c, 2 * LOTS);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.released),
        (1, LOTS, 2),
        "the take profit goes with the position its stop loss closed"
    );
    assert_eq!(fills.len(), 1);
    assert_eq!(r.base(a, 0), 0);

    r.set_mark(0, 1_050);
    r.place(0, c, limit(Side::Bid, 1_050, 2 * LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.placed, pass.released),
        (0, 0, 0),
        "nothing is left to fire"
    );
    assert!(fills.is_empty());
    assert_eq!(r.base(a, 0), 0, "never sold short");
    assert_eq!((r.records(), r.exits_of(a)), (0, 0));
}

#[test]
fn fixed_size_exits_on_one_position_never_close_more_than_it_across_passes_and_partial_fills() {
    let (mut r, a, _, c) = long_on_one_market();
    let [tp, _] = r
        .set_pair(0, a, [sized(take_profit(1_050), 6), sized(stop(950), 6)])
        .unwrap()
        .unwrap();
    r.set_mark(0, 1_050);
    r.place(0, c, limit(Side::Bid, 1_050, 4)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.retried), (1, 4, 1));
    assert_eq!(r.base(a, 0), 6);
    let record = r.record(a, tp);
    assert_eq!(
        (record.size, record.executed, record.region),
        (6, 4, HeapRegion::Retry.number())
    );

    crossed_with_bids(&mut r, c, 2 * LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.released),
        (1, 6, 2),
        "the stop loss closes its six, all that is left, and the take profit goes with them"
    );
    assert_eq!(r.base(a, 0), 0);

    r.later(RETRY, 1_050);
    r.place(0, c, limit(Side::Bid, 1_050, 2 * LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.placed, pass.released),
        (0, 0),
        "nothing is left of the take profit"
    );
    assert!(fills.is_empty());
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.base(c, 0), LOTS as i64, "ten lots closed of ten");
    assert_eq!(r.records(), 0);
}

#[test]
fn a_fixed_size_exit_larger_than_what_is_left_of_the_position_closes_only_the_position() {
    let (mut r, a, b, c) = long_on_one_market();
    let handle = r.set(0, a, sized(stop(950), 8)).unwrap().unwrap();
    assert_eq!(r.record(a, handle).flags, RECORD_BELOW, "not whole");
    r.trade(0, b, a, MARK, 6);
    assert_eq!(r.base(a, 0), 4);
    crossed_with_bids(&mut r, c, 2 * LOTS);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, 4, 1));
    assert_eq!(fills.len(), 1);
    assert_eq!(r.base(a, 0), 0, "never short");
    assert_eq!(r.records(), 0);
}

#[test]
fn a_fixed_size_exit_counts_what_it_closed_and_is_released_once_it_closed_its_size() {
    let (mut r, a, _, c) = long_on_one_market();
    let handle = r.set(0, a, sized(stop(950), 5)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, 3);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.retried), (1, 3, 1));
    assert_eq!(r.record(a, handle).executed, 3);
    assert_eq!(r.base(a, 0), 7);

    r.place(0, c, limit(Side::Bid, 940, 2 * LOTS)).unwrap();
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.released),
        (1, 2, 1),
        "what is left of five"
    );
    assert_eq!(r.base(a, 0), 5);
    assert_eq!((r.records(), r.exits_of(a)), (0, 0));

    r.later(RETRY, 900);
    assert_eq!(r.fire(4).0, ExitPass::default());
    assert_eq!(r.base(a, 0), 5);
}

#[test]
fn a_part_below_the_smallest_order_places_nothing_and_is_marked_unfillable_until_it_fills() {
    let (mut r, a, _, c) = long_on_one_market();
    let handle = r.set(0, a, sized(stop(950), 2)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, 1);
    r.w.markets[0].params.min_size = 3;
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.placed, pass.retried), (1, 0, 1));
    assert!(fills.is_empty());
    assert_eq!(r.base(a, 0), LOTS as i64);
    let record = r.record(a, handle);
    assert_eq!(record.flags, RECORD_BELOW | RECORD_UNFILLABLE);
    assert_eq!(record.region, HeapRegion::Retry.number());

    r.w.markets[0].params.min_size = 1;
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.retried), (1, 1, 1));
    let record = r.record(a, handle);
    assert_eq!(
        (record.flags, record.executed),
        (RECORD_BELOW, 1),
        "an accepted order clears the mark"
    );
}

#[test]
fn the_whole_position_is_never_below_the_smallest_order() {
    let (mut r, a, _, c) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, 2 * LOTS);
    r.w.markets[0].params.min_size = 2 * LOTS;
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.released), (1, LOTS, 1));
    assert_eq!(r.base(a, 0), 0);
}

/// Seat `x`, long `LOTS` from `counterparty` with only `1_300` of collateral and an ask
/// of 15 lots resting at 1,040, sets a whole stop loss at `trigger`: once its long is
/// closed the ask would stand alone without the margin for it, so its close is refused.
fn blocked_stop(r: &mut Rig, counterparty: u32, trigger: u64) -> (u32, ExitHandle) {
    let x = r.funded(1_300);
    r.trade(0, x, counterparty, MARK, LOTS);
    r.place(0, x, limit(Side::Ask, 1_040, 15)).unwrap();
    (x, r.set(0, x, stop(trigger)).unwrap().unwrap())
}

#[test]
fn a_close_refused_for_margin_is_marked_blocked() {
    let (mut r, _, b, _) = long_on_one_market();
    let (x, handle) = blocked_stop(&mut r, b, 950);
    r.set_mark(0, 900);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.placed, pass.retried), (1, 0, 1));
    assert_eq!(r.base(x, 0), LOTS as i64);
    let record = r.record(x, handle);
    assert_eq!(record.flags, RECORD_WHOLE | RECORD_BELOW | RECORD_BLOCKED);
    assert_eq!(record.region, HeapRegion::Retry.number());
}

#[test]
fn marked_records_take_at_most_half_a_pass_while_other_traders_stops_are_due() {
    let mut r = Rig::new(1, 8, HEAP_CAP);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    let mut marked = Vec::new();
    for _ in 0..2 {
        let u = r.funded(10_000);
        r.trade(0, u, b, MARK, LOTS);
        marked.push((u, r.set(0, u, sized(stop(990), 2)).unwrap().unwrap()));
        marked.push(blocked_stop(&mut r, b, 990));
    }
    let mut fresh = Vec::new();
    for _ in 0..3 {
        let v = r.funded(10_000);
        r.trade(0, v, b, MARK, LOTS);
        r.set(0, v, stop(980)).unwrap().unwrap();
        fresh.push(v);
    }
    r.w.markets[0].params.min_size = 3;
    r.set_mark(0, 985);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.placed, pass.retried), (4, 0, 4));
    assert_eq!(r.lengths(), [0, 3, 0, 0, 4]);
    let flags: Vec<u8> = marked
        .iter()
        .map(|(seat, handle)| r.record(*seat, *handle).flags & (RECORD_UNFILLABLE | RECORD_BLOCKED))
        .collect();
    assert_eq!(
        flags,
        [
            RECORD_UNFILLABLE,
            RECORD_BLOCKED,
            RECORD_UNFILLABLE,
            RECORD_BLOCKED
        ]
    );

    r.later(RETRY, 975);
    r.place(0, c, limit(Side::Bid, 970, 3 * LOTS)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots, pass.retried),
        (4, 2 * LOTS, 2)
    );
    let flat = |r: &Rig| fresh.iter().filter(|v| r.base(**v, 0) == 0).count();
    assert_eq!(flat(&r), 2, "two of the four fires go to the fresh stops");

    let (pass, _) = r.fire(4);
    assert_eq!(pass.filled_lots, LOTS);
    assert_eq!(flat(&r), 3, "the last fresh stop fires in the next pass");
    for (seat, _) in &marked {
        assert_eq!(r.base(*seat, 0), LOTS as i64);
    }
}

#[test]
fn a_take_profit_and_a_stop_loss_on_the_wrong_sides_of_each_other_are_refused() {
    let (mut r, a, b, _) = long_on_one_market();
    let d = r.funded(10_000);
    r.trade(0, d, b, MARK, LOTS);
    r.set(0, a, stop(990)).unwrap().unwrap();
    r.set(0, b, stop(1_010)).unwrap().unwrap();
    r.set(0, d, take_profit(1_010)).unwrap().unwrap();
    let crossed = Err(EngineError::ExitInvalid);

    r.set_mark(0, 980);
    for (trigger, why) in [(990, "at the long's stop loss"), (985, "under it")] {
        assert_eq!(r.set(0, a, take_profit(trigger)).unwrap(), crossed, "{why}");
    }
    r.set(0, a, take_profit(1_000)).unwrap().unwrap();

    r.set_mark(0, 1_020);
    for (trigger, why) in [(1_010, "at the short's stop loss"), (1_015, "over it")] {
        assert_eq!(r.set(0, b, take_profit(trigger)).unwrap(), crossed, "{why}");
    }
    r.set(0, b, take_profit(1_000)).unwrap().unwrap();
    for (trigger, why) in [(1_010, "at the long's take profit"), (1_015, "over it")] {
        assert_eq!(r.set(0, d, stop(trigger)).unwrap(), crossed, "{why}");
    }
    r.set(0, d, stop(1_000)).unwrap().unwrap();
    assert_eq!(r.records(), 6);
}

#[test]
fn two_specs_in_one_call_pass_no_limit_two_calls_would_not() {
    let (mut r, a, _, _) = long_on_one_market();
    for pair in [
        [stop(950), stop(940)],
        [take_profit(1_050), take_profit(1_060)],
    ] {
        assert_eq!(r.set_pair(0, a, pair).unwrap(), Err(EngineError::ExitLimit));
    }
    r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.set_pair(0, a, [take_profit(1_050), stop(940)]).unwrap(),
        Err(EngineError::ExitLimit),
        "the stop loss already set counts"
    );
    assert_eq!((r.records(), r.exits_of(a)), (1, 1), "all or none");
    r.set(0, a, take_profit(1_050)).unwrap().unwrap();
    assert_eq!((r.records(), r.exits_of(a)), (2, 2));
}

#[test]
fn a_pair_without_room_for_both_on_the_page_or_in_the_heap_is_refused_whole() {
    for (page_slots, heap_cap, refusal) in [
        (8, 1, EngineError::HeapFull),
        (1, HEAP_CAP, EngineError::PoolFull),
    ] {
        let mut r = Rig::new(1, page_slots, heap_cap);
        let a = r.funded(10_000);
        let b = r.funded(10_000);
        r.trade(0, a, b, MARK, LOTS);
        assert_eq!(
            r.set_pair(0, a, [take_profit(1_050), stop(950)]).unwrap(),
            Err(refusal)
        );
        assert_eq!((r.records(), r.exits_of(a)), (0, 0));
        r.set(0, a, stop(950)).unwrap().unwrap();
    }
}

/// Seat 2 long `LOTS` on markets 1 to 4, which take its inline slots, and then on market
/// 0, which so goes to the pool, all from seat 3; and seat 4, the bidder.
fn long_in_the_pool() -> (Rig, u32, u32, u32) {
    let mut r = Rig::new(6, 8, HEAP_CAP);
    let a = r.funded(100_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    for m in [1, 2, 3, 4, 0] {
        r.trade(m, a, b, MARK, LOTS);
    }
    assert_eq!(
        r.w.seats[a as usize].slot_index(0),
        None,
        "market 0 is in the pool"
    );
    assert_eq!(r.base(a, 0), LOTS as i64);
    assert_eq!(r.pooled(a), (1, 1));
    (r, a, b, c)
}

fn generation_of(body: &[u8; POOL_BODY_SIZE]) -> u32 {
    u32::from_le_bytes(
        body[BODY_GENERATION..BODY_GENERATION + 4]
            .try_into()
            .unwrap(),
    )
}

#[test]
fn an_exit_on_a_position_in_the_pool_is_listed_on_its_body_and_fires_as_an_inline_one_does() {
    let (mut r, a, _, c) = long_in_the_pool();
    let seat = r.w.seats[a as usize];
    let page = r.page_header(a);
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(r.w.seats[a as usize], seat, "no seat byte changes");
    let body = r.pool_bodies(a)[0];
    assert_eq!(
        list_at(&body, BODY_EXIT_HEAD, BODY_EXIT_COUNT),
        (Some(handle), 1)
    );
    assert_eq!(r.record(a, handle).economic_gen, generation_of(&body));
    assert_eq!(r.page_header(a).live_exit, page.live_exit + 1);
    assert_eq!(r.records(), 1);

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (1, 1));
    assert_eq!(fills.iter().map(|fill| fill.size).sum::<u64>(), LOTS);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.records(), 0);
    assert_eq!(
        r.pooled(a),
        (0, 0),
        "the body goes back once its record has"
    );
    let after = r.page_header(a);
    assert_eq!(
        (after.live_position, after.live_exit),
        (page.live_position - 1, page.live_exit)
    );
    for m in 1..5 {
        assert_eq!(r.base(a, m), LOTS as i64);
    }
}

#[test]
fn a_take_profit_and_a_stop_loss_on_a_position_in_the_pool_close_it_once_between_them() {
    let (mut r, a, _, c) = long_in_the_pool();
    r.set_pair(0, a, [sized(take_profit(1_050), 4), stop(950)])
        .unwrap()
        .unwrap();
    assert_eq!(r.exits_of(a), 2);

    r.set_mark(0, 1_060);
    r.place(0, c, limit(Side::Bid, 1_060, 4)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (1, 1));
    assert_eq!(fills.iter().map(|fill| fill.size).sum::<u64>(), 4);
    assert_eq!(r.base(a, 0), LOTS as i64 - 4);

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (1, 1));
    assert_eq!(fills.iter().map(|fill| fill.size).sum::<u64>(), LOTS - 4);
    assert_eq!(r.base(a, 0), 0, "closed, never turned short");
    assert_eq!((r.records(), r.pooled(a)), (0, (0, 0)));
}

#[test]
fn a_fixed_size_exit_on_a_position_in_the_pool_closes_no_more_than_the_position() {
    let (mut r, a, b, c) = long_in_the_pool();
    r.set(0, a, sized(stop(950), 8)).unwrap().unwrap();
    r.trade(0, b, a, MARK, 7);
    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!(pass.released, 1);
    assert_eq!(fills.iter().map(|fill| fill.size).sum::<u64>(), 3);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.pooled(a), (0, 0));
}

#[test]
fn a_pool_slot_that_still_lists_an_exit_is_kept_and_a_position_opened_in_it_again_never_inherits_the_exit(
) {
    let (mut r, a, b, c) = long_in_the_pool();
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    let generation = generation_of(&r.pool_bodies(a)[0]);
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(
        r.pooled(a),
        (1, 1),
        "flat, and kept while it lists the exit"
    );
    assert_eq!(r.exits_of(a), 1);

    r.trade(5, a, b, MARK, LOTS);
    assert_eq!(r.pooled(a), (2, 2), "market 5 takes another slot");
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(r.pooled(a), (2, 2), "market 0 opens again in its own slot");
    assert_eq!(generation_of(&r.pool_bodies(a)[0]), generation + 1);

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.placed, pass.released),
        (0, 1),
        "stale: its position ended"
    );
    assert!(fills.is_empty());
    assert_eq!((r.base(a, 0), r.base(a, 5)), (LOTS as i64, LOTS as i64));
    assert_eq!(
        r.cancel(0, a, handle).unwrap(),
        Err(EngineError::ExitNotFound)
    );
    assert_eq!(r.pooled(a), (2, 2));
}

#[test]
fn an_exit_whose_pool_slot_was_given_back_and_taken_again_never_fires() {
    let (mut r, a, b, c) = long_in_the_pool();
    let d = loop {
        let seat = r.funded(COUNTERPARTY);
        if home_page(seat) == home_page(a) {
            break seat;
        }
    };
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    let body = r.wide(a).overflow.handles[0];
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.reap(a, 32), 1);
    assert_eq!(
        r.pooled(a),
        (0, 0),
        "the reap gave the body back with its last record"
    );

    for m in [1, 2, 3, 4, 0] {
        r.trade(m, d, b, MARK, LOTS);
    }
    let taken = r.wide(d).overflow.handles[0];
    assert_eq!(
        (taken.index, taken.generation),
        (body.index, body.generation + 1),
        "another seat holds market 0 in the slot"
    );
    r.trade(5, a, b, MARK, LOTS);
    assert_eq!(r.pooled(a), (1, 1));

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!(pass, ExitPass::default());
    assert!(fills.is_empty());
    assert_eq!((r.base(a, 5), r.base(d, 0)), (LOTS as i64, LOTS as i64));
    assert_eq!(
        r.cancel(0, a, handle).unwrap(),
        Err(EngineError::ExitNotFound)
    );
}

#[test]
fn the_owner_cancels_and_anyone_reaps_an_exit_on_a_position_in_the_pool() {
    let (mut r, a, b, _) = long_in_the_pool();
    let page = r.page_header(a);
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    r.cancel(0, a, handle).unwrap().unwrap();
    assert_eq!(r.exits_of(a), 0);
    let after = r.page_header(a);
    assert_eq!(
        (after.live_position, after.live_exit),
        (page.live_position, page.live_exit)
    );
    assert_eq!(r.pooled(a), (1, 1), "its position is still open");

    let handle = r.set(0, a, take_profit(1_050)).unwrap().unwrap();
    assert_eq!(r.reap(a, 32), 0, "it still protects the position");
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.pooled(a), (1, 1));
    let version = r.w.seats[a as usize].version;
    assert_eq!(r.reap(a, 32), 1);
    assert_eq!(r.pooled(a), (0, 0));
    assert_eq!(
        r.w.seats[a as usize].version,
        version + 1,
        "its count of pool positions changed"
    );
    let after = r.page_header(a);
    assert_eq!(
        (after.live_position, after.live_exit),
        (page.live_position - 1, page.live_exit)
    );
    assert_eq!(
        r.cancel(0, a, handle).unwrap(),
        Err(EngineError::ExitNotFound)
    );
}

#[test]
fn a_pair_refused_for_room_keeps_the_release_of_the_owners_expired_stop() {
    let mut r = Rig::new(1, 8, 2);
    let a = r.funded(10_000);
    let b = r.funded(10_000);
    r.trade(0, a, b, MARK, LOTS);
    let expiry = r.w.now + 5;
    r.set(
        0,
        a,
        ExitSpec {
            expiry,
            ..stop(950)
        },
    )
    .unwrap()
    .unwrap();
    r.set(0, b, stop(1_050)).unwrap().unwrap();
    assert_eq!(r.records(), 2, "the heap is full");
    r.w.now = expiry + 1;
    r.set_mark(0, MARK);
    assert_eq!(
        r.set_pair(0, a, [take_profit(1_050), stop(950)]).unwrap(),
        Err(EngineError::HeapFull)
    );
    assert_eq!(
        (r.exits_of(a), r.exits_of(b), r.records()),
        (0, 1, 1),
        "a's expired stop is gone, b's live one stays"
    );
}

#[test]
fn an_order_that_fails_for_the_call_and_not_the_record_fails_the_pass() {
    let calls = [
        (
            "a step limit beyond the engine's",
            Call {
                max_steps: MAX_FILLS as u32 + 1,
                ..Call::default()
            },
            EngineError::StepLimitTooLarge,
        ),
        (
            "a journal too short for the order",
            Call {
                journal: Some(4),
                ..Call::default()
            },
            EngineError::JournalFull,
        ),
        (
            "the risk row of another market of the owner left out",
            Call {
                without_market: Some(1),
                ..Call::default()
            },
            EngineError::MarketDataMissing,
        ),
    ];
    for (why, call, error) in calls {
        let (mut r, a, b, c) = long_on_one_market();
        r.trade(1, a, b, MARK, 1);
        r.set(0, a, stop(950)).unwrap().unwrap();
        crossed_with_bids(&mut r, c, LOTS);
        let mut fills = Vec::new();
        assert_eq!(r.fire_as(4, call, &mut fills), Err(error), "{why}");
    }
}

#[test]
fn an_error_as_the_fired_order_is_concluded_fails_the_pass() {
    for pooled in [false, true] {
        let (mut r, a, _, c) = long_held(pooled);
        r.set(0, a, stop(950)).unwrap().unwrap();
        crossed_with_bids(&mut r, c, LOTS);
        r.w.seats[a as usize].version = u64::MAX;
        let mut fills = Vec::new();
        assert_eq!(
            r.fire_as(4, Call::default(), &mut fills),
            Err(EngineError::MathOverflow),
            "the owner's seat version cannot move once the order is planned, pooled {pooled}"
        );
    }
}

#[test]
fn an_order_refused_for_a_reason_that_may_pass_is_retried_with_no_mark_and_fires_once_it_has() {
    let (mut r, a, b, c) = long_on_one_market();
    r.trade(1, a, b, MARK, 1);
    let handle = r.set(0, a, stop(950)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, LOTS);
    r.w.markets[1].params.oracle_health = ORACLE_DISLOCATED;
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.fired, pass.placed, pass.retried), (1, 0, 1));
    assert!(fills.is_empty());
    let record = r.record(a, handle);
    assert_eq!(
        (record.flags, record.region),
        (RECORD_WHOLE | RECORD_BELOW, HeapRegion::Retry.number()),
        "another market of the owner is dislocated: retried, with no mark"
    );

    r.w.markets[1].params.oracle_health = ORACLE_HEALTHY;
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.placed, pass.filled_lots, pass.released), (1, LOTS, 1));
    assert_eq!(r.base(a, 0), 0);
}

#[test]
fn passes_of_one_step_serve_retried_and_fresh_stops_in_turn_in_either_window() {
    for parity in [0, 1] {
        let mut r = Rig::new(1, 8, HEAP_CAP);
        let b = r.funded(COUNTERPARTY);
        let c = r.funded(COUNTERPARTY);
        for _ in 0..4 {
            let x = r.funded(10_000);
            unfillable_stop(&mut r, x, b);
        }
        r.set_mark(0, 985);
        assert_eq!(r.fire(4).0.retried, 4);
        let fresh: Vec<u32> = (0..2)
            .map(|_| {
                let v = r.funded(10_000);
                r.trade(0, v, b, MARK, LOTS);
                r.set(0, v, stop(980)).unwrap().unwrap();
                v
            })
            .collect();
        let mut wait = RETRY;
        while (r.w.now + wait) / RETRY % 2 != parity {
            wait += 1;
        }
        r.later(wait, 975);
        r.place(0, c, limit(Side::Bid, 970, 2 * LOTS)).unwrap();
        let filled: Vec<u64> = (0..4).map(|_| r.fire(1).0.filled_lots).collect();
        assert_eq!(
            filled,
            [0, LOTS, 0, LOTS],
            "a retried stop, a fresh one, and again, in window parity {parity}"
        );
        assert!(fresh.iter().all(|v| r.base(*v, 0) == 0));
    }
}

/// The step limit the program gives a pass, as it gives the current layout's.
const PROGRAM_STEPS: u32 = 16;
const FIRED_SKIPS: usize = FIRED_ORDER_SKIPS;
const FIRED_STEPS: usize = FIRED_ORDER_STEPS as usize;

/// Seat `a` long `lots` on market 0 from the seat `short`, with a whole stop at 950 and
/// the mark at 940 below it; ahead in the book `flat` one-lot bids at 950 from seats that
/// hold nothing on the market, which a fill could only grow, and behind them `behind`
/// one-lot bids of `short` at 940, which every fill shrinks.
fn walled_stop(lots: u64, flat: usize, behind: usize) -> (Rig, u32, u32) {
    let mut r = Rig::with_book(1, 64, HEAP_CAP, 128);
    r.w.markets[0].params.max_open_orders = MAX_OPEN_ORDERS as u16;
    let a = r.funded(10_000);
    let short = r.funded(COUNTERPARTY);
    r.trade(0, a, short, MARK, lots);
    r.set(0, a, stop(950)).unwrap().unwrap();
    let walls: Vec<u32> = (0..flat.div_ceil(MAX_OPEN_ORDERS))
        .map(|_| r.funded(COUNTERPARTY))
        .collect();
    for bid in 0..flat {
        r.place(0, walls[bid / MAX_OPEN_ORDERS], limit(Side::Bid, 950, 1))
            .unwrap();
    }
    for _ in 0..behind {
        r.place(0, short, limit(Side::Bid, 940, 1)).unwrap();
    }
    r.set_mark(0, 940);
    (r, a, short)
}

#[test]
fn a_fired_order_under_a_stop_walks_past_its_own_budget_of_bids_and_no_further() {
    let stopped = Call {
        max_steps: PROGRAM_STEPS,
        trading: Trading::Stopped,
        ..Call::default()
    };
    for (flat, fills) in [(FIRED_SKIPS, true), (FIRED_SKIPS + 1, false)] {
        let (mut r, a, short) = walled_stop(LOTS, flat, 1);
        let mut made = Vec::new();
        let pass = r.fire_as(1, stopped, &mut made).unwrap();
        r.check();
        let filled = u64::from(fills);
        assert_eq!(
            (pass.placed, pass.filled_lots, made.len() as u64),
            (1, filled, filled),
            "{flat} bids ahead"
        );
        assert_eq!(r.base(a, 0), (LOTS - filled) as i64);
        assert_eq!(r.base(short, 0), -((LOTS - filled) as i64));
        assert_eq!(
            (r.exits_of(a), r.lengths()),
            (1, [0, 0, 0, 0, 1]),
            "a stop that stopped on its budget is retried, {flat} bids ahead"
        );
    }

    let (mut r, a, _) = walled_stop(LOTS, FIRED_SKIPS + 1, 1);
    let sold = r
        .place_under(
            0,
            a,
            reduce_only(ioc(Side::Ask, 940, LOTS)),
            Trading::Stopped,
        )
        .unwrap();
    assert_eq!(
        sold.filled, 1,
        "the owner's own order walks its larger budget past the same bids"
    );
}

#[test]
fn a_fired_order_fills_at_most_its_own_step_budget_and_its_record_is_retried() {
    let lots = 2 * FIRED_STEPS as u64;
    let (mut r, a, _) = walled_stop(lots, 0, lots as usize);
    let mut made = Vec::new();
    let call = Call {
        max_steps: PROGRAM_STEPS,
        ..Call::default()
    };
    let pass = r.fire_as(1, call, &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.placed, pass.filled_lots, made.len()),
        (1, FIRED_STEPS as u64, FIRED_STEPS)
    );
    assert_eq!(r.base(a, 0), (lots - FIRED_STEPS as u64) as i64);
    assert_eq!((r.exits_of(a), r.lengths()), (1, [0, 0, 0, 0, 1]));

    r.later(RETRY, 940);
    made.clear();
    let again = r.fire_as(1, call, &mut made).unwrap();
    r.check();
    assert_eq!(
        (again.filled_lots, made.len()),
        (FIRED_STEPS as u64, FIRED_STEPS),
        "the rest at its retry"
    );
    assert_eq!((r.base(a, 0), r.exits_of(a), r.records()), (0, 0, 0));
}

#[test]
fn a_fixed_size_below_the_smallest_order_is_refused_unless_it_is_the_whole_position() {
    let (mut r, a, b, c) = long_on_one_market();
    r.w.markets[0].params.min_size = 3;
    assert_eq!(
        r.set(0, a, sized(stop(950), 2)).unwrap(),
        Err(EngineError::ExitInvalid)
    );
    assert_eq!(r.records(), 0);
    r.trade(0, b, a, MARK, LOTS - 2);
    assert_eq!(r.base(a, 0), 2);
    let handle = r.set(0, a, sized(stop(950), 2)).unwrap().unwrap();
    assert_eq!(
        r.record(a, handle).size,
        2,
        "the whole position, below the smallest order"
    );
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.filled_lots, pass.released), (2, 1));
    assert_eq!(r.base(a, 0), 0);
}

#[test]
fn a_fixed_size_left_below_the_smallest_order_by_a_partial_fill_places_nothing_until_it_is_the_whole_position(
) {
    let (mut r, a, _, c) = long_on_one_market();
    r.w.markets[0].params.min_size = 3;
    let handle = r.set(0, a, sized(stop(950), 5)).unwrap().unwrap();
    crossed_with_bids(&mut r, c, 3);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.filled_lots, pass.retried), (3, 1));
    let record = r.record(a, handle);
    assert_eq!((record.executed, record.flags), (3, RECORD_BELOW));

    r.place(0, c, limit(Side::Bid, 940, 2 * LOTS)).unwrap();
    r.later(RETRY, 940);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.placed, pass.retried),
        (1, 0, 1),
        "two lots left, below the smallest order of three"
    );
    assert!(fills.is_empty());
    assert_eq!(r.record(a, handle).flags, RECORD_BELOW | RECORD_UNFILLABLE);
    assert_eq!(r.base(a, 0), 7);

    r.place(0, a, ioc(Side::Ask, 940, 5)).unwrap();
    assert_eq!(r.base(a, 0), 2);
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.placed, pass.filled_lots, pass.released),
        (1, 2, 1),
        "the two left of five are now the whole position"
    );
    assert_eq!(r.base(a, 0), 0);
}

/// Seat 2 long `LOTS` on market 0, held inline or, when `pooled`, in the pool; its
/// counterparty; and the bidder.
fn long_held(pooled: bool) -> (Rig, u32, u32, u32) {
    if pooled {
        long_in_the_pool()
    } else {
        long_on_one_market()
    }
}

#[test]
fn a_stop_loss_that_closes_its_position_takes_the_take_profit_with_it_in_the_same_pass() {
    for pooled in [false, true] {
        let (mut r, a, _, c) = long_held(pooled);
        r.set_pair(0, a, [take_profit(1_050), stop(950)])
            .unwrap()
            .unwrap();
        crossed_with_bids(&mut r, c, LOTS);
        let (pass, _) = r.fire(4);
        assert_eq!(
            (pass.fired, pass.filled_lots, pass.released),
            (1, LOTS, 2),
            "pooled {pooled}"
        );
        assert_eq!((r.records(), r.exits_of(a), r.base(a, 0)), (0, 0, 0));
        if pooled {
            assert_eq!(
                r.pooled(a),
                (0, 0),
                "the slot went back with the last record"
            );
        }
    }
}

#[test]
fn a_full_close_by_an_ordinary_order_kills_both_exits_and_one_pass_releases_both() {
    for pooled in [false, true] {
        let (mut r, a, b, c) = long_held(pooled);
        r.set_pair(0, a, [take_profit(1_050), stop(950)])
            .unwrap()
            .unwrap();
        r.trade(0, b, a, MARK, LOTS);
        assert_eq!(r.base(a, 0), 0);
        assert_eq!(
            r.exits_of(a),
            2,
            "an order names no heap: both stay listed, and dead"
        );
        crossed_with_bids(&mut r, c, 2 * LOTS);
        let (pass, fills) = r.fire(4);
        assert_eq!(
            (pass.fired, pass.placed, pass.released),
            (0, 0, 2),
            "pooled {pooled}"
        );
        assert!(fills.is_empty());
        assert_eq!((r.records(), r.exits_of(a), r.base(a, 0)), (0, 0, 0));
        if pooled {
            assert_eq!(r.pooled(a), (0, 0));
        }
    }
}

#[test]
fn a_flip_kills_both_exits_and_neither_fires_on_the_new_side() {
    for pooled in [false, true] {
        let (mut r, a, b, c) = long_held(pooled);
        r.set_pair(0, a, [take_profit(1_050), stop(950)])
            .unwrap()
            .unwrap();
        r.trade(0, b, a, MARK, 2 * LOTS);
        assert_eq!(r.base(a, 0), -(LOTS as i64));
        r.set_mark(0, 1_060);
        r.place(0, c, limit(Side::Ask, 1_060, 2 * LOTS)).unwrap();
        let (pass, fills) = r.fire(4);
        assert_eq!((pass.placed, pass.released), (0, 2), "pooled {pooled}");
        assert!(fills.is_empty());
        assert_eq!(r.base(a, 0), -(LOTS as i64), "the short stands");
        assert_eq!((r.records(), r.exits_of(a)), (0, 0));
    }
}

#[test]
fn a_partial_reduce_keeps_a_whole_exit_and_a_fixed_one_closes_no_more_than_is_left() {
    for pooled in [false, true] {
        for stop_first in [true, false] {
            let (mut r, a, b, c) = long_held(pooled);
            r.set_pair(0, a, [sized(take_profit(1_050), 8), stop(950)])
                .unwrap()
                .unwrap();
            r.trade(0, b, a, MARK, 6);
            assert_eq!((r.base(a, 0), r.exits_of(a)), (4, 2));
            if stop_first {
                crossed_with_bids(&mut r, c, 2 * LOTS);
            } else {
                r.set_mark(0, 1_050);
                r.place(0, c, limit(Side::Bid, 1_050, 2 * LOTS)).unwrap();
            }
            let (pass, fills) = r.fire(4);
            let closed: u64 = fills.iter().map(|fill| fill.size).sum();
            assert_eq!(
                (pass.placed, closed, pass.released),
                (1, 4, 2),
                "pooled {pooled}, stop first {stop_first}"
            );
            assert_eq!((r.base(a, 0), r.records()), (0, 0), "never short");
        }
    }
}

/// Seat a long `LOTS` on market 0 with too little collateral to stand the mark at 800,
/// and, when `pooled`, one lot on each of markets 1 to 4 first, which puts market 0 in
/// the pool, from its counterparty; and a liquidator.
fn liquidatable(pooled: bool) -> (Rig, u32, u32) {
    let mut r = Rig::new(5, 8, HEAP_CAP);
    let a = r.funded(1_500);
    let b = r.funded(COUNTERPARTY);
    let l = r.funded(COUNTERPARTY);
    if pooled {
        for m in 1..5 {
            r.trade(m, a, b, MARK, 1);
        }
    }
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(r.w.seats[a as usize].slot_index(0).is_none(), pooled);
    (r, a, l)
}

#[test]
fn a_takeover_leaves_the_old_owners_exits_dead_never_firing_on_the_liquidators_lots_and_frees_the_slot(
) {
    for pooled in [false, true] {
        let (mut r, a, l) = liquidatable(pooled);
        r.set_pair(0, a, [take_profit(1_050), stop(950)])
            .unwrap()
            .unwrap();
        r.set_mark(0, 800);
        let taken = r.liquidate(0, l, a);
        assert_eq!(
            (taken.status, taken.liquidated),
            (LiquidationStatus::Liquidated, LOTS),
            "not refused for the exits, pooled {pooled}"
        );
        assert_eq!((r.base(a, 0), r.base(l, 0)), (0, LOTS as i64));
        assert_eq!(
            (r.exits_of(a), r.exits_of(l)),
            (2, 0),
            "a liquidation names no heap: the old owner's stay listed, dead, and the liquidator inherits none"
        );
        if pooled {
            assert_eq!(
                r.pooled(a),
                (1, 1),
                "the flat body is kept while it lists them"
            );
        }
        let (pass, fills) = r.fire(4);
        assert_eq!((pass.placed, pass.released), (0, 2), "pooled {pooled}");
        assert!(fills.is_empty());
        assert_eq!(
            r.base(l, 0),
            LOTS as i64,
            "the old owner's stop never sells the liquidator's lots"
        );
        assert_eq!((r.records(), r.exits_of(a)), (0, 0));
        if pooled {
            assert_eq!(r.pooled(a), (0, 0), "its pool slot went back");
        } else {
            assert_eq!(
                r.listing(a),
                [false; SEAT_SLOTS],
                "its slot lists nothing and may take another market"
            );
        }
    }
}

/// An exit of one kind for a property step: which kind, its lots (0 for the whole
/// position, else a fixed size that may be more than the position holds) and how many
/// ticks from the mark its trigger is.
#[derive(Clone, Copy, Debug)]
struct Planned {
    take_profit: bool,
    size: u32,
    away: u64,
}

impl Planned {
    fn spec(self, mark: u64, long: bool) -> ExitSpec {
        let fires_below = self.take_profit != long;
        let trigger = if fires_below {
            mark - self.away * 10
        } else {
            mark + self.away * 10
        };
        let spec = if self.take_profit {
            take_profit(trigger)
        } else {
            stop(trigger)
        };
        if self.size == 0 {
            spec
        } else {
            sized(spec, self.size)
        }
    }

    fn kind(self) -> usize {
        usize::from(!self.take_profit)
    }
}

fn planned() -> impl Strategy<Value = Planned> {
    (any::<bool>(), 0..13u32, 1..20u64).prop_map(|(take_profit, size, away)| Planned {
        take_profit,
        size,
        away,
    })
}

#[derive(Clone, Debug)]
enum Step {
    Exit {
        seat: usize,
        exit: Planned,
    },
    Pair {
        seat: usize,
        first: Planned,
        second: Planned,
    },
    Cancel {
        seat: usize,
        kind: usize,
    },
    Reap {
        seat: usize,
    },
    Mark(u64),
    Bids(u64),
    Asks(u64),
    Trade {
        seat: usize,
        buy: bool,
        lots: u64,
    },
    Fire(usize),
    Wait,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (0..3usize, planned()).prop_map(|(seat, exit)| Step::Exit { seat, exit }),
        (0..3usize, planned(), planned()).prop_map(|(seat, first, second)| Step::Pair {
            seat,
            first,
            second
        }),
        (0..3usize, 0..2usize).prop_map(|(seat, kind)| Step::Cancel { seat, kind }),
        (0..3usize).prop_map(|seat| Step::Reap { seat }),
        (90..110u64).prop_map(Step::Mark),
        (1..30u64).prop_map(Step::Bids),
        (1..30u64).prop_map(Step::Asks),
        (0..3usize, any::<bool>(), 1..15u64).prop_map(|(seat, buy, lots)| Step::Trade {
            seat,
            buy,
            lots
        }),
        (1..=MAX_FIRES_PER_PASS).prop_map(Step::Fire),
        Just(Step::Wait),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Take profits and stop losses, on whole positions and fixed sizes, set alone or in
    /// pairs, on a position held inline and on positions held in the pool. After every
    /// step the heap passes its own audit, every record on a list is armed where it says,
    /// and every page counts its live exits; a list holds at most `EXITS_PER_POSITION`
    /// records, and no fixed-size record has closed its size and stayed listed; a seat
    /// counts exactly the pool positions its row chains; no pass ever grows a trader's
    /// position or turns it to the other side, nor closes more lots of it than it held;
    /// and a handle once cancelled or released is never found again.
    #[test]
    fn the_heap_and_the_records_agree_and_no_pass_grows_or_flips_a_position(
        steps in proptest::collection::vec(step(), 1..40),
    ) {
        let mut r = Rig::new(5, 8, HEAP_CAP);
        let traders: Vec<u32> = (0..3).map(|_| r.funded(1_000_000)).collect();
        let mut handles: Vec<[Option<ExitHandle>; 2]> = vec![[None; 2]; traders.len()];
        let mut gone: Vec<(u32, ExitHandle)> = Vec::new();
        let maker = r.funded(COUNTERPARTY);
        for (at, trader) in traders.iter().enumerate() {
            if at > 0 {
                for m in 1..5 {
                    r.trade(m, *trader, maker, MARK, LOTS);
                }
            }
            if at % 2 == 0 {
                r.trade(0, *trader, maker, MARK, LOTS);
            } else {
                r.trade(0, maker, *trader, MARK, LOTS);
            }
        }
        for trader in &traders[1..] {
            prop_assert_eq!(r.pooled(*trader), (1, 1), "market 0 is in the pool");
        }
        for step in steps {
            match step {
                Step::Exit { seat, exit } => {
                    let trader = traders[seat];
                    let mark = r.mark(0).unwrap();
                    let long = r.base(trader, 0) > 0;
                    if let Ok(handle) = r.set(0, trader, exit.spec(mark, long)).unwrap() {
                        handles[seat][exit.kind()] = Some(handle);
                    }
                }
                Step::Pair { seat, first, second } => {
                    let trader = traders[seat];
                    let mark = r.mark(0).unwrap();
                    let long = r.base(trader, 0) > 0;
                    let specs = [first.spec(mark, long), second.spec(mark, long)];
                    let set = r.set_pair(0, trader, specs).unwrap();
                    if first.kind() == second.kind() {
                        prop_assert!(set.is_err(), "two of one kind in one call");
                    }
                    if let Ok([one, two]) = set {
                        handles[seat][first.kind()] = Some(one);
                        handles[seat][second.kind()] = Some(two);
                    }
                }
                Step::Cancel { seat, kind } => {
                    let trader = traders[seat];
                    if let Some(handle) = handles[seat][kind].take() {
                        let cancelled = r.cancel(0, trader, handle).unwrap();
                        prop_assert!(
                            cancelled.is_ok() || cancelled == Err(EngineError::ExitNotFound)
                        );
                        gone.push((trader, handle));
                    }
                }
                Step::Reap { seat } => {
                    let _ = r.reap(traders[seat], 32);
                }
                Step::Mark(tens) => r.set_mark(0, tens * 10),
                Step::Bids(lots) => {
                    let price = r.mark(0).unwrap();
                    let _ = r.place(0, maker, limit(Side::Bid, price, lots));
                }
                Step::Asks(lots) => {
                    let price = r.mark(0).unwrap();
                    let _ = r.place(0, maker, limit(Side::Ask, price, lots));
                }
                Step::Trade { seat, buy, lots } => {
                    let trader = traders[seat];
                    let price = r.mark(0).unwrap();
                    let side = if buy { Side::Bid } else { Side::Ask };
                    let _ = r.place(0, trader, ioc(side, price, lots));
                }
                Step::Fire(max) => {
                    let before: Vec<i64> = traders.iter().map(|t| r.base(*t, 0)).collect();
                    let (pass, fills) = r.fire(max);
                    prop_assert!(pass.fired as usize <= max);
                    for (trader, was) in traders.iter().zip(before) {
                        let now = r.base(*trader, 0);
                        prop_assert!(now.abs() <= was.abs(), "grew: {was} to {now}");
                        prop_assert!(now == 0 || now.signum() == was.signum(), "flipped: {was} to {now}");
                        let closed: u64 = fills
                            .iter()
                            .filter(|fill| fill.taker_seat == *trader)
                            .map(|fill| fill.size)
                            .sum();
                        prop_assert!(closed <= was.unsigned_abs(), "closed {closed} of {was}");
                    }
                }
                Step::Wait => {
                    let mark = r.mark(0).unwrap();
                    r.later(RETRY, mark);
                }
            }
            for trader in &traders {
                let (counted, chained) = r.pooled(*trader);
                prop_assert_eq!(counted, chained);
                let listed = r.listed(*trader);
                prop_assert!(listed.len() <= usize::from(EXITS_PER_POSITION));
                for record in listed {
                    let fixed = record.flags & RECORD_WHOLE == 0;
                    prop_assert!(!fixed || record.executed < record.size, "{record:?}");
                }
            }
        }
        for (trader, handle) in gone {
            let cancelled = r.cancel(0, trader, handle).unwrap();
            prop_assert_eq!(cancelled, Err(EngineError::ExitNotFound));
        }
    }
}
