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
const BUCKET_EXIT_COUNT: usize = 16;
/// Seconds before a record whose close left its position standing is tried again.
const RETRY: i64 = 10;

/// A `World` with the sidecar rows, the eight pool pages, the undo scratch and the heap
/// of market 0. Every call that fails, or that the engine refuses as an outcome, must
/// leave every byte as it was, and after every call the heap and the records must agree.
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

impl Rig {
    fn new(markets: u8, page_slots: u32, heap_cap: u32) -> Rig {
        let seats = 24;
        let mut w = World::new(seats, 8);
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
            Trading::Open,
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

    fn set_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        spec: ExitSpec,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let before = self.snapshot();
        let mark = self.mark(m);
        let set = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            set_exit(
                &self.w.seats,
                &mut store,
                &mut heap,
                &self.w.markets[m].params,
                mark,
                self.w.now,
                Trader {
                    seat,
                    owner: &owner,
                },
                &spec,
            )
        };
        if !matches!(set, Ok(Ok(_))) {
            assert!(before == self.snapshot(), "a refused exit changed state");
        }
        self.check();
        set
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
                &self.w.seats,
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

    /// Reaps up to `max` of the seat's records on market 0 and says how many went.
    fn reap(&mut self, seat: u32, max: usize) -> u32 {
        let before = self.snapshot();
        let released = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            reap_exits(
                &self.w.seats,
                &mut store,
                &mut heap,
                seat,
                0,
                self.w.now,
                max,
            )
            .unwrap()
        };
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

    /// Runs one pass on market 0 and returns it with every fill it made.
    fn fire(&mut self, max: usize) -> (ExitPass, Vec<Fill>) {
        let before = self.snapshot();
        let mut fills = Vec::new();
        let pass = {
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
                |made, _| fills.extend_from_slice(made.as_slice()),
            )
            .unwrap()
        };
        if pass.idle.is_some() || pass == ExitPass::default() {
            assert!(
                before == self.snapshot(),
                "a pass that did nothing changed state"
            );
        }
        self.check();
        (pass, fills)
    }

    fn base(&self, seat: u32, m: usize) -> i64 {
        let seat = &self.w.seats[seat as usize];
        seat.slot_index(m).map_or(0, |slot| seat.perp[slot].base)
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
        (0..SEAT_SLOTS)
            .map(|slot| {
                let at = seat as usize * SIDECAR_ROW_LEN + slot * BUCKET_LEN + BUCKET_EXIT_COUNT;
                u32::from(self.rows[at])
            })
            .sum()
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
    assert_eq!(r.records(), 0);
}

#[test]
fn an_exit_the_position_or_the_mark_does_not_allow_is_refused_and_nothing_is_written() {
    let (mut r, a, _, _) = long_on_one_market();
    let refused = |r: &mut Rig, spec: ExitSpec| r.set(0, a, spec).unwrap().unwrap_err();
    let take_profit = ExitSpec {
        kind: EXIT_TAKE_PROFIT,
        ..stop(1_050)
    };
    let fixed_size = ExitSpec {
        flags: 0,
        size: 5,
        ..stop(950)
    };
    for spec in [
        take_profit,
        fixed_size,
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

/// The lots the seat holds on market `m`, inline or in the pool.
fn held_anywhere(r: &mut Rig, seat: u32, m: usize) -> i64 {
    let stored = r.w.seats[seat as usize];
    let store = store(&mut r.rows, &mut r.pages, &mut r.undo);
    let overflow = store.load(seat, &stored).unwrap();
    let wide = Wide {
        seat: stored,
        overflow,
    };
    let held = wide
        .positions()
        .find(|(market, _)| *market == m)
        .map_or(0, |(_, slot)| slot.base);
    held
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
    assert_eq!(held_anywhere(&mut r, a, 4), LOTS as i64);
    assert_eq!(r.exits_of(a), 1);

    crossed_with_bids(&mut r, c, 20);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.placed, pass.released),
        (0, 1),
        "stale: its position ended"
    );
    assert!(fills.is_empty());
    assert_eq!(held_anywhere(&mut r, a, 4), LOTS as i64);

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
fn a_heap_as_large_as_the_ledger_never_refuses_a_set_as_positions_end_and_open_again() {
    let mut r = Rig::new(1, 8, 24);
    let ledger_seats = r.w.seats.len() as u32;
    assert_eq!(
        TriggerHeap::open(&mut r.heap).unwrap().capacity(),
        ledger_seats
    );
    let traders = ledger_seats - 2;
    let seats: Vec<u32> = (0..traders).map(|_| r.funded(10_000)).collect();
    for round in 0..3 {
        for pair in seats.chunks(2) {
            let (long, short) = (pair[0], pair[1]);
            r.trade(0, long, short, MARK, LOTS);
            for (seat, trigger) in [(long, 950), (short, 1_050)] {
                assert_eq!(
                    r.set(0, seat, stop(trigger)).unwrap().map(|_| ()),
                    Ok(()),
                    "seat {seat}, round {round}"
                );
            }
        }
        assert_eq!(r.records(), traders, "one record a seat, round {round}");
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

#[derive(Clone, Debug)]
enum Step {
    Stop { seat: usize, below: u64 },
    Cancel { seat: usize },
    Reap { seat: usize },
    Mark(u64),
    Bids(u64),
    Asks(u64),
    Trade { seat: usize, buy: bool, lots: u64 },
    Fire(usize),
    Wait,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (0..3usize, 1..20u64).prop_map(|(seat, below)| Step::Stop { seat, below }),
        (0..3usize).prop_map(|seat| Step::Cancel { seat }),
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

    /// After every set, pass, cancel and reap the heap passes its own audit, every record
    /// on a list is armed where it says, and every page counts its live exits; no pass
    /// ever grows a trader's position or turns it to the other side; and a handle once
    /// cancelled or released is never found again.
    #[test]
    fn the_heap_and_the_records_agree_and_no_pass_grows_or_flips_a_position(
        steps in proptest::collection::vec(step(), 1..40),
    ) {
        let mut r = Rig::new(1, 8, HEAP_CAP);
        let traders: Vec<u32> = (0..3).map(|_| r.funded(1_000_000)).collect();
        let mut handles: Vec<Option<ExitHandle>> = vec![None; traders.len()];
        let mut gone: Vec<(u32, ExitHandle)> = Vec::new();
        let maker = r.funded(COUNTERPARTY);
        for (at, trader) in traders.iter().enumerate() {
            if at % 2 == 0 {
                r.trade(0, *trader, maker, MARK, LOTS);
            } else {
                r.trade(0, maker, *trader, MARK, LOTS);
            }
        }
        for step in steps {
            match step {
                Step::Stop { seat, below } => {
                    let trader = traders[seat];
                    let mark = r.mark(0).unwrap();
                    let long = r.base(trader, 0) > 0;
                    let trigger = if long { mark - below * 10 } else { mark + below * 10 };
                    if let Ok(handle) = r.set(0, trader, stop(trigger)).unwrap() {
                        handles[seat] = Some(handle);
                    }
                }
                Step::Cancel { seat } => {
                    let trader = traders[seat];
                    if let Some(handle) = handles[seat].take() {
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
                    let (pass, _) = r.fire(max);
                    prop_assert!(pass.fired as usize <= max);
                    for (trader, was) in traders.iter().zip(before) {
                        let now = r.base(*trader, 0);
                        prop_assert!(now.abs() <= was.abs(), "grew: {was} to {now}");
                        prop_assert!(now == 0 || now.signum() == was.signum(), "flipped: {was} to {now}");
                    }
                }
                Step::Wait => {
                    let mark = r.mark(0).unwrap();
                    r.later(RETRY, mark);
                }
            }
        }
        for (trader, handle) in gone {
            let cancelled = r.cancel(0, trader, handle).unwrap();
            prop_assert_eq!(cancelled, Err(EngineError::ExitNotFound));
        }
    }
}
