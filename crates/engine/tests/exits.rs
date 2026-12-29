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
const BUCKET_HELD: usize = 19;
const ROW_COUNT: usize = 120;
const BODY_EXIT_HEAD: usize = 56;
const BODY_GENERATION: usize = 64;
const BODY_EXIT_COUNT: usize = 72;
const BODY_HELD: usize = 78;
const RECORD_NEXT: usize = 64;
const RECORD_SUBTYPE: usize = 111;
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
    /// Whether order and liquidation calls open places (`OverflowStore::open_places`), as
    /// the program does while attached exits are open.
    places: bool,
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
        Rig::sized(24, markets, page_slots, heap_cap, book)
    }

    /// A rig of a ledger of `seats` seats.
    fn sized(seats: usize, markets: u8, page_slots: u32, heap_cap: u32, book: usize) -> Rig {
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
            places: false,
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
        if self.places {
            store.open_places();
        }
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let placed = place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            trading,
            false,
            Some(&mut heap),
            &mut w.fills,
        );
        self.check();
        placed
    }

    /// The seat's `order` as a next-layout call places it: `max_steps` steps, which its
    /// removals, fills and skips under a stop share (`place_order_within`).
    fn place_metered(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        max_steps: u32,
    ) -> EngineResult<PlaceOutcome> {
        self.place_metered_under(m, seat, order, max_steps, Trading::Open)
    }

    /// `place_metered` while the exchange matches as `trading` says.
    fn place_metered_under(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        max_steps: u32,
        trading: Trading,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = Env {
            max_steps,
            ..env_of(w, &risks)
        };
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let placed = place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            trading,
            true,
            Some(&mut heap),
            &mut w.fills,
        );
        self.check();
        placed
    }

    /// Rests the seat's post-only `order` under its shared budget (`place_shared_order`).
    fn place_shared(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let w = &mut self.w;
        let risks = risks_of(w);
        let env = env_of(w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let placed = place_shared_order(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &NewOrder {
                order_type: OrderType::PostOnly,
                ..order
            },
            SharedLimits { show_cap: u64::MAX },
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

    /// `liquidator` takes over all it may of `target`'s position on market `m`, with the
    /// pool, at any price.
    fn liquidate(&mut self, m: usize, liquidator: u32, target: u32) -> LiquidationOutcome {
        self.try_liquidate(m, liquidator, target).unwrap()
    }

    fn try_liquidate(
        &mut self,
        m: usize,
        liquidator: u32,
        target: u32,
    ) -> EngineResult<LiquidationOutcome> {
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
        if self.places {
            store.open_places();
        }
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
        );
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
            copy.reap_on(seat, m as u8, usize::from(EXIT_LIMIT));
            copy.snapshot()
        };
        let mark = self.mark(m);
        let set = {
            let now = self.w.now;
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[m].as_mut();
            let parents = Parents::of(&view, now);
            set_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader {
                    seat,
                    owner: &owner,
                },
                specs,
                Some(&parents),
            )
        };
        match set {
            Ok(Ok(_)) => {}
            Ok(Err(
                EngineError::PoolFull
                | EngineError::PoolReserveOnly
                | EngineError::PoolKindLimit
                | EngineError::HeapBestEffortFull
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
        Ok(set.map(|handles| [handles[0].unwrap(), handles[1].unwrap()]))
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
        let now = self.w.now;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let view = self.w.markets[usize::from(m)].as_mut();
        let parents = Parents::of(&view, now);
        reap_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            seat,
            m,
            now,
            max,
            Some(&parents),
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
        self.fire_seeing(max, call, |made, _| {
            fills.extend_from_slice(made.as_slice())
        })
    }

    /// `fire_as`, handing `after_each` the fills and the outcome of each order placed.
    fn fire_seeing(
        &mut self,
        max: usize,
        call: Call,
        after_each: impl FnMut(&Fills, &PlaceOutcome),
    ) -> EngineResult<ExitPass> {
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
            after_each,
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
            overflow: store.load(seat, &stored).unwrap(),
            ..Wide::inline(stored)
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

    /// Every record on the seat's lists, by walking each from its head, past its
    /// placeholders.
    fn listed(&self, seat: u32) -> Vec<ExitRecord> {
        self.nodes(seat)
            .into_iter()
            .filter(|body| body[RECORD_SUBTYPE] == SUBTYPE_EXIT)
            .map(|body| ExitRecord::read(&body).unwrap())
            .collect()
    }

    /// Every node on the seat's lists, exits and placeholders, by walking each from its
    /// head.
    fn nodes(&self, seat: u32) -> Vec<[u8; POOL_BODY_SIZE]> {
        let mut nodes = Vec::new();
        for (head, _) in self.lists(seat) {
            let mut next = head;
            while let Some(handle) = next {
                let body = self.body(seat, handle);
                let stored = u64::from_le_bytes(body[RECORD_NEXT..][..8].try_into().unwrap());
                next = handle_from_stored(stored);
                nodes.push(body);
            }
        }
        nodes
    }

    fn body(&self, seat: u32, handle: ExitHandle) -> [u8; POOL_BODY_SIZE] {
        let mut bytes = self.pages[(home_page(seat).unwrap() - 1) as usize].clone();
        let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
        *pool.resolve_owned(handle, seat).unwrap()
    }

    fn record(&self, seat: u32, handle: ExitHandle) -> ExitRecord {
        ExitRecord::read(&self.body(seat, handle)).unwrap()
    }

    /// The `held` byte of each of the seat's lists, in `lists`' order.
    fn helds(&self, seat: u32) -> Vec<u8> {
        let row = &self.rows[seat as usize * SIDECAR_ROW_LEN..][..SIDECAR_ROW_LEN];
        let inline = (0..SEAT_SLOTS).map(|slot| row[slot * BUCKET_LEN + BUCKET_HELD]);
        let pooled = self
            .pool_bodies(seat)
            .into_iter()
            .map(|body| body[BODY_HELD]);
        inline.chain(pooled).collect()
    }

    /// The placeholders on the seat's lists.
    fn placeholders_of(&self, seat: u32) -> u32 {
        self.helds(seat).iter().map(|held| held.count_ones()).sum()
    }

    /// The `held` byte of the seat's list of market `m`.
    fn held_on(&self, seat: u32, m: usize) -> u8 {
        let tag = m as u8 + 1;
        if let Some(slot) = self.w.seats[seat as usize]
            .slot_markets
            .iter()
            .position(|t| *t == tag)
        {
            return self.helds(seat)[slot];
        }
        let wide = self.wide(seat);
        let pooled = (0..OVERFLOW_SLOTS)
            .filter(|entry| wide.overflow.stored & (1 << entry) != 0)
            .position(|entry| wide.overflow.markets[entry] == tag);
        pooled.map_or(0, |at| self.helds(seat)[SEAT_SLOTS + at])
    }

    /// The places the exits of the seat on market `m` hold (`RECORD_PLACE`), as `held`
    /// bits.
    fn taken_on(&self, seat: u32, m: u8) -> u8 {
        self.listed(seat)
            .iter()
            .filter(|record| record.market == m && record.flags & RECORD_PLACE != 0)
            .fold(0, |taken, record| taken | record.exit_kind)
    }

    /// The places of the seat's list of market `m`, held by a placeholder or by an exit.
    fn places_on(&self, seat: u32, m: usize) -> u8 {
        self.held_on(seat, m) | self.taken_on(seat, m as u8)
    }

    /// The kinds, as place bits, of which the seat's exits on market `m` hold a first
    /// (`RECORD_PLACE` or `RECORD_GUARANTEED`).
    fn firsts_on(&self, seat: u32, m: u8) -> Vec<u8> {
        self.listed(seat)
            .iter()
            .filter(|record| {
                record.market == m && record.flags & (RECORD_PLACE | RECORD_GUARANTEED) != 0
            })
            .map(|record| record.exit_kind)
            .collect()
    }

    /// The kinds, as place bits, whose next exit on market `m` would take its place once
    /// the seat's stale exits there were reaped: a placeholder holds it and no exit of the
    /// kind is its first.
    fn places_free(&self, seat: u32, m: usize) -> u8 {
        let mut copy = self.clone();
        copy.reap_on(seat, m as u8, usize::from(EXIT_LIMIT));
        let firsts = copy
            .firsts_on(seat, m as u8)
            .iter()
            .fold(0, |kinds, kind| kinds | kind);
        copy.held_on(seat, m) & !firsts
    }

    /// The heap's records, its best-effort records and its capacity.
    fn heap_counts(&mut self) -> (u32, u32, u32) {
        let heap = TriggerHeap::open(&mut self.heap).unwrap();
        (
            heap.records().unwrap(),
            heap.best_effort().unwrap(),
            heap.capacity(),
        )
    }

    /// The live slots of kind exit on the seat's home page: exits and placeholders.
    fn live_exits(&self, seat: u32) -> u32 {
        self.page_header(seat).live_exit
    }

    /// The handle of every placeholder on the seat's lists.
    fn placeholder_handles(&self, seat: u32) -> Vec<ExitHandle> {
        let mut found = Vec::new();
        for (head, _) in self.lists(seat) {
            let mut next = head;
            while let Some(handle) = next {
                let body = self.body(seat, handle);
                if body[RECORD_SUBTYPE] == SUBTYPE_PLACE {
                    found.push(handle);
                }
                let stored = u64::from_le_bytes(body[RECORD_NEXT..][..8].try_into().unwrap());
                next = handle_from_stored(stored);
            }
        }
        found
    }

    /// Grows home page `page` (1 to 8) to `slots` slots, as a page account grows.
    fn grow_page(&mut self, page: u32, slots: u32) {
        let old = &self.pages[(page - 1) as usize];
        let mut grown = vec![0u64; Pool::byte_len(slots as usize).unwrap() / 8];
        grown[..old.len()].copy_from_slice(old);
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut grown))
            .unwrap()
            .grow(slots)
            .unwrap();
        self.pages[(page - 1) as usize] = grown;
        self.check();
    }

    /// Grows the heap by `entries`, as `grow_heap_v4` does.
    fn grow_heap(&mut self, entries: u32) {
        let cap = TriggerHeap::open(&mut self.heap).unwrap().capacity() + entries;
        self.heap.resize(TriggerHeap::byte_len(cap).unwrap(), 0);
        TriggerHeap::grow(&mut self.heap, cap).unwrap();
        self.check();
    }

    /// Sets the reserve of the seat's home page.
    fn reserve(&mut self, seat: u32, reserve: u32) {
        let page = &mut self.pages[(home_page(seat).unwrap() - 1) as usize];
        Pool::from_bytes(bytemuck::cast_slice_mut(page))
            .unwrap()
            .set_reserve(reserve);
    }

    /// Cancels the seat's resting order `order_seq` on market `m` in a call that names the
    /// sidecar and every page but the seat's home page. Nothing is checked.
    fn cancel_order_off_home(&mut self, m: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        let home = (home_page(seat).unwrap() - 1) as usize;
        let mut supplied = self.pages.iter_mut().enumerate().map(|(at, page)| {
            (at != home).then(|| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()))
        });
        let pages: [Option<&mut [u8]>; HOME_PAGES] =
            core::array::from_fn(|_| supplied.next().flatten());
        let mut store = OverflowStore::new(&mut self.rows, pages, &mut self.undo).unwrap();
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cancel_order(
            &mut ledger,
            &mut view,
            Some(&mut store),
            Trader { seat, owner: &key },
            order_seq,
        )
    }

    /// Sets the kind limit of exits on the seat's home page, positions left unlimited.
    fn limit_exits(&mut self, seat: u32, exits: u32) {
        let page = &mut self.pages[(home_page(seat).unwrap() - 1) as usize];
        Pool::from_bytes(bytemuck::cast_slice_mut(page))
            .unwrap()
            .set_limits(u32::MAX, exits);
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
        audit_exits(&heap, &store, &self.w.seats, 0, self.w.now).unwrap();
        let mut live = [0u32; HOME_PAGES];
        for at in 0..self.w.seats.len() as u32 {
            live[(home_page(at).unwrap() - 1) as usize] +=
                self.exits_of(at) + self.placeholders_of(at);
            self.check_no_husk(at);
        }
        for (at, held) in live.iter().enumerate() {
            let mut bytes = self.pages[at].clone();
            let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
            assert_eq!(pool.header().live_exit, *held, "live exits of page {at}");
        }
    }

    /// No inline slot of the seat holds places once it is no longer in use: no position,
    /// lots, orders, bucket cash or exit.
    fn check_no_husk(&self, seat: u32) {
        let stored = &self.w.seats[seat as usize];
        let row = &self.rows[seat as usize * SIDECAR_ROW_LEN..][..SIDECAR_ROW_LEN];
        for slot in 0..SEAT_SLOTS {
            let bucket = &row[slot * BUCKET_LEN..][..BUCKET_LEN];
            let cash = i64::from_le_bytes(bucket[..8].try_into().unwrap());
            let idle = stored.slot_is_empty(slot) && cash == 0 && bucket[BUCKET_EXIT_COUNT] == 0;
            assert!(
                !idle || bucket[BUCKET_HELD] == 0,
                "seat {seat} slot {slot} holds places it no longer uses"
            );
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
        record.worst, 860,
        "the default is 10% past the trigger, rounded up onto the tick"
    );
    assert_eq!(
        record.flags,
        RECORD_WHOLE | RECORD_BELOW | RECORD_GUARANTEED,
        "the first stop loss of a slot without places is not best effort"
    );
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
    let nine = [stop(950); EXITS_PER_CALL + 1];
    for specs in [
        &[][..],
        &nine[..],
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
    assert_eq!(
        refused(&mut r, stop(950)),
        EngineError::HeapBestEffortFull,
        "a second stop loss is best effort, and a heap of two entries a seat keeps no room for it"
    );
    assert!(r.set(0, a, take_profit(1_800)).unwrap().is_ok());
    assert_eq!(
        refused(&mut r, take_profit(1_050)),
        EngineError::HeapBestEffortFull
    );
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
        (pass.fired, pass.unmatched, pass.filled_lots, pass.retried),
        (0, 1, 0, 0),
        "nothing to fill against: moved on with no step and no order"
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
        (pass.fired, pass.unmatched, pass.filled_lots, pass.released),
        (1, 1, LOTS, 1),
        "each taken once, the stuck one with no step"
    );
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0].taker_seat, v);
    assert_eq!(
        r.lengths(),
        [0, 0, 0, 0, 1],
        "the stuck stop waits in the retry region"
    );
    assert_eq!(pass.retried, 0);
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
    assert_eq!((pass.fired, pass.unmatched, pass.filled_lots), (1, 1, LOTS));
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
        blocked_stop(&mut r, b, 990);
    }
    let mut fresh = Vec::new();
    for _ in 0..3 {
        let v = r.funded(10_000);
        r.trade(0, v, b, MARK, LOTS);
        r.set(0, v, stop(980)).unwrap().unwrap();
        fresh.push(v);
    }
    r.place(0, c, limit(Side::Bid, 970, 3 * LOTS)).unwrap();
    r.set_mark(0, 985);
    let (pass, _) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.filled_lots),
        (4, 0),
        "each close meets the bid and is refused for margin, a step each"
    );
    assert_eq!(r.lengths(), [0, 3, 0, 0, 4]);

    r.later(RETRY, 975);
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
    assert_eq!(record.flags, RECORD_WHOLE | RECORD_GUARANTEED);
    assert_eq!(
        record.worst, 1_150,
        "10% past 1,050 rounded down onto the tick"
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
        Err(EngineError::HeapBestEffortFull),
        "a live stop is still the first of its kind"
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
fn the_audit_judges_a_record_on_its_lots_until_its_expiry_has_passed() {
    let (mut r, a, b, _) = long_with_room(8);
    let created = r.w.now;
    let expiry = created + 100;
    let spec = ExitSpec {
        expiry,
        ..stop(850)
    };
    r.place_with_exits(0, a, limit(Side::Bid, 990, 4), &[spec])
        .unwrap()
        .unwrap();
    r.w.now = created + 10;
    r.place(0, b, ioc(Side::Ask, 990, 4)).unwrap();

    let (handle, record) = r.walked(a, 0)[0];
    assert_ne!(record.region, 0, "armed by its parent's fill");
    let audit = |r: &Rig, now: i64| {
        let mut rows = r.rows.clone();
        let mut pages = r.pages.clone();
        let mut undo = r.undo.clone();
        let mut heap = r.heap.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let heap = TriggerHeap::open(&mut heap).unwrap();
        audit_exits(&heap, &store, &r.w.seats, 0, now)
    };
    assert_eq!(audit(&r, created + 10), Ok(()));

    let page = &mut r.pages[(home_page(a).unwrap() - 1) as usize];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(page)).unwrap();
    let emptied = ExitRecord { cum: 0, ..record };
    emptied
        .write(pool.resolve_owned_mut(handle, a).unwrap())
        .unwrap();
    for now in [created + 10, expiry] {
        assert_eq!(audit(&r, now), Err(EngineError::HeapCorrupt), "at {now}");
    }
    assert_eq!(audit(&r, expiry + 1), Ok(()));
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
        record.flags,
        RECORD_WHOLE | RECORD_GUARANTEED,
        "a long's take profit fires above"
    );
    assert_eq!(record.region, HeapRegion::ExitAbove.number());
    assert_eq!(
        record.worst, 1_050,
        "25 bps under 1,050, rounded up onto the tick"
    );
    r.set_mark(0, 1_040);
    r.place(0, c, limit(Side::Bid, 1_050, 2 * LOTS)).unwrap();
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
        (a, Side::Ask, 1_050)
    );
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.records(), 0);
}

#[test]
fn a_shorts_take_profit_fires_only_once_the_mark_falls_to_its_trigger() {
    let (mut r, a, b, c) = long_on_one_market();
    let handle = r.set(0, b, take_profit(950)).unwrap().unwrap();
    let record = r.record(b, handle);
    assert_eq!(
        record.flags,
        RECORD_WHOLE | RECORD_BELOW | RECORD_GUARANTEED
    );
    assert_eq!(record.region, HeapRegion::ExitBelow.number());
    assert_eq!(
        record.worst, 950,
        "25 bps over 950, rounded down onto the tick"
    );
    r.set_mark(0, 960);
    r.place(0, c, limit(Side::Ask, 950, 2 * LOTS)).unwrap();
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
        (b, Side::Bid, 950)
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
    assert_eq!(
        r.record(a, handle).flags,
        RECORD_BELOW | RECORD_GUARANTEED,
        "not whole"
    );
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
    assert_eq!(
        record.flags,
        RECORD_BELOW | RECORD_GUARANTEED | RECORD_UNFILLABLE
    );
    assert_eq!(record.region, HeapRegion::Retry.number());

    r.w.markets[0].params.min_size = 1;
    r.later(RETRY, 940);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, pass.retried), (1, 1, 1));
    let record = r.record(a, handle);
    assert_eq!(
        (record.flags, record.executed),
        (RECORD_BELOW | RECORD_GUARANTEED, 1),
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
    let (mut r, _, b, c) = long_on_one_market();
    let (x, handle) = blocked_stop(&mut r, b, 950);
    r.set_mark(0, 900);
    r.place(0, c, limit(Side::Bid, 900, LOTS)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.placed, pass.retried), (1, 0, 1));
    assert_eq!(r.base(x, 0), LOTS as i64);
    let record = r.record(x, handle);
    assert_eq!(
        record.flags,
        RECORD_WHOLE | RECORD_BELOW | RECORD_GUARANTEED | RECORD_BLOCKED
    );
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
    r.place(0, c, limit(Side::Bid, 970, 3 * LOTS)).unwrap();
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
fn the_second_exit_of_a_kind_needs_best_effort_room_in_one_call_or_in_two() {
    let (mut r, a, _, _) = long_on_one_market();
    for pair in [
        [stop(950), stop(940)],
        [take_profit(1_050), take_profit(1_060)],
    ] {
        assert_eq!(
            r.set_pair(0, a, pair).unwrap(),
            Err(EngineError::HeapBestEffortFull)
        );
    }
    r.set(0, a, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.set_pair(0, a, [take_profit(1_050), stop(940)]).unwrap(),
        Err(EngineError::HeapBestEffortFull),
        "the stop loss already set is the first of its kind"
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
        (
            RECORD_WHOLE | RECORD_BELOW | RECORD_GUARANTEED,
            HeapRegion::Retry.number()
        ),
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
            blocked_stop(&mut r, b, 990);
        }
        r.place(0, c, limit(Side::Bid, 970, 2 * LOTS)).unwrap();
        r.set_mark(0, 985);
        assert_eq!(
            r.fire(4).0.retried,
            4,
            "each close meets the bid and is refused for margin, a step each"
        );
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
const FIRED_STEPS: usize = FIRED_ORDER_STEPS as usize;

/// Seat `a` long `lots` on market 0 from the seat `short`, with a whole stop at 950 and
/// the mark at 940 below it; ahead in the book `flat` one-lot bids at 950 from seats that
/// hold nothing on the market, which a fill could only grow, and behind them `behind`
/// one-lot bids of `short` at 940, which every fill shrinks.
fn walled_stop(lots: u64, flat: usize, behind: usize) -> (Rig, u32, u32) {
    walled_stop_in(128, lots, flat, behind)
}

/// `walled_stop` on a book of `book` orders a side.
fn walled_stop_in(book: usize, lots: u64, flat: usize, behind: usize) -> (Rig, u32, u32) {
    walled_stop_by(book, lots, flat, behind, Rig::place)
}

/// How a flat seat rests a bid of the wall: an ordinary order or one under a shared budget.
type Rest = fn(&mut Rig, usize, u32, NewOrder) -> EngineResult<PlaceOutcome>;

/// `walled_stop_in` with the flat seats' bids rested by `rest`.
fn walled_stop_by(
    book: usize,
    lots: u64,
    flat: usize,
    behind: usize,
    rest: Rest,
) -> (Rig, u32, u32) {
    let mut r = Rig::with_book(1, 64, HEAP_CAP, book);
    r.w.markets[0].params.max_open_orders = MAX_OPEN_ORDERS as u16;
    let a = r.funded(10_000);
    let short = r.funded(COUNTERPARTY);
    r.trade(0, a, short, MARK, lots);
    r.set(0, a, stop(950)).unwrap().unwrap();
    let walls: Vec<u32> = (0..flat.div_ceil(MAX_OPEN_ORDERS))
        .map(|_| r.funded(COUNTERPARTY))
        .collect();
    for bid in 0..flat {
        let rested = rest(
            &mut r,
            0,
            walls[bid / MAX_OPEN_ORDERS],
            limit(Side::Bid, 950, 1),
        );
        assert_eq!(rested.unwrap().rested, 1);
    }
    for _ in 0..behind {
        r.place(0, short, limit(Side::Bid, 940, 1)).unwrap();
    }
    r.set_mark(0, 940);
    (r, a, short)
}

/// The bids at `price` on market 0, and the lots their makers count as resting bids.
fn bids_at(r: &Rig, price: u64) -> (usize, u64) {
    let bids: Vec<Order> = r.w.markets[0]
        .resting(Side::Bid)
        .into_iter()
        .filter(|bid| bid.price == price)
        .collect();
    let mut makers: Vec<u32> = bids.iter().map(|bid| bid.seat).collect();
    makers.sort_unstable();
    makers.dedup();
    let open = makers
        .iter()
        .map(|maker| r.wide(*maker).slot(0).unwrap().open_bid_lots)
        .sum();
    (bids.len(), open)
}

fn stopped() -> Call {
    Call {
        max_steps: PROGRAM_STEPS,
        trading: Trading::Stopped,
        ..Call::default()
    }
}

#[test]
fn under_a_stop_a_fired_order_passes_the_bids_it_cannot_fill_and_reaches_the_bids_behind_them() {
    let (mut r, a, short) = walled_stop(2, FIRED_STEPS - 2, 2);
    let walls: Vec<u32> = r.w.markets[0]
        .resting(Side::Bid)
        .into_iter()
        .filter(|bid| bid.price == 950)
        .map(|bid| bid.seat)
        .collect();
    let money = |r: &Rig, wall: u32| {
        let seat = &r.w.seats[wall as usize];
        (seat.collateral, seat.spot)
    };
    let before: Vec<_> = walls.iter().map(|wall| money(&r, *wall)).collect();
    let mut made = Vec::new();
    let pass = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.placed, pass.filled_lots, made.len()),
        (1, 2, 2),
        "the one attempt reached the bids behind"
    );
    assert_eq!(
        bids_at(&r, 950),
        (walls.len(), walls.len() as u64),
        "each blocking bid it filled behind stays, with its maker's open lots"
    );
    for (wall, before) in walls.iter().zip(before) {
        assert_eq!(
            money(&r, *wall),
            before,
            "a passed order's maker keeps its money as it was"
        );
    }
    assert_eq!((r.base(a, 0), r.base(short, 0)), (0, 0));
    assert_eq!((r.exits_of(a), r.records()), (0, 0));
}

#[test]
fn a_fired_order_passes_every_order_two_seats_can_rest_and_fills_behind_them() {
    let wall = 2 * MAX_OPEN_ORDERS;
    let (mut r, a, short) = walled_stop(LOTS, wall, 2);
    let mut made = Vec::new();
    let pass = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.placed, pass.filled_lots),
        (1, 1),
        "one reducing bid behind two seats' whole walls fills, and its two steps leave none for a second"
    );
    assert_eq!(
        bids_at(&r, 950),
        (wall, wall as u64),
        "the ones it held back stay as they were once it fills behind them"
    );
    assert_eq!(
        (r.base(a, 0), r.base(short, 0)),
        (LOTS as i64 - 1, 1 - LOTS as i64)
    );
}

#[test]
fn a_fired_order_fills_behind_as_many_blocking_orders_as_leave_it_one_fill() {
    assert_eq!(FIRED_ORDER_PASSES, 76);
    let (mut r, a, _) = walled_stop(LOTS, FIRED_ORDER_PASSES, 2);
    let mut made = Vec::new();
    let pass = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.filled_lots, made.len()),
        (1, 1),
        "one fill's two steps are left after the removals' quarter steps and the skips' twelfths"
    );
    assert_eq!(
        bids_at(&r, 950).0,
        FIRED_ORDER_PASSES,
        "the wall stays once the fill behind it is made"
    );
    assert_eq!(r.base(a, 0), LOTS as i64 - 1);
    assert_eq!(r.exits_of(a), 1, "the rest of the stop is retried");
}

#[test]
fn a_fired_order_whose_budget_ends_on_a_wall_removes_the_first_it_held_back_though_it_fills_nothing(
) {
    let (mut r, a, short) = walled_stop(LOTS, FIRED_ORDER_PASSES + 1, 2);
    let book = r.w.markets[0].resting(Side::Bid);
    let mut made = Vec::new();
    let pass = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!((pass.placed, pass.filled_lots), (1, 0));
    assert_eq!(
        r.w.markets[0].resting(Side::Bid),
        book[FIRED_ORDER_REMOVALS..],
        "the first it held back go, best first, and the rest stay as they were"
    );
    assert_eq!(r.base(a, 0), LOTS as i64);
    assert_eq!(r.exits_of(a), 1, "the stop is retried");
    r.later(RETRY, 940);
    made.clear();
    let retried = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!(
        (
            retried.filled_lots,
            made.len(),
            made[0].price,
            made[0].maker_seat
        ),
        (1, 1, 940, short),
        "the retry reaches the reducing bid behind the wall"
    );
}

#[test]
fn a_fired_order_that_walks_every_order_it_crosses_and_fills_nothing_removes_nothing() {
    let (mut r, a, _) = walled_stop(LOTS, 2 * MAX_OPEN_ORDERS, 0);
    let book = r.w.markets[0].resting(Side::Bid);
    for attempt in 0..3 {
        let mut made = Vec::new();
        let pass = r.fire_as(1, stopped(), &mut made).unwrap();
        r.check();
        assert_eq!((pass.placed, pass.filled_lots), (1, 0), "attempt {attempt}");
        assert_eq!(
            r.w.markets[0].resting(Side::Bid),
            book,
            "nothing stands between the order and a fill, so no bid goes, attempt {attempt}"
        );
        r.later(RETRY, 940);
    }
    assert_eq!(
        r.base(a, 0),
        LOTS as i64,
        "the stop waits for a bid it can fill"
    );
    assert_eq!(r.exits_of(a), 1);
}

/// Up to `passes` passes of one fire under a stop, `RETRY` seconds apart, each at the
/// mark 940: the fills they made, and the pass each was made in.
fn fired_under_a_stop(r: &mut Rig, passes: usize) -> Vec<(usize, Fill)> {
    let mut fills = Vec::new();
    for pass in 0..passes {
        let mut made = Vec::new();
        r.fire_as(1, stopped(), &mut made).unwrap();
        r.check();
        fills.extend(made.into_iter().map(|fill| (pass, fill)));
        r.later(RETRY, 940);
    }
    fills
}

#[test]
fn under_a_stop_flat_seats_that_rest_every_bid_they_may_hold_a_fired_stop_back_for_a_few_retries_only(
) {
    for seats in [3, 4] {
        let wall = seats * MAX_OPEN_ORDERS;
        assert!(wall > FIRED_ORDER_PASSES);
        let (mut r, a, short) = walled_stop_in(wall + 1, LOTS, wall, 1);
        let mut walls: Vec<u32> = r.w.markets[0]
            .resting(Side::Bid)
            .into_iter()
            .filter(|bid| bid.price == 950)
            .map(|bid| bid.seat)
            .collect();
        walls.dedup();
        assert_eq!(walls.len(), seats);
        let fills = fired_under_a_stop(&mut r, 20);
        let landed: Vec<(u64, u64, u32)> = fills
            .iter()
            .map(|(_, fill)| (fill.price, fill.size, fill.maker_seat))
            .collect();
        assert_eq!(
            landed,
            vec![(940, 1, short)],
            "{seats} seats: the reducing bid behind the wall fills, at its own price"
        );
        let retries = (wall - FIRED_ORDER_PASSES).div_ceil(FIRED_ORDER_REMOVALS);
        assert_eq!(
            fills[0].0, retries,
            "{seats} seats: each attempt the wall stops removes the first it held back"
        );
        assert_eq!(
            (r.base(a, 0), r.base(short, 0)),
            (LOTS as i64 - 1, 1 - LOTS as i64)
        );
        for wall in walls {
            assert_eq!(r.base(wall, 0), 0, "{seats} seats: no flat seat was opened");
        }
    }
}

/// A stop of `LOTS` at 950 behind `MAX_SKIPS + 1` one-lot bids that flat seats rest under
/// their shared budgets, more than one call may pass, and one reducing bid of `short` at
/// 940 behind them. A fill never reads a budget, so the wall is the same whether the budgets
/// are still open or were closed after the bids rested.
fn shared_wall() -> (Rig, u32, u32, usize) {
    let quotes = MAX_SKIPS + 1;
    let (r, a, short) = walled_stop_by(quotes + 1, LOTS, quotes, 1, Rig::place_shared);
    let shared = r.w.markets[0]
        .resting(Side::Bid)
        .iter()
        .filter(|bid| bid.price == 950 && bid.flags & ORDER_FLAG_SHARED != 0)
        .count();
    assert_eq!(
        shared, quotes,
        "every bid of the wall rests under a shared budget"
    );
    (r, a, short, quotes)
}

#[test]
fn under_a_stop_the_shared_quotes_of_flat_seats_hold_a_fired_stop_back_for_a_few_retries_only() {
    let (mut r, a, short, quotes) = shared_wall();
    let fills = fired_under_a_stop(&mut r, 20);
    let landed: Vec<(u64, u64, u32)> = fills
        .iter()
        .map(|(_, fill)| (fill.price, fill.size, fill.maker_seat))
        .collect();
    assert_eq!(
        landed,
        vec![(940, 1, short)],
        "the reducing bid behind the shared quotes fills, at its own price"
    );
    assert_eq!(
        fills[0].0,
        (quotes - FIRED_ORDER_PASSES).div_ceil(FIRED_ORDER_REMOVALS),
        "each attempt the wall stops removes the first ten it held back"
    );
    assert_eq!(r.base(a, 0), LOTS as i64 - 1);
    for bid in r.w.markets[0].resting(Side::Bid) {
        assert_eq!(r.base(bid.seat, 0), 0, "no flat seat was opened");
    }
}

#[test]
fn under_a_stop_the_owners_reduce_only_order_thins_a_wall_of_shared_quotes_and_fills_behind_it() {
    let (mut r, a, short, quotes) = shared_wall();
    let sale = reduce_only(market(Side::Ask, 940, LOTS));
    let first = r
        .place_metered_under(0, a, sale, ORDER_STEPS, Trading::Stopped)
        .unwrap();
    assert_eq!(
        (first.filled, first.status),
        (0, PlaceStatus::RemainderCancelledWalkLimit)
    );
    assert_eq!(
        bids_at(&r, 950).0,
        quotes - FIRED_ORDER_REMOVALS,
        "the walk ends on the wall and removes the first ten it held back"
    );
    let second = r
        .place_metered_under(0, a, sale, ORDER_STEPS, Trading::Stopped)
        .unwrap();
    assert_eq!(second.filled, 1, "the next order reaches the reducing bid");
    assert_eq!(
        (r.base(a, 0), r.base(short, 0)),
        (LOTS as i64 - 1, 1 - LOTS as i64)
    );
}

/// `makers` flat seats, each with one-lot bids at `price` on market 0, `per_maker` of them,
/// and an exit riding on each, which a fill opens: a stop below the mark, then a take
/// profit above it, in turn; with the handle of each exit, in the order the bids rest.
fn makers_with_exits(
    r: &mut Rig,
    makers: usize,
    per_maker: usize,
    price: u64,
) -> Vec<(u32, ExitHandle)> {
    let mut bids = Vec::new();
    for _ in 0..makers {
        let maker = r.funded(10_000);
        for at in 0..per_maker {
            let apart = 10 * at as u64;
            let exit = if at % 2 == 0 {
                stop(800 - apart)
            } else {
                take_profit(1_100 + apart)
            };
            let (_, outcomes) = r
                .place_with_exits_seen(0, maker, limit(Side::Bid, price, 1), &[exit])
                .unwrap()
                .unwrap();
            let handle = outcomes[0].unwrap_or_else(|refused| panic!("bid {at}: {refused:?}"));
            bids.push((maker, handle.expect("the exit rides on the bid")));
        }
    }
    bids
}

const FIRED_FILLS: usize = FIRED_ORDER_FILLS as usize;
/// The steps the program gives an order on a market without an extension, whatever the
/// order's class, and the fills they buy.
const ORDER_STEPS: u32 = 13;
const ORDER_FILLS: u32 = ORDER_STEPS * STEP_UNITS / FILL_UNITS;

#[test]
fn a_fired_order_pays_two_steps_for_every_fill_and_credits_every_maker_it_fills() {
    assert_eq!((FILL_UNITS, FIRED_ORDER_FILLS), (24, 5));
    let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * FIRED_STEPS as u32, 16);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    r.set(0, a, stop(950)).unwrap().unwrap();
    let bids = makers_with_exits(&mut r, FIRED_STEPS, 1, 950);
    r.set_mark(0, 940);
    let mut made = Vec::new();
    let call = Call {
        max_steps: PROGRAM_STEPS,
        ..Call::default()
    };
    let pass = r.fire_as(1, call, &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.filled_lots, made.len()),
        (FIRED_FILLS as u64, FIRED_FILLS),
        "24 units a fill of the order's 120"
    );
    for (at, (maker, handle)) in bids.iter().enumerate() {
        let filled = u32::from(at < FIRED_FILLS);
        assert_eq!(
            (r.base(*maker, 0), r.record(*maker, *handle).cum),
            (i64::from(filled), filled),
            "maker {at}: filled and credited, or neither"
        );
    }
    assert_eq!(r.base(a, 0), (LOTS - FIRED_FILLS as u64) as i64);
    assert_eq!(r.exits_of(a), 1, "the rest of the stop is retried");
}

#[test]
fn an_order_pays_two_steps_for_every_fill_and_credits_every_maker_it_fills() {
    const STEPS: u32 = 15;
    let fills = STEPS * STEP_UNITS / FILL_UNITS;
    assert_eq!((ORDER_FILLS, fills), (6, 7));
    let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * STEPS, 16);
    let taker = r.funded(COUNTERPARTY);
    let bids = makers_with_exits(&mut r, STEPS as usize, 1, MARK);
    let sold = r
        .place_metered(0, taker, ioc(Side::Ask, MARK, u64::from(STEPS)), STEPS)
        .unwrap();
    assert_eq!((sold.filled, sold.truncated), (u64::from(fills), true));
    for (at, (maker, handle)) in bids.iter().enumerate() {
        let filled = u32::from(at < fills as usize);
        assert_eq!(r.record(*maker, *handle).cum, filled, "maker {at}");
    }

    for (steps, filled) in [(4, 2), (3, 1)] {
        let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * STEPS, 16);
        let taker = r.funded(COUNTERPARTY);
        let bids = makers_with_exits(&mut r, 1, 2, MARK);
        let sold = r
            .place_metered(0, taker, ioc(Side::Ask, MARK, 2), steps)
            .unwrap();
        assert_eq!(
            sold.filled, filled,
            "{steps} steps: the second fill of one seat's orders costs what the first does"
        );
        let (maker, _) = bids[0];
        assert_eq!(r.base(maker, 0), filled as i64);
        let credited: Vec<u32> = bids
            .iter()
            .map(|(_, handle)| r.record(maker, *handle).cum)
            .collect();
        let expected: Vec<u32> = (0..2).map(|at| u32::from(at < filled)).collect();
        assert_eq!(credited, expected, "{steps} steps");
    }
}

#[test]
fn a_call_of_one_step_still_fills_an_order_that_carries_exits() {
    let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 8, 16);
    let taker = r.funded(COUNTERPARTY);
    let bids = makers_with_exits(&mut r, 2, 1, MARK);
    let sold = r
        .place_metered(0, taker, ioc(Side::Ask, MARK, 2), 1)
        .unwrap();
    assert_eq!((sold.filled, sold.truncated), (1, true));
    let (maker, handle) = bids[0];
    assert_eq!((r.base(maker, 0), r.record(maker, handle).cum), (1, 1));
}

/// `makers` flat seats with a one-lot bid each at `price` on market 0, each bid carrying an
/// exit when `exits` holds (`makers_with_exits`) and none otherwise.
fn makers_bidding(r: &mut Rig, exits: bool, makers: usize, price: u64) -> Vec<u32> {
    if exits {
        return makers_with_exits(r, makers, 1, price)
            .into_iter()
            .map(|(maker, _)| maker)
            .collect();
    }
    (0..makers)
        .map(|_| {
            let maker = r.funded(10_000);
            r.place(0, maker, limit(Side::Bid, price, 1)).unwrap();
            maker
        })
        .collect()
}

/// A fill as the tape shows it (`record_fills`): no seat, and nothing of the maker's order
/// but its receipt.
type Taped = (u64, u64, u64, Side, [u8; 8], [u8; 8]);

/// What a call left on market 0 that a taker, a maker or a stranger can compare: what the
/// call answered, every fill, the tape's bytes of them, the open interest the program
/// publishes, the book and every maker's position. The flag that says exits ride on an
/// order is left out of the fills and the book: it lives in the sealed book alone.
#[derive(Debug, PartialEq)]
struct Swept<T> {
    answer: T,
    fills: Vec<Fill>,
    taped: Vec<Taped>,
    open_interest: u64,
    book: Vec<Order>,
    makers: Vec<i64>,
}

fn swept<T>(r: &Rig, answer: T, fills: &[Fill], makers: &[u32]) -> Swept<T> {
    let market = &r.w.markets[0];
    Swept {
        answer,
        fills: fills
            .iter()
            .map(|fill| Fill {
                maker_flags: fill.maker_flags & !ORDER_FLAG_ATTACHED,
                ..*fill
            })
            .collect(),
        taped: fills
            .iter()
            .map(|fill| {
                (
                    fill.fill_seq,
                    fill.price,
                    fill.size,
                    fill.taker_side,
                    fill.maker_receipt,
                    fill.taker_receipt,
                )
            })
            .collect(),
        open_interest: market.book.open_interest,
        book: [Side::Bid, Side::Ask]
            .into_iter()
            .flat_map(|side| market.resting(side))
            .map(|order| Order {
                flags: order.flags & !ORDER_FLAG_ATTACHED,
                ..order
            })
            .collect(),
        makers: makers.iter().map(|maker| r.base(*maker, 0)).collect(),
    }
}

#[test]
fn a_taker_fills_the_same_whether_or_not_its_makers_orders_carry_exits() {
    let makers = ORDER_FILLS as usize + 4;
    let sweep = |exits: bool| {
        let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * makers as u32, 16);
        let taker = r.funded(COUNTERPARTY);
        let seats = makers_bidding(&mut r, exits, makers, MARK);
        let sold = r
            .place_metered(0, taker, ioc(Side::Ask, MARK, makers as u64), ORDER_STEPS)
            .unwrap();
        let fills = r.w.fills.as_slice().to_vec();
        swept(&r, sold, &fills, &seats)
    };
    let with = sweep(true);
    let without = sweep(false);
    assert_eq!(
        (with.answer.filled, with.answer.truncated),
        (u64::from(ORDER_FILLS), true),
        "6 fills of 13 steps, every maker's order carrying exits"
    );
    assert_eq!(
        with, without,
        "fill for fill, step for step, and every byte the program publishes"
    );
}

#[test]
fn a_fired_order_fills_the_same_whether_or_not_its_makers_orders_carry_exits() {
    let fire = |exits: bool| {
        let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * FIRED_STEPS as u32, 16);
        let a = r.funded(10_000);
        let b = r.funded(COUNTERPARTY);
        r.trade(0, a, b, MARK, LOTS);
        r.set(0, a, stop(950)).unwrap().unwrap();
        let seats = makers_bidding(&mut r, exits, FIRED_STEPS, 950);
        r.set_mark(0, 940);
        let mut made = Vec::new();
        let call = Call {
            max_steps: PROGRAM_STEPS,
            ..Call::default()
        };
        let pass = r.fire_as(1, call, &mut made).unwrap();
        r.check();
        let holder = (r.base(a, 0), r.exits_of(a));
        (swept(&r, pass, &made, &seats), holder)
    };
    let with = fire(true);
    let without = fire(false);
    assert_eq!(
        (with.0.answer.filled_lots, with.0.answer.retried),
        (FIRED_FILLS as u64, 1),
        "5 fills of 10 steps, every maker's order carrying exits, the rest retried"
    );
    assert_eq!(
        with, without,
        "fill for fill, step for step, and every byte the program publishes"
    );
}

/// The class of a taker's order, which sets none of its steps: the program gives every
/// order on a market one step bound.
#[derive(Clone, Copy, Debug)]
enum Class {
    Plain,
    WithExits,
    ReduceOnly,
}

#[test]
fn takers_of_every_class_fill_the_same_against_the_same_book() {
    let makers = ORDER_FILLS as usize + 4;
    let lots = makers as u64;
    let sweep = |class: Class| {
        let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 2 * makers as u32, 16);
        let taker = r.funded(COUNTERPARTY);
        let other = r.funded(COUNTERPARTY);
        let seller = r.funded(COUNTERPARTY);
        let buyer = match class {
            Class::ReduceOnly => taker,
            Class::Plain | Class::WithExits => other,
        };
        r.trade(0, buyer, seller, MARK, lots);
        let seats = makers_bidding(&mut r, false, makers, MARK);
        let order = ioc(Side::Ask, MARK, lots);
        let sold = match class {
            Class::Plain => r.place_metered(0, taker, order, ORDER_STEPS).unwrap(),
            Class::ReduceOnly => r
                .place_metered(0, taker, reduce_only(order), ORDER_STEPS)
                .unwrap(),
            Class::WithExits => {
                let specs = [stop(1_100)];
                let plan = r.check_exits(0, taker, &order, &specs).unwrap().unwrap();
                let sold = r.place_metered(0, taker, order, ORDER_STEPS).unwrap();
                let attached = r
                    .attach(0, taker, &specs, &plan, sold.resting_order_seq)
                    .unwrap();
                assert!(attached[0].is_ok_and(|handle| handle.is_some()));
                assert_eq!(r.records(), 1, "the order's exit rides on its fills");
                sold
            }
        };
        let fills = r.w.fills.as_slice().to_vec();
        let swept = swept(&r, sold, &fills, &seats);
        (
            swept.answer,
            swept.fills,
            swept.taped,
            swept.book,
            swept.makers,
        )
    };
    let plain = sweep(Class::Plain);
    assert_eq!(
        (plain.0.filled, plain.0.truncated),
        (u64::from(ORDER_FILLS), true)
    );
    for class in [Class::WithExits, Class::ReduceOnly] {
        assert_eq!(
            sweep(class),
            plain,
            "{class:?}: what it was answered, every fill, the tape, the book and every maker"
        );
    }
}

/// `count` seats, each long one lot from `counterparty` with a stop that no resting order
/// meets once the mark is under 990 (`unfillable_stop`), with their handles.
fn unmatched_stops(r: &mut Rig, count: usize, counterparty: u32) -> Vec<(u32, ExitHandle)> {
    (0..count)
        .map(|_| {
            let x = r.funded(10_000);
            (x, unfillable_stop(r, x, counterparty))
        })
        .collect()
}

/// Seat `v`, long `LOTS` from `counterparty` with a stop at 980, and a bid of `LOTS` at 970
/// of `bidder` that its close meets once the mark is at 975.
fn honest_stop(r: &mut Rig, counterparty: u32, bidder: u32) -> u32 {
    let v = r.funded(10_000);
    r.trade(0, v, counterparty, MARK, LOTS);
    r.set(0, v, stop(980)).unwrap().unwrap();
    r.place(0, bidder, limit(Side::Bid, 970, LOTS)).unwrap();
    v
}

#[test]
fn stops_no_resting_order_meets_take_no_fire_step_from_a_stop_behind_them() {
    let mut r = Rig::new(1, 8, 2 * LEDGER_SEATS);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    let stuck = unmatched_stops(&mut r, 8, b);
    let v = honest_stop(&mut r, b, c);
    r.set_mark(0, 975);
    let before: Vec<ExitRecord> = stuck.iter().map(|(x, h)| r.record(*x, *h)).collect();
    let (pass, fills) = r.fire(1);
    assert_eq!(
        (pass.unmatched, pass.fired, pass.placed, pass.filled_lots),
        (8, 1, 1, LOTS),
        "the eight deeper stops are chores, and the one fire goes to the stop behind them"
    );
    assert_eq!((pass.retried, pass.released), (0, 1));
    assert_eq!(fills.len(), 1);
    assert_eq!((fills[0].taker_seat, r.base(v, 0)), (v, 0));
    for ((x, handle), before) in stuck.iter().zip(before) {
        assert_eq!(r.base(*x, 0), 1);
        assert_eq!(
            r.record(*x, *handle),
            ExitRecord {
                region: HeapRegion::Retry.number(),
                next_attempt: r.w.now + RETRY,
                ..before
            },
            "moved to retry and tried no order, its marks as they were"
        );
    }
    assert_eq!(r.lengths(), [0, 0, 0, 0, 8]);
}

#[test]
fn a_pass_whose_chores_are_spent_fires_a_stop_no_resting_order_meets_as_a_step() {
    let mut r = Rig::new(1, 8, 2 * LEDGER_SEATS);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    let stuck = CHORES_PER_PASS + 2;
    unmatched_stops(&mut r, stuck, b);
    let v = honest_stop(&mut r, b, c);
    r.set_mark(0, 975);
    let (pass, fills) = r.fire(1);
    assert_eq!(
        (
            pass.unmatched,
            pass.fired,
            pass.placed,
            pass.filled_lots,
            pass.retried
        ),
        (CHORES_PER_PASS as u32, 1, 1, 0, 1),
        "the chores spent, the next stop takes the step as before and fills nothing"
    );
    assert!(fills.is_empty());
    assert_eq!(r.base(v, 0), LOTS as i64);
    let (pass, _) = r.fire(1);
    assert_eq!(
        (pass.unmatched, pass.fired, pass.filled_lots),
        (1, 1, LOTS),
        "the last chore, then the stop behind"
    );
    assert_eq!(r.base(v, 0), 0);
    assert_eq!(r.lengths(), [0, 0, 0, 0, stuck as u32]);
}

#[test]
fn a_fired_order_walks_past_a_shared_budget_order_it_cannot_fill_and_leaves_it_once_it_fills_behind(
) {
    let (mut r, a, short) = walled_stop(2, 0, 2);
    let house = r.funded(COUNTERPARTY);
    let shared = r.place_shared(0, house, limit(Side::Bid, 950, 1)).unwrap();
    assert_eq!(shared.rested, 1);
    let mut made = Vec::new();
    let pass = r.fire_as(1, stopped(), &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.filled_lots, r.base(a, 0), r.base(short, 0)),
        (2, 0, 0)
    );
    let left: Vec<u32> = r.w.markets[0]
        .resting(Side::Bid)
        .into_iter()
        .map(|bid| bid.seat)
        .collect();
    assert_eq!(left, vec![house], "the shared-budget order still rests");
}

#[test]
fn on_a_reduce_only_market_a_fired_order_passes_the_bids_it_cannot_fill_and_none_rests_again() {
    let (mut r, a, short) = walled_stop(LOTS, FIRED_STEPS - 2, 2);
    r.w.markets[0].params.status = STATUS_REDUCE_ONLY;
    let on_market = Call {
        max_steps: PROGRAM_STEPS,
        trading: Trading::Open.on_market(&r.w.markets[0].params),
        ..Call::default()
    };
    let wall = r.w.markets[0]
        .resting(Side::Bid)
        .into_iter()
        .find(|bid| bid.price == 950)
        .unwrap()
        .seat;
    let mut made = Vec::new();
    let pass = r.fire_as(1, on_market, &mut made).unwrap();
    r.check();
    assert_eq!(
        (pass.placed, pass.filled_lots, r.base(a, 0)),
        (1, 2, LOTS as i64 - 2),
        "the attempt reaches both bids behind"
    );
    let walls = FIRED_STEPS - 2;
    assert_eq!(
        bids_at(&r, 950),
        (walls, walls as u64),
        "the bids it filled behind stay"
    );
    assert_eq!(
        r.place_under(0, wall, limit(Side::Bid, 950, 1), on_market.trading),
        Err(EngineError::MarketReduceOnly),
        "no blocking bid may be posted again while the market is reduce-only"
    );
    let reduce = r
        .place_under(
            0,
            short,
            reduce_only(limit(Side::Bid, 950, 1)),
            on_market.trading,
        )
        .unwrap();
    assert_eq!(reduce.rested, 0, "a reduce-only order never rests");
}

#[test]
fn under_a_stop_the_owners_own_order_still_walks_past_the_bids_it_cannot_fill_and_leaves_them() {
    let (mut r, a, _) = walled_stop(LOTS, FIRED_STEPS + 1, 1);
    let bids = r.w.markets[0].resting(Side::Bid);
    let sold = r
        .place_under(
            0,
            a,
            reduce_only(ioc(Side::Ask, 940, LOTS)),
            Trading::Stopped,
        )
        .unwrap();
    assert_eq!(sold.filled, 1);
    assert_eq!(
        r.w.markets[0].resting(Side::Bid)[..FIRED_STEPS + 1],
        bids[..FIRED_STEPS + 1],
        "a reduce-only order leaves the bids it held back once it fills behind them"
    );
}

/// What one order on market 0 leaves for anyone but its owner to see: the book with its
/// counters, the ledger header, every other seat, the owner's position and money on the
/// market, the fills on the tape, and the order's status.
#[derive(Debug, PartialEq)]
struct LeftBehind {
    book: BookHeader,
    bids: Vec<Order>,
    asks: Vec<Order>,
    header: LedgerHeader,
    others: Vec<Seat>,
    owner: (PerpSlot, i64),
    tape: Vec<Fill>,
    status: PlaceStatus,
}

fn left_behind(r: &Rig, owner: u32, tape: Vec<Fill>, status: PlaceStatus) -> LeftBehind {
    let market = &r.w.markets[0];
    LeftBehind {
        book: market.book,
        bids: market.resting(Side::Bid),
        asks: market.resting(Side::Ask),
        header: r.w.header,
        others: r
            .w
            .seats
            .iter()
            .enumerate()
            .filter(|(at, _)| *at != owner as usize)
            .map(|(_, seat)| *seat)
            .collect(),
        owner: (
            *r.wide(owner).slot(0).unwrap(),
            r.w.seats[owner as usize].collateral,
        ),
        tape,
        status,
    }
}

/// On copies of `book`, the stop of `owner` fired once and, in its place, the owner's own
/// reduce-only market sale of `LOTS` at 940, a next-layout call of `ORDER_STEPS`, both
/// while the exchange matches as `trading` says: what each leaves for others to see, and
/// the copy the owner's sale ran on.
fn by_fire_and_by_owner(book: &Rig, owner: u32, trading: Trading) -> (LeftBehind, LeftBehind, Rig) {
    let mut fired = book.clone();
    let mut tape = Vec::new();
    let mut statuses = Vec::new();
    let call = Call {
        max_steps: PROGRAM_STEPS,
        trading,
        ..Call::default()
    };
    let pass = fired
        .fire_seeing(1, call, |made, outcome| {
            tape.extend_from_slice(made.as_slice());
            statuses.push(outcome.status);
        })
        .unwrap();
    fired.check();
    assert_eq!((pass.placed, statuses.len()), (1, 1), "one fired order");
    let by_fire = left_behind(&fired, owner, tape, statuses[0]);

    let mut owned = book.clone();
    let sold = owned
        .place_metered_under(
            0,
            owner,
            reduce_only(market(Side::Ask, 940, LOTS)),
            ORDER_STEPS,
            trading,
        )
        .unwrap();
    let by_owner = left_behind(
        &owned,
        owner,
        owned.w.fills.as_slice().to_vec(),
        sold.status,
    );
    (by_fire, by_owner, owned)
}

const SAME: &str =
    "the owner's reduce-only order and the fired close leave the same book, seats, tape, status and counters";

#[test]
fn a_wall_under_a_stop_loses_the_same_orders_to_a_fired_close_and_to_a_reduce_only_order() {
    let (walled, a, _) = walled_stop(LOTS, MAX_SKIPS + 1, 2);
    let wall = walled.w.markets[0].resting(Side::Bid);

    let (by_fire, by_owner, owned) = by_fire_and_by_owner(&walled, a, Trading::Stopped);

    assert_eq!(by_owner, by_fire, "{SAME}");
    assert_eq!(by_fire.status, PlaceStatus::RemainderCancelledWalkLimit);
    assert!(by_fire.tape.is_empty(), "nothing on the tape");
    assert_eq!(
        by_fire.bids,
        wall[FIRED_ORDER_REMOVALS..],
        "the first ten each held back go, best first, and the rest stay as they were"
    );
    assert_eq!(
        bids_at(&owned, 950),
        (
            MAX_SKIPS + 1 - FIRED_ORDER_REMOVALS,
            (MAX_SKIPS + 1 - FIRED_ORDER_REMOVALS) as u64
        ),
        "the removed bids' lots are back with their makers"
    );
}

#[test]
fn a_wall_a_close_fills_behind_is_treated_the_same_by_a_fired_close_and_a_reduce_only_order() {
    let wall = 5;
    let (walled, a, short) = walled_stop(LOTS, wall, 2);
    let book = walled.w.markets[0].resting(Side::Bid);

    let (by_fire, by_owner, _) = by_fire_and_by_owner(&walled, a, Trading::Stopped);

    assert_eq!(by_owner, by_fire, "{SAME}");
    let filled: Vec<(u64, u64, u32)> = by_fire
        .tape
        .iter()
        .map(|fill| (fill.price, fill.size, fill.maker_seat))
        .collect();
    assert_eq!(
        filled,
        vec![(940, 1, short); 2],
        "both reducing bids behind the wall fill"
    );
    assert_eq!(
        by_fire.bids,
        book[..wall],
        "the wall it filled behind stays as it was, each bid in its place"
    );
}

#[test]
fn a_shared_order_whose_budget_fills_nothing_is_treated_the_same_by_a_fired_close_and_a_reduce_only_order(
) {
    let (mut book, a, short) = walled_stop(LOTS, 0, 2);
    let house = book.funded(COUNTERPARTY);
    assert_eq!(
        book.place_shared(0, house, limit(Side::Bid, 950, 1))
            .unwrap()
            .rested,
        1
    );
    book.w
        .withdraw(house, Asset::Collateral, COUNTERPARTY)
        .unwrap();

    let (by_fire, by_owner, _) = by_fire_and_by_owner(&book, a, Trading::Open);

    assert_eq!(by_owner, by_fire, "{SAME}");
    assert_eq!(
        by_fire.bids,
        Vec::<Order>::new(),
        "the shared order its budget cannot fill at all leaves the book, whoever meets it, and both bids behind it fill"
    );
    let makers: Vec<u32> = by_fire.tape.iter().map(|fill| fill.maker_seat).collect();
    assert_eq!(makers, vec![short; 2]);
}

#[test]
fn a_fired_order_fills_at_most_its_own_step_budget_and_its_record_is_retried() {
    let lots = 2 * FIRED_FILLS as u64;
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
        (1, FIRED_FILLS as u64, FIRED_FILLS),
        "its ten steps buy six fills"
    );
    assert_eq!(r.base(a, 0), (lots - FIRED_FILLS as u64) as i64);
    assert_eq!((r.exits_of(a), r.lengths()), (1, [0, 0, 0, 0, 1]));

    r.later(RETRY, 940);
    made.clear();
    let again = r.fire_as(1, call, &mut made).unwrap();
    r.check();
    assert_eq!(
        (again.filled_lots, made.len()),
        (FIRED_FILLS as u64, FIRED_FILLS),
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
    assert_eq!(
        (record.executed, record.flags),
        (3, RECORD_BELOW | RECORD_GUARANTEED)
    );

    r.place(0, c, limit(Side::Bid, 940, 2 * LOTS)).unwrap();
    r.later(RETRY, 940);
    let (pass, fills) = r.fire(4);
    assert_eq!(
        (pass.fired, pass.placed, pass.retried),
        (1, 0, 1),
        "two lots left, below the smallest order of three"
    );
    assert!(fills.is_empty());
    assert_eq!(
        r.record(a, handle).flags,
        RECORD_BELOW | RECORD_GUARANTEED | RECORD_UNFILLABLE
    );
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

/// A rig whose order and liquidation calls open places, as the program's do while
/// attached exits are open.
fn with_places(markets: u8, page_slots: u32, heap_cap: u32) -> Rig {
    let mut r = Rig::new(markets, page_slots, heap_cap);
    r.places = true;
    r
}

/// The free slots of the seat's home page.
fn free_on(r: &Rig, seat: u32) -> u32 {
    let header = r.page_header(seat);
    header.capacity - header.live_position - header.live_exit
}

fn refused_for_room<T>(set: &Result<T, EngineError>) -> bool {
    matches!(
        set,
        Err(EngineError::PoolFull
            | EngineError::PoolReserveOnly
            | EngineError::PoolKindLimit
            | EngineError::HeapBestEffortFull
            | EngineError::HeapFull)
    )
}

#[test]
fn a_market_slot_claims_its_two_places_as_it_comes_into_use_and_gives_them_back_as_its_use_ends() {
    let mut r = with_places(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.place(0, b, limit(Side::Ask, MARK, LOTS)).unwrap();
    assert_eq!(
        (r.held_on(b, 0), r.live_exits(b)),
        (EXIT_TAKE_PROFIT | EXIT_STOP_LOSS, 2),
        "a resting order brings its slot into use, with a take profit place and a stop loss place"
    );
    r.place(0, a, ioc(Side::Bid, MARK, LOTS)).unwrap();
    assert_eq!((r.held_on(a, 0), r.live_exits(a)), (3, 2));
    assert_eq!(r.records(), 0, "a place holds no heap entry");
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!((r.base(a, 0), r.base(b, 0)), (0, 0));
    for seat in [a, b] {
        assert_eq!(
            (r.held_on(seat, 0), r.live_exits(seat)),
            (0, 0),
            "the call that ended its use gave both places back"
        );
    }
}

#[test]
fn an_order_whose_page_cannot_hold_its_places_goes_on_without_them_and_a_later_order_claims_them() {
    for (slots, reserve) in [(1, 0), (3, 2)] {
        let mut r = with_places(1, slots, HEAP_CAP);
        let a = r.funded(10_000);
        r.reserve(a, reserve);
        let rested = r.place(0, a, limit(Side::Bid, 900, 1)).unwrap();
        assert_eq!(
            (rested.rested, r.held_on(a, 0), r.live_exits(a)),
            (1, 0, 0),
            "slots {slots}, reserve {reserve}: the order rests and its slot holds no places"
        );
        r.reserve(a, 0);
        r.grow_page(home_page(a).unwrap(), 4);
        r.place(0, a, limit(Side::Bid, 900, 1)).unwrap();
        assert_eq!(
            (r.held_on(a, 0), r.live_exits(a)),
            (3, 2),
            "slots {slots}, reserve {reserve}: the seat's next order on the market claims them once the page has room"
        );
    }
}

#[test]
fn a_seat_whose_places_fill_its_page_never_blocks_another_seat_homed_there_from_opening_a_market() {
    let mut r = with_places(4, 4, HEAP_CAP);
    let hog = r.funded(10_000);
    let other = loop {
        let seat = r.funded(10_000);
        if home_page(seat) == home_page(hog) {
            break seat;
        }
    };
    let first = r.place(0, hog, limit(Side::Bid, 900, 1)).unwrap();
    r.place(1, hog, limit(Side::Bid, 900, 1)).unwrap();
    assert_eq!(free_on(&r, other), 0, "the hog's places fill the page");
    for m in 2..4 {
        let rested = r.place(m, other, limit(Side::Bid, 900, 1)).unwrap();
        assert_eq!((rested.rested, r.held_on(other, m)), (1, 0));
    }
    r.cancel_resting(0, hog, first.resting_order_seq.unwrap());
    assert_eq!(free_on(&r, other), 2);
    r.place(2, other, limit(Side::Bid, 900, 1)).unwrap();
    assert_eq!(
        r.held_on(other, 2),
        3,
        "once the page has room the seat's next order there claims its places"
    );
}

/// Seat `holder` long on market 0, inline or, when `pooled`, in the pool after one lot on
/// each of markets 1 to 4; then the two other seats of its home page bring market slots
/// into use until the page refuses them, and set a pair on market 0 with whatever room is
/// left. Returns the rig, the holder, and how many claims and sets the page refused.
fn crowded(pooled: bool, places: bool) -> (Rig, u32, u32) {
    let mut r = Rig::new(12, 12, HEAP_CAP);
    r.places = places;
    let maker = r.funded(COUNTERPARTY * 100);
    r.grow_page(home_page(maker).unwrap(), 64);
    let holder = r.funded(10_000);
    let mut sharing = Vec::new();
    while sharing.len() < 2 {
        let seat = r.funded(COUNTERPARTY);
        if home_page(seat) == home_page(holder) {
            sharing.push(seat);
        }
    }
    if pooled {
        for m in 1..5 {
            r.trade(m, holder, maker, MARK, 1);
        }
    }
    r.trade(0, holder, maker, MARK, LOTS);
    assert_eq!(r.w.seats[holder as usize].slot_index(0).is_none(), pooled);
    let mut refused = 0;
    for seat in sharing {
        for m in 0..12 {
            if r.place(m, seat, limit(Side::Bid, MARK, 1)).is_err() {
                refused += 1;
                break;
            }
            r.place(m, maker, ioc(Side::Ask, MARK, 1)).unwrap();
        }
        if r.base(seat, 0) > 0 {
            let set = r
                .set_pair(0, seat, [take_profit(1_050), stop(950)])
                .unwrap();
            refused += u32::from(refused_for_room(&set));
        }
    }
    (r, holder, refused)
}

#[test]
fn other_seats_filling_the_page_never_refuse_a_holders_pair_inline_or_in_the_pool() {
    for pooled in [false, true] {
        let (mut r, holder, refused) = crowded(pooled, true);
        assert!(refused > 0, "the page refused the crowd, pooled {pooled}");
        assert!(
            free_on(&r, holder) < 3,
            "no room is left for another market slot"
        );
        let records = r.records();
        let page = r.live_exits(holder);
        let set = r
            .set_pair(0, holder, [take_profit(1_050), stop(950)])
            .unwrap();
        assert!(set.is_ok(), "pooled {pooled}: {set:?}");
        assert_eq!(
            (r.records(), r.live_exits(holder), r.places_on(holder, 0)),
            (records + 2, page, 3),
            "the pair took its two places and its two heap entries, and no new slot"
        );
    }
}

#[test]
fn a_call_that_names_no_home_page_leaves_a_husks_places_to_the_next_call_that_does() {
    let mut r = Rig::new(2, 8, HEAP_CAP);
    r.places = true;
    let a = r.funded(10_000);
    let rested: Vec<u64> = (0..2)
        .map(|m| {
            let placed = r.place(m, a, limit(Side::Bid, 900, 1)).unwrap();
            placed.resting_order_seq.unwrap()
        })
        .collect();
    assert_eq!((r.held_on(a, 0), r.held_on(a, 1)), (3, 3));
    let page = r.live_exits(a);
    for (m, seq) in rested.into_iter().enumerate() {
        r.cancel_order_off_home(m, a, seq).unwrap();
    }
    assert_eq!(
        (r.held_on(a, 0), r.held_on(a, 1), r.live_exits(a)),
        (3, 3, page),
        "both husks keep their places, and the first did not stop the second cancel"
    );
    assert_eq!(
        r.listing(a),
        [true, true, false, false],
        "nor are their slots retagged"
    );
    assert_eq!(r.reap_on(a, 0, 8), 0);
    assert_eq!(
        (r.held_on(a, 0), r.held_on(a, 1), r.live_exits(a)),
        (0, 3, page - 2),
        "a reap gives back the husk of its own market alone, so its work never depends on the seat's other markets"
    );
    assert_eq!(r.reap_on(a, 1, 8), 0);
    assert_eq!((r.held_on(a, 1), r.live_exits(a)), (0, page - 4));
    r.check();
}

#[test]
fn a_pages_kind_limit_never_refuses_a_pair_into_its_places() {
    for places in [true, false] {
        let mut r = Rig::new(1, 8, HEAP_CAP);
        r.places = places;
        let a = r.funded(10_000);
        let b = r.funded(COUNTERPARTY);
        r.trade(0, a, b, MARK, LOTS);
        r.limit_exits(a, 0);
        let set = r.set_pair(0, a, [take_profit(1_050), stop(950)]).unwrap();
        if places {
            assert!(set.is_ok(), "a pair that claims no slot: {set:?}");
        } else {
            assert_eq!(set.err(), Some(EngineError::PoolKindLimit));
        }
    }
}

#[test]
fn without_places_the_same_crowd_refuses_the_holders_pair() {
    for pooled in [false, true] {
        let (mut r, holder, refused) = crowded(pooled, false);
        assert!(refused > 0);
        let set = r
            .set_pair(0, holder, [take_profit(1_050), stop(950)])
            .unwrap();
        assert!(refused_for_room(&set), "pooled {pooled}: {set:?}");
    }
}

#[test]
fn a_seat_spends_its_places_only_on_its_own_pair_of_a_position_it_holds() {
    let mut r = with_places(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.place(0, c, limit(Side::Bid, 900, 1)).unwrap();
    let page = r.live_exits(c);
    assert_eq!((r.held_on(c, 0), page), (3, 2));
    assert!(
        r.set(0, c, stop(850)).unwrap().is_err(),
        "a resting order is no position"
    );
    assert_eq!(
        (r.held_on(c, 0), r.live_exits(c), r.records()),
        (3, page, 0),
        "its places stay placeholders"
    );

    r.trade(0, a, b, MARK, LOTS);
    let page = r.live_exits(a);
    r.set_pair(0, a, [take_profit(1_050), stop(950)])
        .unwrap()
        .unwrap();
    assert_eq!(
        (r.held_on(a, 0), r.taken_on(a, 0), r.live_exits(a)),
        (0, 3, page),
        "the pair took both places and no new slot"
    );
    assert_eq!(
        r.set(0, a, stop(940)).unwrap(),
        Err(EngineError::HeapBestEffortFull),
        "a third exit is best effort and takes none of anyone else's places or entries"
    );
    assert_eq!(r.held_on(b, 0), 3, "the counterparty's places are its own");

    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(
        r.places_on(a, 0),
        3,
        "its stale exits keep the places until they go"
    );
    assert!(
        r.set(0, a, stop(950)).unwrap().is_err(),
        "no exit once the position ended"
    );
    assert_eq!(r.reap(a, 8), 2);
    assert_eq!(
        (r.places_on(a, 0), r.placeholders_of(a), r.live_exits(a)),
        (0, 0, page - 2),
        "the reap gave the places back to placeholders, and the slot's end of use gave them up"
    );
}

#[test]
fn a_place_goes_back_to_a_placeholder_when_its_exit_is_cancelled_or_fired_and_its_handle_is_never_found_again(
) {
    let mut r = with_places(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    let page = r.live_exits(a);
    let [take, part] = r
        .set_pair(0, a, [take_profit(1_050), sized(stop(950), 4)])
        .unwrap()
        .unwrap();
    r.cancel(0, a, take).unwrap().unwrap();
    assert_eq!(
        (
            r.held_on(a, 0),
            r.taken_on(a, 0),
            r.records(),
            r.live_exits(a)
        ),
        (EXIT_TAKE_PROFIT, EXIT_STOP_LOSS, 1, page)
    );
    assert_eq!(
        r.cancel(0, a, take).unwrap(),
        Err(EngineError::ExitNotFound),
        "the cancelled handle names nothing, though its slot is the placeholder now"
    );
    let again = r.set(0, a, take_profit(1_060)).unwrap().unwrap();
    assert_ne!(again, take, "the place is given out under a new handle");
    assert_eq!(
        r.cancel(0, a, take).unwrap(),
        Err(EngineError::ExitNotFound)
    );
    assert_eq!((r.held_on(a, 0), r.live_exits(a)), (0, page));

    crossed_with_bids(&mut r, c, 4);
    r.fire(1);
    assert_eq!(r.base(a, 0), (LOTS - 4) as i64);
    assert_eq!(
        (r.held_on(a, 0), r.taken_on(a, 0), r.live_exits(a)),
        (EXIT_STOP_LOSS, EXIT_TAKE_PROFIT, page),
        "the fixed-size stop closed its lots and gave its place back"
    );
    assert_eq!(
        r.cancel(0, a, part).unwrap(),
        Err(EngineError::ExitNotFound)
    );

    r.set(0, a, stop(930)).unwrap().unwrap();
    r.set_mark(0, 920);
    r.place(0, c, limit(Side::Bid, 920, LOTS)).unwrap();
    r.fire(1);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(
        (r.places_on(a, 0), r.live_exits(a), r.records()),
        (0, 0, 0),
        "the stop closed the position, its stale take profit went, and the places went with the slot's use"
    );
}

#[test]
fn a_placeholder_is_never_found_as_an_exit_by_its_owner_or_anyone_else() {
    let mut r = with_places(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    let placeholders = r.placeholder_handles(a);
    assert_eq!(placeholders.len(), 2);
    for handle in placeholders {
        assert_eq!(
            r.cancel(0, a, handle).unwrap(),
            Err(EngineError::ExitNotFound)
        );
        assert_eq!(
            r.cancel(0, b, handle).unwrap(),
            Err(EngineError::ExitNotFound)
        );
    }
    assert_eq!((r.held_on(a, 0), r.live_exits(a)), (3, 2));
}

#[test]
fn a_takeover_takes_its_places_only_above_the_reserve_and_is_never_refused_for_them() {
    for pooled in [false, true] {
        for (reserve, places) in [(0, 3u8), (8, 0)] {
            let mut r = Rig::new(6, 8, HEAP_CAP);
            let a = r.funded(1_500);
            let b = r.funded(COUNTERPARTY);
            let l = r.funded(COUNTERPARTY);
            r.trade(0, a, b, MARK, LOTS);
            if pooled {
                for m in 1..5 {
                    r.trade(m, l, b, MARK, 1);
                }
            }
            r.places = true;
            r.reserve(l, reserve);
            if reserve > 0 {
                let rested = r.place(5, l, limit(Side::Bid, 900, 1));
                if pooled {
                    assert_eq!(
                        rested.err(),
                        Some(EngineError::PoolReserveOnly),
                        "an order never takes the reserve for a pool slot"
                    );
                } else {
                    rested.unwrap();
                    assert_eq!(
                        r.held_on(l, 5),
                        0,
                        "an order never takes the reserve for its places, nor is refused for them"
                    );
                }
            }
            r.set_mark(0, 800);
            let taken = r.liquidate(0, l, a);
            assert_eq!(
                (taken.status, taken.liquidated),
                (LiquidationStatus::Liquidated, LOTS),
                "pooled {pooled}, reserve {reserve}"
            );
            assert_eq!(r.w.seats[l as usize].slot_index(0).is_none(), pooled);
            assert_eq!(
                (r.held_on(l, 0), r.live_exits(l)),
                (places, places.count_ones()),
                "pooled {pooled}, reserve {reserve}"
            );
        }
    }
}

#[test]
fn a_slot_in_use_before_places_opened_claims_them_with_its_next_order_while_its_list_is_empty() {
    let mut r = Rig::new(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    r.places = true;
    r.trade(0, a, b, MARK, 1);
    assert_eq!(
        (r.held_on(a, 0), r.live_exits(a)),
        (3, 2),
        "the seat's next order claimed the places of its slot already in use"
    );

    let mut r = Rig::new(1, 8, HEAP_CAP);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    r.set_pair(0, a, [take_profit(1_050), stop(950)])
        .unwrap()
        .unwrap();
    r.places = true;
    let page = r.live_exits(a);
    r.trade(0, a, b, MARK, 1);
    assert_eq!(
        (r.held_on(a, 0), r.taken_on(a, 0), r.live_exits(a)),
        (0, 0, page),
        "a list that holds exits claims no places: they stay best effort"
    );
    r.trade(0, b, a, MARK, LOTS + 1);
    assert_eq!(r.reap(a, 8), 2);
    assert_eq!(r.live_exits(a), 0);
    r.trade(0, a, b, MARK, LOTS);
    assert_eq!(
        r.held_on(a, 0),
        3,
        "it came into use again, with its places"
    );
}

#[test]
fn a_page_grow_and_a_heap_grow_keep_every_place_and_every_exit_where_it_is() {
    let mut r = with_places(1, 4, 4);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    let [take, _] = r
        .set_pair(0, a, [take_profit(1_050), stop(950)])
        .unwrap()
        .unwrap();
    r.cancel(0, a, take).unwrap().unwrap();
    r.grow_page(home_page(a).unwrap(), 12);
    r.grow_heap(8);
    assert_eq!(
        (r.held_on(a, 0), r.taken_on(a, 0), r.records()),
        (EXIT_TAKE_PROFIT, EXIT_STOP_LOSS, 1)
    );
    r.set(0, a, take_profit(1_060)).unwrap().unwrap();
    assert_eq!(
        (r.held_on(a, 0), r.taken_on(a, 0), r.live_exits(a)),
        (0, 3, 2)
    );
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.reap(a, 8), 2);
    assert_eq!((r.places_on(a, 0), r.live_exits(a)), (0, 0));
}

/// A step of the crowd property: any seat trades on any market, sets, cancels or reaps
/// its exits on market 0, sets a ladder of best-effort exits there or sends an order there
/// that carries one, the mark moves, bids or asks rest, a pass fires, a seat takes over
/// another's position, the heap or a page grows, or time passes.
#[derive(Clone, Debug)]
enum Crowd {
    Trade {
        seat: usize,
        market: usize,
        buy: bool,
        lots: u64,
    },
    Pair {
        seat: usize,
        take: u64,
        stop: u64,
    },
    Exit {
        seat: usize,
        take_profit: bool,
        away: u64,
    },
    Ladder {
        seat: usize,
        count: usize,
        away: u64,
    },
    Attached {
        seat: usize,
        buy: bool,
        lots: u64,
        count: usize,
        away: u64,
    },
    Cancel {
        seat: usize,
        kind: usize,
    },
    Reap {
        seat: usize,
    },
    Mark(u64),
    Rest {
        bids: bool,
        lots: u64,
    },
    Fire(usize),
    Liquidate {
        liquidator: usize,
        target: usize,
    },
    GrowHeap,
    GrowPage(u32),
    Wait,
}

const CROWD: usize = 15;
const CROWD_SEATS: usize = CROWD + 3;
const CROWD_MARKETS: usize = 6;

/// A seat of the crowd, most often one of the four that share two home pages: seats 0 and
/// 8 (thin, so a fall of the mark can liquidate them) and seats 1 and 9 (rich enough to
/// take them over).
fn crowd_seat() -> impl Strategy<Value = usize> {
    prop_oneof![
        3 => proptest::sample::select(vec![0usize, 8, 1, 9]),
        1 => 0..CROWD,
    ]
}

/// A market, most often market 0, the one with exits.
fn crowd_market() -> impl Strategy<Value = usize> {
    prop_oneof![2 => Just(0usize), 1 => 0..CROWD_MARKETS]
}

fn crowd_step() -> impl Strategy<Value = Crowd> {
    prop_oneof![
        6 => (crowd_seat(), crowd_market(), any::<bool>(), 1..12u64).prop_map(
            |(seat, market, buy, lots)| Crowd::Trade { seat, market, buy, lots }
        ),
        3 => (crowd_seat(), 1..15u64, 1..15u64).prop_map(|(seat, take, stop)| Crowd::Pair {
            seat,
            take,
            stop
        }),
        1 => (crowd_seat(), any::<bool>(), 1..15u64).prop_map(|(seat, take_profit, away)| {
            Crowd::Exit { seat, take_profit, away }
        }),
        3 => (crowd_seat(), 1..=EXITS_PER_CALL, 1..15u64).prop_map(|(seat, count, away)| {
            Crowd::Ladder { seat, count, away }
        }),
        2 => (crowd_seat(), any::<bool>(), 1..12u64, 1..=EXITS_PER_CALL, 1..15u64).prop_map(
            |(seat, buy, lots, count, away)| Crowd::Attached { seat, buy, lots, count, away }
        ),
        1 => (crowd_seat(), 0..2usize).prop_map(|(seat, kind)| Crowd::Cancel { seat, kind }),
        1 => crowd_seat().prop_map(|seat| Crowd::Reap { seat }),
        2 => (70..130u64).prop_map(Crowd::Mark),
        1 => (any::<bool>(), 1..30u64).prop_map(|(bids, lots)| Crowd::Rest { bids, lots }),
        1 => (1..=MAX_FIRES_PER_PASS).prop_map(Crowd::Fire),
        3 => (crowd_seat(), crowd_seat()).prop_map(|(liquidator, target)| Crowd::Liquidate {
            liquidator,
            target
        }),
        1 => Just(Crowd::GrowHeap),
        1 => (1..=HOME_PAGES as u32).prop_map(Crowd::GrowPage),
        1 => Just(Crowd::Wait),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// With places open and a heap of two entries a ledger seat, fifteen seats on pages
    /// of four slots, two seats a page, trade on six markets, set, cancel and reap their
    /// exits, set ladders of up to eight best-effort exits, send orders that carry up to
    /// eight exits, fire, close, flip, and take
    /// each other's positions over, while the heap and the pages grow. An order on market
    /// 0 of a seat whose list there is empty, sent while its home page has the room, leaves
    /// the slot in use holding both its places; a page too full gives none and refuses
    /// nothing. A set of an exit whose place is free, or of a pair whose places both are,
    /// is never refused for room, however many best-effort exits anyone holds. After every
    /// step the heap and the records agree, each list
    /// holds both places or none, every page counts its exits and placeholders, no slot
    /// out of use keeps its places, a seat's list holds at most `EXIT_LIMIT` records and
    /// at most one first of each kind, the heap never holds more than two records a seat
    /// that are not best effort nor more best-effort records than its capacity leaves
    /// beside them, and a handle once cancelled or released is never found again.
    #[test]
    fn with_a_heap_twice_the_ledger_a_holders_pair_is_never_refused_for_room(
        steps in proptest::collection::vec(crowd_step(), 1..80),
    ) {
        let ledger_seats = CROWD_SEATS as u32;
        let mut r = Rig::sized(CROWD_SEATS, CROWD_MARKETS as u8, 4, 2 * ledger_seats, 8);
        r.places = true;
        let maker = r.funded(COUNTERPARTY * 100);
        r.grow_page(home_page(maker).unwrap(), 96);
        let traders: Vec<u32> = (0..CROWD)
            .map(|at| r.funded(if at % 2 == 0 { 2_000 } else { 1_000_000 }))
            .collect();
        let mut handles: Vec<[Option<ExitHandle>; 2]> = vec![[None; 2]; CROWD];
        let mut gone: Vec<(u32, ExitHandle)> = Vec::new();
        for step in steps {
            match step {
                Crowd::Trade { seat, market, buy, lots } => {
                    let trader = traders[seat];
                    let Some(price) = r.mark(market) else { continue };
                    let (side, other) = if buy { (Side::Bid, Side::Ask) } else { (Side::Ask, Side::Bid) };
                    let claimable = market == 0
                        && r.places_on(trader, 0) == 0
                        && !r.listed(trader).iter().any(|record| record.market == 0)
                        && free_on(&r, trader) >= 3;
                    if let Ok(placed) = r.place(market, trader, limit(side, price, lots)) {
                        let in_use = r.base(trader, 0) != 0 || placed.rested > 0;
                        prop_assert!(
                            !claimable || !in_use || r.places_on(trader, 0) == 3,
                            "an order claims the places its page can give"
                        );
                        if placed.rested > 0 {
                            let _ = r.place(market, maker, ioc(other, price, placed.rested));
                        }
                    }
                }
                Crowd::Pair { seat, take, stop: away } => {
                    let trader = traders[seat];
                    let Some(mark) = r.mark(0) else { continue };
                    let base = r.base(trader, 0);
                    let (take_at, stop_at) = if base > 0 {
                        (mark + take * 10, mark - away * 10)
                    } else {
                        (mark - take * 10, mark + away * 10)
                    };
                    let free = r.places_free(trader, 0);
                    let set = r.set_pair(0, trader, [take_profit(take_at), stop(stop_at)]).unwrap();
                    if base != 0 {
                        prop_assert!(free != 3 || !refused_for_room(&set), "{set:?}");
                    }
                    if let Ok([one, two]) = set {
                        handles[seat] = [Some(one), Some(two)];
                    }
                }
                Crowd::Exit { seat, take_profit: profit, away } => {
                    let trader = traders[seat];
                    let Some(mark) = r.mark(0) else { continue };
                    let base = r.base(trader, 0);
                    let above = profit == (base > 0);
                    let trigger = if above { mark + away * 10 } else { mark - away * 10 };
                    let spec = if profit { take_profit(trigger) } else { stop(trigger) };
                    let free = r.places_free(trader, 0);
                    let set = r.set(0, trader, spec).unwrap();
                    if base != 0 && free & spec.kind != 0 {
                        prop_assert!(!refused_for_room(&set), "{set:?}");
                    }
                    if let Ok(handle) = set {
                        handles[seat][usize::from(!profit)] = Some(handle);
                    }
                }
                Crowd::Ladder { seat, count, away } => {
                    let trader = traders[seat];
                    let Some(mark) = r.mark(0) else { continue };
                    let long = r.base(trader, 0) > 0;
                    let specs: Vec<ExitSpec> = (0..count as u64)
                        .map(|at| {
                            let step = (away + at) * 10;
                            let (above, below) = (mark + step, mark - step);
                            if at % 2 == 0 {
                                sized(take_profit(if long { above } else { below }), 1)
                            } else {
                                sized(stop(if long { below } else { above }), 1)
                            }
                        })
                        .collect();
                    let owner = r.w.key(trader);
                    let set = r.set_all_as(0, trader, owner, &specs).unwrap();
                    prop_assert!(set != Err(EngineError::InvariantBroken), "{set:?}");
                }
                Crowd::Attached { seat, buy, lots, count, away } => {
                    let trader = traders[seat];
                    let Some(price) = r.mark(0) else { continue };
                    let side = if buy { Side::Bid } else { Side::Ask };
                    let specs: Vec<ExitSpec> = (0..count as u64)
                        .map(|at| {
                            let step = (away + at) * 10;
                            let (above, below) = (price + step, price - step);
                            if at % 2 == 0 {
                                take_share(if buy { above } else { below }, 2_000)
                            } else {
                                stop(if buy { below } else { above })
                            }
                        })
                        .collect();
                    let broken = EngineError::InvariantBroken;
                    let sent = r.place_with_exits(0, trader, limit(side, price, lots), &specs);
                    prop_assert!(sent != Err(broken) && sent != Ok(Err(broken)), "{sent:?}");
                }
                Crowd::Cancel { seat, kind } => {
                    let trader = traders[seat];
                    if let Some(handle) = handles[seat][kind].take() {
                        let cancelled = r.cancel(0, trader, handle).unwrap();
                        prop_assert!(cancelled.is_ok() || cancelled == Err(EngineError::ExitNotFound));
                        gone.push((trader, handle));
                    }
                }
                Crowd::Reap { seat } => {
                    let _ = r.reap(traders[seat], 32);
                }
                Crowd::Mark(tens) => r.set_mark(0, tens * 10),
                Crowd::Rest { bids, lots } => {
                    let Some(price) = r.mark(0) else { continue };
                    let side = if bids { Side::Bid } else { Side::Ask };
                    let _ = r.place(0, maker, limit(side, price, lots));
                }
                Crowd::Fire(max) => {
                    let _ = r.fire(max);
                }
                Crowd::Liquidate { liquidator, target } => {
                    let (l, t) = (traders[liquidator], traders[target]);
                    if l == t {
                        continue;
                    }
                    let held = r.base(t, 0);
                    if held != 0 {
                        r.set_mark(0, if held > 0 { 700 } else { 1_300 });
                    }
                    let _ = r.try_liquidate(0, l, t);
                }
                Crowd::GrowHeap => r.grow_heap(4),
                Crowd::GrowPage(page) => {
                    let slots = r.pages[(page - 1) as usize].len();
                    let capacity = ((slots * 8 - Pool::byte_len(0).unwrap()) / POOL_SLOT_SIZE) as u32;
                    r.grow_page(page, capacity + 4);
                }
                Crowd::Wait => {
                    let Some(mark) = r.mark(0) else { continue };
                    r.later(RETRY, mark);
                }
            }
            let (records, best_effort, capacity) = r.heap_counts();
            prop_assert!(records - best_effort <= 2 * ledger_seats);
            prop_assert!(best_effort <= capacity.saturating_sub(2 * ledger_seats));
            for trader in traders.iter().chain([&maker]) {
                let (counted, chained) = r.pooled(*trader);
                prop_assert_eq!(counted, chained);
                let on_zero = r.listed(*trader).iter().filter(|record| record.market == 0).count();
                prop_assert!(on_zero <= usize::from(EXIT_LIMIT));
                let firsts = r.firsts_on(*trader, 0);
                for kind in [EXIT_TAKE_PROFIT, EXIT_STOP_LOSS] {
                    prop_assert!(firsts.iter().filter(|first| **first == kind).count() <= 1);
                }
            }
        }
        for (trader, handle) in gone {
            let cancelled = r.cancel(0, trader, handle).unwrap();
            prop_assert_eq!(cancelled, Err(EngineError::ExitNotFound));
        }
    }
}

const LEDGER_SEATS: u32 = 24;
const RECORD_MARKET: usize = 110;

/// Seat 2 long `LOTS` on market 0, with pages of 32 slots and a heap that leaves
/// `best_effort` entries beyond two a ledger seat; its counterparty; and the bidder.
fn long_with_room(best_effort: u32) -> (Rig, u32, u32, u32) {
    let mut r = Rig::new(1, 32, 2 * LEDGER_SEATS + best_effort);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    (r, a, b, c)
}

/// A take profit on `share_bps` of what its order fills.
fn take_share(trigger: u64, share_bps: u16) -> ExitSpec {
    ExitSpec {
        flags: 0,
        share_bps,
        ..take_profit(trigger)
    }
}

type Attached = (PlaceOutcome, [Option<ExitHandle>; EXITS_PER_CALL]);
type Seen = (PlaceOutcome, [AttachedExit; EXITS_PER_CALL]);

impl Rig {
    fn set_all(&mut self, seat: u32, specs: &[ExitSpec]) -> [Option<ExitHandle>; EXITS_PER_CALL] {
        let owner = self.w.key(seat);
        self.set_all_as(0, seat, owner, specs).unwrap().unwrap()
    }

    /// The seat's order on market `m` with the exits `specs` riding on it, as one call:
    /// judged before the order runs, given to what it did once it has. A refusal before
    /// the order runs places nothing.
    fn place_with_exits(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        specs: &[ExitSpec],
    ) -> EngineResult<Result<Attached, EngineError>> {
        let placed = self.place_with_exits_seen(m, seat, order, specs)?;
        Ok(placed.map(|(placed, outcomes)| (placed, outcomes.map(|seen| seen.ok().flatten()))))
    }

    /// `place_with_exits`, with what became of each spec, refusals included.
    fn place_with_exits_seen(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        specs: &[ExitSpec],
    ) -> EngineResult<Result<Seen, EngineError>> {
        let plan = match self.check_exits(m, seat, &order, specs)? {
            Ok(plan) => plan,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let placed = self.place(m, seat, order)?;
        let outcomes = self.attach(m, seat, specs, &plan, placed.resting_order_seq)?;
        Ok(Ok((placed, outcomes)))
    }

    /// Judges the exits `specs` of the seat's `order` before it runs.
    fn check_exits(
        &mut self,
        m: usize,
        seat: u32,
        order: &NewOrder,
        specs: &[ExitSpec],
    ) -> EngineResult<Result<AttachPlan, EngineError>> {
        let key = self.w.key(seat);
        let mark = self.mark(m);
        let now = self.w.now;
        let plan = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            if self.places {
                store.open_places();
            }
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[m].as_mut();
            let parents = Parents::of(&view, now);
            check_attached(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader { seat, owner: &key },
                order,
                specs,
                Some(&parents),
            )?
        };
        self.check();
        Ok(plan)
    }

    /// Gives the exits `specs`, judged as `plan`, to what the seat's order did.
    fn attach(
        &mut self,
        m: usize,
        seat: u32,
        specs: &[ExitSpec],
        plan: &AttachPlan,
        resting: Option<u64>,
    ) -> EngineResult<[AttachedExit; EXITS_PER_CALL]> {
        let key = self.w.key(seat);
        let outcomes = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            if self.places {
                store.open_places();
            }
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let mut view = self.w.markets[m].as_mut();
            attach_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &mut view,
                Trader { seat, owner: &key },
                specs,
                plan,
                resting,
            )?
        };
        self.check();
        Ok(outcomes)
    }

    fn cancel_resting(&mut self, m: usize, seat: u32, order_seq: u64) {
        let key = self.w.key(seat);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        if self.places {
            store.open_places();
        }
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cancel_order(
            &mut ledger,
            &mut view,
            Some(&mut store),
            Trader { seat, owner: &key },
            order_seq,
        )
        .unwrap();
        self.check();
    }

    /// `audit_heap_range` over the heap of market 0, with the bodies of the pages.
    fn audit_range(
        &mut self,
        region: HeapRegion,
        cursor: u32,
        count: u16,
    ) -> EngineResult<HeapAudited> {
        let pages = &self.pages;
        let heap = HeapReader::open(&self.heap).unwrap();
        audit_heap_range(&heap, region, cursor, count, 0, |seat, handle| {
            let page = &pages[(home_page(seat)? - 1) as usize];
            exit_body_of(bytemuck::cast_slice(page), handle, seat)
        })
    }
}

#[test]
fn a_position_holds_eight_exits_of_any_mix_and_a_ninth_is_refused() {
    let (mut r, a, _, _) = long_with_room(16);
    let eight = [
        take_profit(1_050),
        stop(950),
        sized(take_profit(1_100), 3),
        sized(take_profit(1_150), 3),
        sized(stop(930), 2),
        sized(stop(900), 2),
        sized(take_profit(1_200), 1),
        sized(stop(850), 1),
    ];
    let set = r.set_all(a, &eight);
    assert!(set.iter().all(Option::is_some));
    assert_eq!(
        (r.records(), r.exits_of(a), r.heap_counts().1),
        (8, 8, 6),
        "the first take profit and the first stop loss are not best effort"
    );
    for spec in [take_profit(1_300), stop(800)] {
        assert_eq!(r.set(0, a, spec).unwrap(), Err(EngineError::ExitLimit));
    }
    r.cancel(0, a, set[7].unwrap()).unwrap().unwrap();
    r.set(0, a, stop(800)).unwrap().unwrap();
    assert_eq!(
        r.set(0, a, take_profit(1_300)).unwrap(),
        Err(EngineError::ExitLimit)
    );
}

#[test]
fn take_profits_at_different_prices_ladder_out_on_their_own_and_the_last_clips_to_what_is_left() {
    let (mut r, a, _, c) = long_with_room(8);
    r.set_all(
        a,
        &[
            sized(take_profit(1_050), 4),
            sized(take_profit(1_100), 4),
            sized(take_profit(1_150), 4),
            stop(900),
        ],
    );
    for (price, left) in [(1_050, 6), (1_100, 2), (1_150, 0)] {
        r.place(0, c, limit(Side::Bid, price, LOTS)).unwrap();
        r.set_mark(0, price + 10);
        let (pass, _) = r.fire(4);
        assert_eq!(pass.fired, 1, "one rung at {price}");
        assert_eq!(r.base(a, 0), left);
    }
    assert_eq!(
        (r.records(), r.exits_of(a), r.heap_counts().1),
        (0, 0, 0),
        "the last rung closed the position and took the stop with it"
    );
}

#[test]
fn several_stop_losses_fire_on_their_own_and_the_one_that_closes_takes_every_other_exit_with_it() {
    let (mut r, a, _, c) = long_with_room(8);
    r.set_all(
        a,
        &[
            sized(stop(950), 3),
            sized(stop(930), 3),
            stop(900),
            take_profit(1_100),
            sized(take_profit(1_200), 2),
        ],
    );
    crossed_with_bids(&mut r, c, 3);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots, r.base(a, 0)), (1, 3, 7));
    r.place(0, c, limit(Side::Bid, 880, LOTS)).unwrap();
    r.set_mark(0, 890);
    let (pass, _) = r.fire(4);
    assert_eq!(
        pass.filled_lots, 7,
        "the stops at 930 and 900 sold the rest"
    );
    assert_eq!(r.base(a, 0), 0);
    assert_eq!((r.records(), r.exits_of(a), r.heap_counts().1), (0, 0, 0));
}

#[test]
fn best_effort_exits_never_take_the_heap_room_that_keeps_every_seats_pair() {
    let (mut r, a, b, _) = long_with_room(2);
    r.set_all(
        a,
        &[
            take_profit(1_050),
            stop(950),
            sized(take_profit(1_100), 1),
            sized(stop(900), 1),
        ],
    );
    assert_eq!(r.heap_counts(), (4, 2, 2 * LEDGER_SEATS + 2));
    assert_eq!(
        r.set(0, a, sized(stop(920), 1)).unwrap(),
        Err(EngineError::HeapBestEffortFull),
        "the best-effort room is spent"
    );
    r.set_pair(0, b, [take_profit(950), stop(1_050)])
        .unwrap()
        .unwrap();
    assert_eq!(
        r.set(0, b, sized(stop(1_100), 1)).unwrap(),
        Err(EngineError::HeapBestEffortFull)
    );
    let mut holders = 0;
    while r.w.header.free_head < LEDGER_SEATS {
        let d = r.funded(10_000);
        r.trade(0, d, b, MARK, 1);
        r.set_pair(0, d, [take_profit(1_050), stop(950)])
            .unwrap()
            .unwrap();
        holders += 1;
    }
    assert_eq!(
        r.heap_counts().0,
        6 + 2 * holders,
        "every seat of the ledger set its pair beside the best-effort exits"
    );
}

#[test]
fn a_best_effort_exit_never_takes_the_reserve_of_its_page_and_a_pair_into_places_needs_none() {
    let mut r = with_places(1, 8, 2 * LEDGER_SEATS + 8);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    let free = free_on(&r, a);
    r.reserve(a, free);
    r.set_pair(0, a, [take_profit(1_050), stop(950)])
        .unwrap()
        .unwrap();
    assert_eq!(
        r.set(0, a, sized(stop(900), 1)).unwrap(),
        Err(EngineError::PoolReserveOnly),
        "the reserve keeps its slots for takeovers"
    );
    r.reserve(a, 0);
    r.set(0, a, sized(stop(900), 1)).unwrap().unwrap();
    assert_eq!(r.heap_counts().1, 1);
}

#[test]
fn closes_in_one_pass_release_at_most_their_budget_of_other_exits_and_the_rest_wait_to_be_reaped() {
    let mut r = Rig::new(1, 32, 2 * LEDGER_SEATS + 16);
    let x = r.funded(10_000);
    let y = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, x, b, MARK, LOTS);
    r.trade(0, y, b, MARK, LOTS);
    let mut ladder = vec![stop(950), take_profit(1_050)];
    ladder.extend((0..6).map(|at| sized(take_profit(1_100 + 50 * at), 1)));
    for seat in [x, y] {
        r.set_all(seat, &ladder);
    }
    assert_eq!(r.records(), 16);
    crossed_with_bids(&mut r, c, 2 * LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots), (2, 2 * LOTS));
    assert_eq!(pass.released, 2 + COMPANIONS_PER_PASS as u32);
    assert_eq!(r.records(), 14 - COMPANIONS_PER_PASS as u32);
    assert_eq!(r.reap(x, 8) + r.reap(y, 8), 14 - COMPANIONS_PER_PASS as u32);
    assert_eq!(r.heap_counts(), (0, 0, 2 * LEDGER_SEATS + 16));
}

#[test]
fn an_exit_a_close_left_behind_never_fires_on_the_next_position_of_its_seat() {
    let mut r = Rig::new(1, 32, 2 * LEDGER_SEATS + 16);
    let x = r.funded(10_000);
    let y = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, x, b, MARK, LOTS);
    r.trade(0, y, b, MARK, LOTS);
    let mut ladder = vec![stop(950), take_profit(1_050)];
    ladder.extend((0..6).map(|at| sized(take_profit(1_100 + 50 * at), 1)));
    for seat in [x, y] {
        r.set_all(seat, &ladder);
    }
    crossed_with_bids(&mut r, c, 2 * LOTS);
    r.fire(4);
    let left = r.records();
    assert_eq!(left, 14 - COMPANIONS_PER_PASS as u32);
    for seat in [x, y] {
        r.trade(0, seat, b, 940, LOTS);
    }
    r.set_mark(0, 1_400);
    r.place(0, c, limit(Side::Bid, 1_400, 2 * LOTS)).unwrap();
    let (pass, fills) = r.fire(4);
    assert_eq!((pass.placed, pass.released), (0, left));
    assert!(
        fills.is_empty(),
        "the take profits died with the position they were set on"
    );
    assert_eq!((r.base(x, 0), r.base(y, 0)), (LOTS as i64, LOTS as i64));
    assert_eq!(r.heap_counts(), (0, 0, 2 * LEDGER_SEATS + 16));
}

#[test]
fn a_fired_exit_never_fills_against_its_owners_own_resting_order_and_takes_that_orders_exits_with_it(
) {
    let (mut r, a, _, c) = long_with_room(8);
    r.set(0, a, stop(950)).unwrap().unwrap();
    let (placed, _) = r
        .place_with_exits(0, a, limit(Side::Bid, 950, 1), &[stop(900)])
        .unwrap()
        .unwrap();
    assert!(placed.resting_order_seq.is_some());
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, fills) = r.fire(4);
    assert!(fills.iter().all(|fill| fill.maker_seat == c), "{fills:?}");
    assert_eq!((pass.placed, pass.filled_lots, r.base(a, 0)), (1, LOTS, 0));
    assert_eq!(
        r.records(),
        0,
        "the order the stop removed took its exit with it"
    );
}

#[test]
fn exits_sent_with_an_order_cover_what_it_filled_at_once() {
    let (mut r, a, b, c) = long_with_room(8);
    r.place(0, b, limit(Side::Ask, MARK, LOTS)).unwrap();
    let specs = [
        stop(950),
        take_share(1_050, 5_000),
        take_share(1_100, 5_000),
    ];
    let (placed, handles) = r
        .place_with_exits(0, a, ioc(Side::Bid, MARK, LOTS), &specs)
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, r.base(a, 0)), (LOTS, 2 * LOTS as i64));
    let stop_record = r.record(a, handles[0].unwrap());
    assert_eq!(
        (stop_record.share_bps, stop_record.cum),
        (10_000, LOTS as u32),
        "a whole exit sent with an order covers what the order filled, not the position"
    );
    assert_ne!(stop_record.flags & RECORD_PARENT_DONE, 0);
    assert_eq!(r.records(), 3);

    r.place(0, c, limit(Side::Bid, 1_050, LOTS)).unwrap();
    r.set_mark(0, 1_060);
    let (pass, _) = r.fire(4);
    assert_eq!(pass.filled_lots, 5, "half of what the order filled");
    assert_eq!(r.base(a, 0), 15);
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!(
        pass.filled_lots, LOTS,
        "the stop sells what its order filled, never the lots held before it"
    );
    assert_eq!(r.base(a, 0), 5);
}

#[test]
fn exits_sent_with_an_order_that_rests_arm_only_as_it_fills_and_cover_the_part_filled() {
    let (mut r, a, b, c) = long_with_room(8);
    r.place(0, b, limit(Side::Ask, MARK, 4)).unwrap();
    let (placed, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, MARK, LOTS), &[stop(950)])
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, placed.rested), (4, 6));
    let handle = handles[0].unwrap();
    let record = r.record(a, handle);
    assert_eq!((record.cum, record.flags & RECORD_PARENT_DONE), (4, 0));

    let d = r.funded(COUNTERPARTY);
    r.place(0, d, ioc(Side::Ask, MARK, 3)).unwrap();
    assert_eq!(r.record(a, handle).cum, 7, "a maker fill arms its part");
    r.cancel_resting(0, a, placed.resting_order_seq.unwrap());

    crossed_with_bids(&mut r, c, 3 * LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!(
        pass.filled_lots, 7,
        "the part filled, of the order that is gone"
    );
    assert_eq!(r.base(a, 0), LOTS as i64);
    assert_eq!((r.records(), r.heap_counts().1), (0, 0));
}

#[test]
fn exits_sent_with_an_order_that_never_fills_hold_nothing_once_the_order_is_gone() {
    for way in ["cancel", "expiry", "self-trade", "liquidation"] {
        let (mut r, _, b, _) = long_with_room(8);
        let a = r.funded(2_000);
        r.trade(0, a, b, MARK, LOTS);
        let before = (r.records(), r.live_exits(a), r.heap_counts().1);
        let order = NewOrder {
            expiry: r.w.now + 5,
            ..limit(Side::Bid, 990, 1)
        };
        let (placed, _) = r
            .place_with_exits(0, a, order, &[stop(850), take_profit(1_100)])
            .unwrap()
            .unwrap();
        assert_eq!(placed.filled, 0);
        assert_eq!(r.records(), 2, "{way}: waiting for a fill");
        let seq = placed.resting_order_seq.unwrap();
        match way {
            "cancel" => r.cancel_resting(0, a, seq),
            "expiry" => r.later(10, MARK),
            "self-trade" => {
                r.place(0, a, limit(Side::Ask, 990, 1)).unwrap();
            }
            _ => {
                r.set_mark(0, 700);
                let l = r.funded(COUNTERPARTY);
                let taken = r.liquidate(0, l, a);
                assert_eq!(
                    (taken.status, taken.orders_cancelled),
                    (LiquidationStatus::Liquidated, 1)
                );
            }
        }
        assert_eq!(r.reap(a, 8), 2, "{way}");
        assert_eq!(
            (r.records(), r.live_exits(a), r.heap_counts().1),
            before,
            "{way}: nothing lasting"
        );
    }
}

#[test]
fn exits_sent_with_an_order_that_has_not_filled_never_fire() {
    let (mut r, a, _, c) = long_with_room(8);
    let (placed, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 900, 1), &[stop(850)])
        .unwrap()
        .unwrap();
    let handle = handles[0].unwrap();
    r.place(0, c, limit(Side::Bid, 800, LOTS)).unwrap();
    r.set_mark(0, 840);
    let (pass, fills) = r.fire(4);
    assert!(fills.is_empty(), "nothing filled, so nothing is sold");
    assert_eq!((pass.filled_lots, r.base(a, 0)), (0, LOTS as i64));
    assert_eq!(r.record(a, handle).executed, 0);
    r.cancel_resting(0, a, placed.resting_order_seq.unwrap());
    assert_eq!(r.reap(a, 8), 1);
}

/// Seat `a` long with a stop at 950 behind `waiting` flat seats, each resting a bid at 900
/// that carries a stop at 990, so once the mark falls to 940 the waiting stops are the
/// deeper roots; and the bidder at 940.
fn live_stop_behind_waiting(waiting: usize) -> (Rig, u32, u32) {
    let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 8, 16);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    r.set(0, a, stop(950)).unwrap().unwrap();
    for _ in 0..waiting {
        let w = r.funded(10_000);
        r.place_with_exits(0, w, limit(Side::Bid, 900, 1), &[stop(990)])
            .unwrap()
            .unwrap();
    }
    crossed_with_bids(&mut r, c, LOTS);
    (r, a, c)
}

/// The entries the heap holds in all its regions.
fn entries(r: &mut Rig) -> u32 {
    r.lengths().iter().sum()
}

/// The entries in `region`.
fn entries_in(r: &mut Rig, region: HeapRegion) -> u32 {
    let at = HeapRegion::ALL
        .iter()
        .position(|other| *other == region)
        .unwrap();
    r.lengths()[at]
}

#[test]
fn exits_waiting_for_their_order_take_no_fire_step_from_a_live_stop_behind_them() {
    let (mut r, a, _) = live_stop_behind_waiting(3);
    assert_eq!(
        (entries(&mut r), r.records()),
        (1, 4),
        "only the live stop holds an entry"
    );
    let (pass, fills) = r.fire(1);
    assert_eq!(
        (pass.fired, pass.retried, r.base(a, 0)),
        (1, 0, 0),
        "the one step closed the live stop"
    );
    assert_eq!(fills.len(), 1);
    assert!(pass.saturated, "the pass took every step it was given");
    assert_eq!((entries(&mut r), r.records()), (0, 3));
    r.later(RETRY, 940);
    let (pass, fills) = r.fire(4);
    assert!(fills.is_empty());
    assert_eq!(pass, ExitPass::default(), "a waiting record is never due");
}

#[test]
fn every_kind_of_work_beside_the_fires_shares_one_budget_a_pass() {
    let mut r = Rig::with_book(1, 32, 2 * LEDGER_SEATS + 16, 16);
    let x = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, x, b, MARK, LOTS);
    let mut ladder = vec![stop(950), take_profit(1_050)];
    ladder.extend((0..6).map(|at| sized(take_profit(1_100 + 50 * at), 1)));
    r.set_all(x, &ladder);
    let gone: Vec<u32> = (0..STALE_POPS_PER_PASS)
        .map(|_| {
            let y = r.funded(10_000);
            r.trade(0, y, b, MARK, 1);
            r.set(0, y, stop(990)).unwrap().unwrap();
            r.trade(0, b, y, MARK, 1);
            y
        })
        .collect();
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, _) = r.fire(4);
    let companions = CHORES_PER_PASS - STALE_POPS_PER_PASS;
    assert_eq!(
        (pass.fired, pass.released as usize),
        (1, STALE_POPS_PER_PASS + 1 + companions),
        "the stale pops leave room for only part of the closed position's other exits"
    );
    assert_eq!(r.base(x, 0), 0);
    assert!(gone.iter().all(|y| r.exits_of(*y) == 0));
    assert_eq!(
        r.reap(x, ladder.len()) as usize,
        ladder.len() - 1 - companions,
        "the rest wait to be reaped"
    );
}

#[test]
fn a_crowd_of_waiting_exits_on_a_full_side_never_keeps_a_live_stop_from_firing() {
    const CROWD: usize = 41;
    let mut r = Rig::sized(96, 1, 32, 2 * 96 + 16, ORDERS_PER_SIDE);
    r.w.markets[0].params.max_open_orders = MAX_OPEN_ORDERS as u16;
    let v = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, v, b, MARK, LOTS);
    r.set(0, v, stop(950)).unwrap().unwrap();
    for _ in 0..CROWD {
        let w = r.funded(10_000);
        r.place_with_exits(0, w, limit(Side::Bid, 900, 1), &[stop(990)])
            .unwrap()
            .unwrap();
    }
    crossed_with_bids(&mut r, c, LOTS);
    fill_the_bids(&mut r, 800);

    let (pass, _) = r.fire(4);

    assert_eq!(
        (pass.fired, r.base(v, 0)),
        (1, 0),
        "the first pass fires the live stop, whatever waits beside it"
    );
    assert_eq!(
        entries(&mut r),
        0,
        "none of the waiting records holds an entry"
    );
    assert_eq!(r.records(), CROWD as u32);
}

/// Seat `a` long with a take profit share of `share_bps` riding on a bid of 4 lots at 990
/// that filled nothing.
fn carried_and_unfilled(share_bps: u16) -> (Rig, u32, u32, u32, u64, ExitHandle) {
    let (mut r, a, b, c) = long_with_room(8);
    let (placed, handles) = r
        .place_with_exits(
            0,
            a,
            limit(Side::Bid, 990, 4),
            &[take_share(1_100, share_bps)],
        )
        .unwrap()
        .unwrap();
    let seq = placed.resting_order_seq.unwrap();
    (r, a, b, c, seq, handles[0].unwrap())
}

fn resting_flags(r: &Rig, side: Side, seq: u64) -> u8 {
    r.w.markets[0]
        .resting(side)
        .iter()
        .find(|order| order.sequence == seq)
        .expect("the order rests")
        .flags
}

#[test]
fn an_exit_on_an_order_that_filled_nothing_holds_no_heap_entry_but_marks_its_order() {
    let (mut r, a, _, _, seq, handle) = carried_and_unfilled(5_000);
    assert_ne!(resting_flags(&r, Side::Bid, seq) & ORDER_FLAG_ATTACHED, 0);
    let record = r.record(a, handle);
    assert_eq!((record.cum, record.parent_price), (0, 990));
    assert_eq!(entries(&mut r), 0, "a waiting record holds no heap entry");
    assert_eq!(record.region, 0);
    assert_eq!(r.records(), 1, "and keeps its reservation");
    assert_eq!(view_of(&r.views(a), handle).state, EXIT_VIEW_WAITING);
}

#[test]
fn a_fill_of_its_order_arms_a_waiting_exit_and_the_next_pass_fires_it() {
    let (mut r, a, b, c, _, handle) = carried_and_unfilled(5_000);
    assert_eq!(entries(&mut r), 0, "nothing filled, nothing armed");
    r.place(0, b, ioc(Side::Ask, 990, 4)).unwrap();
    assert_eq!(r.record(a, handle).cum, 4);
    assert_eq!(
        (entries_in(&mut r, HeapRegion::ExitAbove), entries(&mut r)),
        (1, 1)
    );
    let view = view_of(&r.views(a), handle);
    assert_eq!((view.state, view.armed), (EXIT_VIEW_ARMED, 2));

    r.set_mark(0, 1_100);
    r.place(0, c, limit(Side::Bid, 1_100, 2)).unwrap();
    let (pass, _) = r.fire(4);
    assert_eq!((pass.fired, pass.filled_lots), (1, 2));
}

#[test]
fn a_take_profit_that_closed_what_its_order_filled_waits_out_of_the_heap_until_the_order_fills_again(
) {
    let (mut r, a, b, c) = long_with_room(8);
    let (placed, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 960, 4), &[take_share(1_050, 10_000)])
        .unwrap()
        .unwrap();
    let seq = placed.resting_order_seq.unwrap();
    let handle = handles[0].unwrap();
    r.place(0, b, ioc(Side::Ask, 960, 2)).unwrap();
    r.place(0, c, limit(Side::Bid, 1_050, 2)).unwrap();
    r.set_mark(0, 1_050);
    let (pass, _) = r.fire(1);
    assert_eq!((pass.filled_lots, r.base(a, 0)), (2, LOTS as i64));
    assert_ne!(
        resting_flags(&r, Side::Bid, seq) & ORDER_FLAG_ATTACHED,
        0,
        "the order still rests"
    );
    assert_eq!(entries(&mut r), 0, "the used up record left the heap");
    assert_eq!(r.records(), 1);
    assert_eq!(view_of(&r.views(a), handle).state, EXIT_VIEW_WAITING);

    r.set_mark(0, MARK);
    r.place(0, b, ioc(Side::Ask, 960, 2)).unwrap();
    assert_eq!(entries(&mut r), 1, "the refill armed it again");
    r.place(0, c, limit(Side::Bid, 1_050, 2)).unwrap();
    r.set_mark(0, 1_050);
    let (pass, _) = r.fire(1);
    assert_eq!((pass.filled_lots, r.base(a, 0)), (2, LOTS as i64));
    assert_eq!(
        (r.records(), entries(&mut r)),
        (0, 0),
        "the order is used up, and so is its exit"
    );
}

/// `spec` on `share_bps` of what its order fills.
fn shared_of(spec: ExitSpec, share_bps: u16) -> ExitSpec {
    ExitSpec {
        flags: 0,
        share_bps,
        ..spec
    }
}

#[test]
fn a_replacement_of_a_waiting_exit_is_a_standalone_exit_armed_at_once() {
    let (mut r, a, _, c) = long_with_room(8);
    let (_, handles) = r
        .place_with_exits(
            0,
            a,
            limit(Side::Bid, 990, 4),
            &[shared_of(stop(950), 10_000)],
        )
        .unwrap()
        .unwrap();
    let carried = handles[0].unwrap();
    let replaced = r.replace(0, a, carried, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.cancel(0, a, carried).unwrap(),
        Err(EngineError::ExitNotFound)
    );
    assert_eq!(entries_in(&mut r, HeapRegion::ExitBelow), 1);
    let record = r.record(a, replaced);
    assert_eq!(
        (record.parent_seq, record.share_bps, record.parent_price),
        (0, 0, 0)
    );
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, fills) = r.fire(1);
    assert_eq!((pass.filled_lots, r.base(a, 0)), (LOTS, 0));
    assert!(fills.iter().all(|fill| fill.maker_seat == c));

    let flat = r.funded(10_000);
    let (_, handles) = r
        .place_with_exits(
            0,
            flat,
            limit(Side::Bid, 900, 1),
            &[shared_of(stop(850), 10_000)],
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        r.replace(0, flat, handles[0].unwrap(), stop(850)).unwrap(),
        Err(EngineError::ExitInvalid)
    );
}

#[test]
fn a_waiting_exit_keeps_its_creation_order_among_equal_triggers() {
    let mut r = Rig::new(1, 32, 2 * LEDGER_SEATS + 16);
    let x = r.funded(10_000);
    let y = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, x, b, MARK, LOTS);
    r.trade(0, y, b, MARK, LOTS);
    for (seat, price) in [(x, 960), (y, 970)] {
        r.place_with_exits(
            0,
            seat,
            limit(Side::Bid, price, 1),
            &[shared_of(stop(950), 10_000)],
        )
        .unwrap()
        .unwrap();
    }
    r.place(0, b, ioc(Side::Ask, 970, 1)).unwrap();
    r.place(0, b, ioc(Side::Ask, 960, 1)).unwrap();
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, fills) = r.fire(1);
    assert_eq!(pass.fired, 1);
    assert_eq!(
        fills[0].taker_seat, x,
        "the record made first fires first, however late it was armed"
    );
}

#[test]
fn an_exit_whose_order_was_cancelled_with_lots_left_lists_its_order_done() {
    for cancelled in [true, false] {
        let (mut r, a, b, _) = long_with_room(8);
        let (placed, handles) = r
            .place_with_exits(
                0,
                a,
                limit(Side::Bid, 990, 4),
                &[shared_of(stop(950), 10_000)],
            )
            .unwrap()
            .unwrap();
        let lots = if cancelled { 2 } else { 4 };
        r.place(0, b, ioc(Side::Ask, 990, lots)).unwrap();
        if cancelled {
            r.cancel_resting(0, a, placed.resting_order_seq.unwrap());
        }
        let view = view_of(&r.views(a), handles[0].unwrap());
        assert_eq!(view.state, EXIT_VIEW_ARMED, "cancelled {cancelled}");
        assert_eq!(
            view.flags & EXIT_VIEW_PARENT_DONE,
            EXIT_VIEW_PARENT_DONE,
            "cancelled {cancelled}"
        );
    }
}

#[test]
fn a_fired_close_that_removes_its_own_parent_retires_its_exit() {
    let (mut r, a, b, c) = long_with_room(8);
    let take = ExitSpec {
        worst: 900,
        ..take_share(1_050, 10_000)
    };
    let (placed, _) = r
        .place_with_exits(0, a, limit(Side::Bid, 1_020, 4), &[take])
        .unwrap()
        .unwrap();
    let seq = placed.resting_order_seq.unwrap();
    r.place(0, b, ioc(Side::Ask, 1_020, 2)).unwrap();
    r.place(0, c, limit(Side::Bid, 1_010, 2)).unwrap();
    r.set_mark(0, 1_050);
    let (pass, fills) = r.fire(1);
    assert_eq!((pass.filled_lots, r.base(a, 0)), (2, LOTS as i64));
    assert!(fills.iter().all(|fill| fill.maker_seat == c), "{fills:?}");
    assert!(
        r.w.markets[0]
            .resting(Side::Bid)
            .iter()
            .all(|order| order.sequence != seq),
        "self-trade removed the parent"
    );
    assert_eq!((r.records(), r.exits_of(a), entries(&mut r)), (0, 0, 0));
}

#[test]
fn a_reap_releases_adjacent_stale_exits_and_the_place_between_them() {
    let mut r = with_places(1, 32, 2 * LEDGER_SEATS + 8);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let c = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, LOTS);
    r.set(0, a, stop(950)).unwrap().unwrap();
    let expiry = r.w.now + 5;
    for spec in [
        take_profit(1_050),
        sized(stop(930), 1),
        sized(take_profit(1_100), 1),
    ] {
        r.set(0, a, ExitSpec { expiry, ..spec }).unwrap().unwrap();
    }
    r.later(10, MARK);
    let walked = r.listed(a);
    assert_eq!(walked.len(), 4);
    assert_eq!(
        walked.last().map(|record| record.expiry),
        Some(0),
        "the live stop is behind the stale ones"
    );
    assert!(
        walked[..3]
            .iter()
            .any(|record| record.flags & RECORD_PLACE != 0),
        "one of the stale records holds its place"
    );
    assert_eq!(r.reap(a, 8), 3);
    assert_eq!((r.listed(a).len(), r.placeholders_of(a)), (1, 1));
    crossed_with_bids(&mut r, c, LOTS);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.filled_lots, r.base(a, 0)), (LOTS, 0));
}

#[test]
fn a_later_fill_of_an_order_whose_position_ended_arms_nothing() {
    let (mut r, a, b, _) = long_with_room(8);
    let (_, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 990, 4), &[stop(850)])
        .unwrap()
        .unwrap();
    let handle = handles[0].unwrap();
    r.place(0, b, limit(Side::Bid, MARK, LOTS)).unwrap();
    r.place(0, a, ioc(Side::Ask, MARK, LOTS)).unwrap();
    assert_eq!(r.base(a, 0), 0);
    let d = r.funded(COUNTERPARTY);
    r.place(0, d, ioc(Side::Ask, 990, 4)).unwrap();
    assert_eq!(r.base(a, 0), 4);
    assert_eq!(entries(&mut r), 0, "a stale record is never armed");
    assert_eq!(r.record(a, handle).cum, 0, "nor credited");
    assert_eq!(r.reap(a, 8), 1);
}

#[test]
fn a_fill_that_arms_eight_exits_never_refuses_for_heap_room() {
    // Every seat a trader can open beside the maker and the taker. The two reserved seats
    // hold no exit, so the capacity the best-effort records need leaves their four places.
    const OTHERS: usize = LEDGER_SEATS as usize - 4;
    let cap = 2 * LEDGER_SEATS + 6;
    let mut r = Rig::new(1, 32, cap);
    let maker = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    for _ in 0..OTHERS {
        let other = r.funded(10_000);
        r.trade(0, other, b, MARK, 1);
        r.set_pair(0, other, [take_profit(1_200), stop(800)])
            .unwrap()
            .unwrap();
    }
    r.set_pair(0, b, [take_profit(800), stop(1_200)])
        .unwrap()
        .unwrap();
    r.place(0, b, limit(Side::Ask, MARK, 1)).unwrap();
    let mut specs: Vec<ExitSpec> = (0..4)
        .map(|at| take_share(1_100 + 10 * at, 2_500))
        .collect();
    specs.extend((0..4).map(|at| shared_of(stop(900 - 10 * at), 2_500)));
    let (placed, handles) = r
        .place_with_exits(0, maker, limit(Side::Bid, MARK, 4), &specs)
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, placed.rested), (1, 3));
    assert!(handles.iter().all(Option::is_some));
    let others = 2 * (OTHERS as u32 + 1);
    assert_eq!(
        (r.records(), entries(&mut r)),
        (cap - 4, others),
        "the heap is as full as its seats can make it and the eight records wait"
    );
    r.place(0, b, ioc(Side::Ask, MARK, 3)).unwrap();
    assert_eq!(entries(&mut r), cap - 4);
}

#[test]
fn a_reap_releases_a_stale_exit_behind_one_whose_order_rests() {
    let mut r = full_book_rig();
    let a = r.funded(10_000);
    for (price, spec) in [(900, take_profit(1_050)), (890, stop(850))] {
        r.place_with_exits(0, a, limit(Side::Bid, price, 1), &[spec])
            .unwrap()
            .unwrap();
    }
    fill_the_bids(&mut r, 800);
    let second = r.listed(a)[1].parent_seq;
    r.cancel_resting(0, a, second);
    assert_eq!(
        r.reap(a, 8),
        1,
        "the gone order is found behind the resting one"
    );
    assert_eq!(r.reap(a, 8), 0);
    assert_eq!(r.exits_of(a), 1);
}

/// Fills market 0's bid side with one-lot bids at `price` of seats that hold nothing else.
fn fill_the_bids(r: &mut Rig, price: u64) {
    let fillers = ORDERS_PER_SIDE - r.w.markets[0].resting(Side::Bid).len();
    let makers: Vec<u32> = (0..fillers.div_ceil(MAX_OPEN_ORDERS))
        .map(|_| r.funded(COUNTERPARTY))
        .collect();
    for bid in 0..fillers {
        r.place(0, makers[bid / MAX_OPEN_ORDERS], limit(Side::Bid, price, 1))
            .unwrap();
    }
    assert_eq!(r.w.markets[0].resting(Side::Bid).len(), ORDERS_PER_SIDE);
}

/// A rig whose book holds a whole side of `ORDERS_PER_SIDE` orders, with room for the
/// seats that fill it.
fn full_book_rig() -> Rig {
    let mut r = Rig::sized(48, 1, 32, 2 * 48 + 16, ORDERS_PER_SIDE);
    r.w.markets[0].params.max_open_orders = MAX_OPEN_ORDERS as u16;
    r
}

/// Rests a bid of `seat` on market 0 for each exit of `exits`, carrying it, then cancels
/// them all, so each exit waits for an order that is gone.
fn cancelled_with_exits(r: &mut Rig, seat: u32, exits: &[ExitSpec]) {
    let mut rested = Vec::new();
    for spec in exits {
        let (placed, handles) = r
            .place_with_exits(0, seat, limit(Side::Bid, 900, 1), &[*spec])
            .unwrap()
            .unwrap();
        assert!(handles[0].is_some(), "the exit rides on its order");
        rested.push(placed.resting_order_seq.unwrap());
    }
    for seq in rested {
        r.cancel_resting(0, seat, seq);
    }
}

#[test]
fn a_reap_on_a_full_side_releases_every_exit_whose_order_is_gone() {
    let mut r = full_book_rig();
    let a = r.funded(10_000);
    cancelled_with_exits(&mut r, a, &[stop(850), take_profit(1_050)]);
    fill_the_bids(&mut r, 800);
    assert_eq!(r.reap(a, 8), 2);
    assert_eq!(r.exits_of(a), 0);
}

#[test]
fn an_order_with_exits_releases_every_stale_exit_on_a_full_side_before_it_counts_the_limit() {
    let mut r = full_book_rig();
    let a = r.funded(100_000);
    let b = r.funded(COUNTERPARTY);
    r.trade(0, a, b, MARK, 1);
    cancelled_with_exits(&mut r, a, &[stop(850), take_profit(1_050)]);
    fill_the_bids(&mut r, 800);
    let limit_of = usize::from(EXIT_LIMIT);
    let specs: Vec<ExitSpec> = (0..limit_of).map(|at| stop(880 - 10 * at as u64)).collect();
    r.place(0, b, limit(Side::Ask, MARK, 2)).unwrap();

    r.place_with_exits(0, a, ioc(Side::Bid, MARK, 1), &specs)
        .unwrap()
        .unwrap();
    assert_eq!(r.exits_of(a) as usize, limit_of);
}

#[test]
fn a_close_leaves_its_positions_other_exits_stale_and_the_stop_behind_it_fires_in_the_same_pass() {
    let mut r = full_book_rig();
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let mut specs = vec![stop(950)];
    specs.extend((0..5).map(|at| take_share(1_010 + 10 * at, 1_000)));
    r.place(0, b, limit(Side::Ask, 960, 1)).unwrap();
    let (_, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 960, 2), &specs)
        .unwrap()
        .unwrap();
    assert_eq!(r.base(a, 0), 1, "the order filled in part and still rests");
    assert!(
        handles[..specs.len()].iter().all(Option::is_some),
        "every exit rides on the order"
    );
    let y = r.funded(10_000);
    r.trade(0, y, b, MARK, 1);
    r.set(0, y, stop(950)).unwrap().unwrap();
    fill_the_bids(&mut r, 970);
    r.set_mark(0, 940);

    let (pass, _) = r.fire(4);

    assert_eq!(
        (pass.fired, r.base(a, 0), r.base(y, 0)),
        (2, 0, 0),
        "the stop closes its position, its other exits are stale by their generation, and the stop behind it fires"
    );
    assert_eq!(r.exits_of(a), 0);
}

#[test]
fn an_order_that_rests_with_nothing_filled_holds_no_best_effort_room_for_its_exits() {
    let ladder = [
        take_share(1_100, 5_000),
        take_share(1_200, 5_000),
        stop(900),
        stop(850),
    ];
    let (mut r, _, b, _) = long_with_room(8);
    let a = r.funded(10_000);
    let (placed, seen) = r
        .place_with_exits_seen(0, a, limit(Side::Bid, 990, LOTS), &ladder)
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, placed.rested), (0, LOTS));
    assert!(seen[0].unwrap().is_some() && seen[2].unwrap().is_some());
    assert_eq!(
        (seen[1], seen[3]),
        (
            Err(EngineError::HeapBestEffortFull),
            Err(EngineError::HeapBestEffortFull)
        ),
        "a record that waits for fills holds only its seat's own two heap entries"
    );
    assert_eq!((r.records(), r.heap_counts().1), (2, 0));
    assert_eq!(entries(&mut r), 0, "and no entry at all");

    let d = r.funded(10_000);
    r.place(0, b, limit(Side::Ask, MARK, LOTS)).unwrap();
    let (placed, seen) = r
        .place_with_exits_seen(0, d, limit(Side::Bid, MARK, LOTS), &ladder)
        .unwrap()
        .unwrap();
    assert_eq!(placed.filled, LOTS);
    assert!(seen.iter().take(4).all(|seen| seen.unwrap().is_some()));
    assert_eq!(
        r.heap_counts().1,
        2,
        "exits of an order that filled protect a position"
    );
}

#[test]
fn claims_that_land_on_the_page_after_the_check_refuse_an_exit_never_the_order_that_ran() {
    let mut r = Rig::new(1, 8, 2 * LEDGER_SEATS + 8);
    let a = r.funded(10_000);
    let b = r.funded(COUNTERPARTY);
    let other = loop {
        let seat = r.funded(10_000);
        if home_page(seat) == home_page(a) {
            break seat;
        }
    };
    r.trade(0, other, b, MARK, LOTS);
    r.place(0, b, limit(Side::Ask, MARK, LOTS)).unwrap();
    let order = ioc(Side::Bid, MARK, LOTS);
    let specs = [take_profit(1_050), stop(950)];
    let plan = r.check_exits(0, a, &order, &specs).unwrap().unwrap();
    r.set_all_as(
        0,
        other,
        r.w.key(other),
        &[
            take_profit(1_050),
            stop(950),
            sized(take_profit(1_100), 1),
            sized(take_profit(1_150), 1),
            sized(take_profit(1_200), 1),
            sized(stop(930), 1),
            sized(stop(920), 1),
            sized(stop(910), 1),
        ],
    )
    .unwrap()
    .unwrap();
    assert_eq!(free_on(&r, a), 0);
    let placed = r.place(0, a, order).unwrap();
    let seen = r
        .attach(0, a, &specs, &plan, placed.resting_order_seq)
        .unwrap();
    assert_eq!(
        (seen[0], seen[1]),
        (Err(EngineError::PoolFull), Err(EngineError::PoolFull))
    );
    assert_eq!(
        (placed.filled, r.base(a, 0), r.records()),
        (LOTS, LOTS as i64, 8),
        "the order's fills stand"
    );
}

#[test]
fn a_position_that_ends_while_its_add_order_rests_takes_that_orders_exits_with_it() {
    let (mut r, a, b, _) = long_with_room(8);
    let (placed, _) = r
        .place_with_exits(0, a, limit(Side::Bid, 990, 4), &[stop(850)])
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, r.records()), (0, 1));
    r.place(0, b, limit(Side::Bid, MARK, LOTS)).unwrap();
    r.place(0, a, ioc(Side::Ask, MARK, LOTS)).unwrap();
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.reap(a, 8), 1, "the order's stop went with the position");
    let d = r.funded(COUNTERPARTY);
    r.place(0, d, ioc(Side::Ask, 990, 4)).unwrap();
    assert_eq!(r.base(a, 0), 4);
    assert_eq!(
        (r.records(), r.exits_of(a)),
        (0, 0),
        "the order's later fills open a position with no exits"
    );
}

#[test]
fn a_parent_that_fills_again_after_its_position_closed_opens_a_position_with_no_exits() {
    let (mut r, _, b, c) = long_with_room(8);
    let a = r.funded(10_000);
    r.place(0, b, limit(Side::Ask, MARK, 4)).unwrap();
    let (placed, _) = r
        .place_with_exits(
            0,
            a,
            limit(Side::Bid, MARK, LOTS),
            &[take_profit(1_050), stop(950)],
        )
        .unwrap()
        .unwrap();
    assert_eq!((placed.filled, placed.rested), (4, 6));
    r.place(0, c, limit(Side::Bid, 1_050, 4)).unwrap();
    r.set_mark(0, 1_060);
    let (pass, _) = r.fire(4);
    assert_eq!((pass.filled_lots, pass.released, r.base(a, 0)), (4, 2, 0));
    r.set_mark(0, MARK);
    let d = r.funded(COUNTERPARTY);
    r.place(0, d, ioc(Side::Ask, MARK, 6)).unwrap();
    assert_eq!(r.base(a, 0), 6);
    assert_eq!(
        (r.records(), r.exits_of(a)),
        (0, 0),
        "the order still rested, and its later fills open a position with no exits"
    );
}

#[test]
fn exits_ride_only_on_an_order_that_opens_or_adds_and_are_judged_before_it_runs() {
    let (mut r, a, _, _) = long_with_room(8);
    let reduce = NewOrder {
        reduce_only: true,
        ..limit(Side::Bid, 900, 1)
    };
    assert_eq!(
        r.place_with_exits(0, a, reduce, &[stop(850)]).unwrap_err(),
        EngineError::InvalidOrderFlags,
        "a reduce-only order carries no exits"
    );
    assert_eq!(
        r.place_with_exits(0, a, limit(Side::Ask, 1_100, 1), &[stop(1_150)])
            .unwrap()
            .unwrap_err(),
        EngineError::ExitOnClosingOrder,
        "an order against the position closes it"
    );
    assert_eq!(
        r.place_with_exits(
            0,
            a,
            limit(Side::Bid, 900, 1),
            &[stop(950); EXITS_PER_CALL + 1]
        )
        .unwrap_err(),
        EngineError::ExitLimit,
        "a ninth exit rides on no order"
    );
    for specs in [
        &[take_share(1_050, 6_000), take_share(1_100, 5_000)][..],
        &[sized(stop(950), 1)][..],
        &[take_share(1_050, 0)][..],
        &[][..],
    ] {
        assert_eq!(
            r.place_with_exits(0, a, limit(Side::Bid, 900, 1), specs)
                .unwrap_err(),
            EngineError::ExitInvalid,
            "{specs:?}"
        );
    }
    assert_eq!(
        r.place_with_exits(0, a, limit(Side::Bid, 900, 1), &[stop(1_010)])
            .unwrap()
            .unwrap_err(),
        EngineError::ExitInvalid,
        "a stop the mark has crossed would fire at once"
    );
    assert_eq!(r.records(), 0, "nothing was written");
}

#[test]
fn a_position_flip_leaves_the_exits_its_order_bought_stale_for_the_reap() {
    let (mut r, a, b, _) = long_with_room(8);
    r.place(0, b, limit(Side::Ask, MARK, LOTS)).unwrap();
    r.place_with_exits(0, a, ioc(Side::Bid, MARK, LOTS), &[stop(950)])
        .unwrap()
        .unwrap();
    r.place(0, b, limit(Side::Bid, MARK, 4 * LOTS)).unwrap();
    r.place(0, a, ioc(Side::Ask, MARK, 4 * LOTS)).unwrap();
    assert_eq!(r.base(a, 0), -2 * LOTS as i64);
    assert_eq!(r.reap(a, 8), 1);
    assert_eq!(r.records(), 0);
}

#[test]
fn a_heap_range_audit_checks_each_entry_against_its_record_and_names_the_next_cursor() {
    let (mut r, a, b, _) = long_with_room(8);
    r.set_all(a, &[stop(950), sized(stop(900), 1), sized(stop(850), 1)]);
    r.set_pair(0, b, [take_profit(950), stop(1_050)])
        .unwrap()
        .unwrap();
    let below = HeapRegion::ExitBelow;
    let at = HeapRegion::ALL
        .iter()
        .position(|region| *region == below)
        .unwrap();
    assert_eq!(r.lengths()[at], 4);
    assert_eq!(
        r.audit_range(below, 0, 3),
        Ok(HeapAudited {
            next: 3,
            checked: 3
        })
    );
    assert_eq!(
        r.audit_range(below, 3, AUDIT_RANGE_MAX),
        Ok(HeapAudited {
            next: 4,
            checked: 1
        })
    );
    assert_eq!(
        r.audit_range(below, 4, 1),
        Ok(HeapAudited {
            next: 4,
            checked: 0
        })
    );
    for (cursor, count) in [(0, 0), (0, AUDIT_RANGE_MAX + 1), (5, 1)] {
        assert_eq!(
            r.audit_range(below, cursor, count),
            Err(EngineError::HeapAuditRange)
        );
    }
    let handle = r.set(0, a, sized(stop(800), 1)).unwrap().unwrap();
    let page = (home_page(a).unwrap() - 1) as usize;
    let read = |seat, handle| exit_body_of(bytemuck::cast_slice(&r.pages[page]), handle, seat);
    assert!(read(a, handle).unwrap().is_some());
    assert_eq!(
        read(a + 8, handle),
        Ok(None),
        "a slot of another seat names nothing"
    );
    let stale = ExitHandle::new(handle.index, handle.generation + 1);
    assert_eq!(
        read(a, stale),
        Ok(None),
        "nor does an earlier or later generation"
    );
    let past = ExitHandle::new(u32::MAX, handle.generation);
    assert_eq!(read(a, past), Ok(None));
    assert_eq!(
        exit_body_of(&[0; 4], handle, a),
        Err(EngineError::PoolCorrupt)
    );
    let mut bytes = r.pages[page].clone();
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
    pool.resolve_owned_mut(handle, a).unwrap()[RECORD_MARKET] = 1;
    r.pages[page] = bytes;
    assert_eq!(
        r.audit_range(below, 0, AUDIT_RANGE_MAX),
        Err(EngineError::HeapCorrupt),
        "a record of another market"
    );
}

impl Rig {
    /// The seat's own list of its live exits on market `m`, as its owner reads it. The
    /// list writes nothing.
    fn views_on(&mut self, m: u8, seat: u32) -> Vec<ExitView> {
        let before = self.snapshot();
        let key = self.w.key(seat);
        let now = self.w.now;
        let listed = {
            let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let view = self.w.markets[usize::from(m)].as_mut();
            let parents = Parents::of(&view, now);
            exit_views(
                &self.w.seats,
                &store,
                m,
                Trader { seat, owner: &key },
                now,
                Some(&parents),
            )
            .unwrap()
        };
        assert!(before == self.snapshot(), "a list wrote state");
        listed.listed().to_vec()
    }

    fn views(&mut self, seat: u32) -> Vec<ExitView> {
        self.views_on(0, seat)
    }

    fn replace(
        &mut self,
        m: usize,
        seat: u32,
        handle: ExitHandle,
        spec: ExitSpec,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let owner = self.w.key(seat);
        let before = self.snapshot();
        let mark = self.mark(m);
        let replaced = {
            let now = self.w.now;
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[m].as_mut();
            let parents = Parents::of(&view, now);
            replace_exit(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader {
                    seat,
                    owner: &owner,
                },
                handle,
                &spec,
                Some(&parents),
            )
        };
        if !matches!(replaced, Ok(Ok(_))) {
            assert!(
                before == self.snapshot(),
                "a refused replacement changed state"
            );
        }
        self.check();
        replaced
    }

    fn cancel_all_exits(&mut self, m: u8, seat: u32) -> u32 {
        let owner = self.w.key(seat);
        let cancelled = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            cancel_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                m,
                Trader {
                    seat,
                    owner: &owner,
                },
            )
            .unwrap()
        };
        self.check();
        cancelled
    }

    /// Every exit of market `m` on the seat's lists, with its handle, in walk order.
    fn walked(&self, seat: u32, m: u8) -> Vec<(ExitHandle, ExitRecord)> {
        let mut found = Vec::new();
        for (head, _) in self.lists(seat) {
            let mut next = head;
            while let Some(handle) = next {
                let body = self.body(seat, handle);
                let stored = u64::from_le_bytes(body[RECORD_NEXT..][..8].try_into().unwrap());
                next = handle_from_stored(stored);
                if body[RECORD_SUBTYPE] == SUBTYPE_EXIT {
                    let record = ExitRecord::read(&body).unwrap();
                    if record.market == m {
                        found.push((handle, record));
                    }
                }
            }
        }
        found
    }
}

fn view_of(views: &[ExitView], handle: ExitHandle) -> ExitView {
    let stored = stored_handle(handle).unwrap();
    *views
        .iter()
        .find(|view| view.handle == stored)
        .expect("the handle is listed")
}

#[test]
fn the_owner_lists_each_exit_it_holds_with_the_handle_that_cancels_it_and_never_its_secret() {
    let (mut r, a, _, _) = long_with_room(8);
    assert!(r.views(a).is_empty(), "nothing set yet");
    let [profit, loss] = r
        .set_pair(0, a, [take_profit(1_100), stop(950)])
        .unwrap()
        .unwrap();
    let part = r.set(0, a, sized(stop(900), 4)).unwrap().unwrap();
    let views = r.views(a);
    assert_eq!(views.len(), 3);

    let p = view_of(&views, profit);
    assert_eq!(
        (p.kind, p.state, p.flags),
        (EXIT_TAKE_PROFIT, EXIT_VIEW_ARMED, EXIT_VIEW_WHOLE)
    );
    assert_eq!(
        (
            p.trigger,
            p.armed,
            p.lots,
            p.executed,
            p.parent_seq,
            p.share_bps
        ),
        (1_100, LOTS as u32, 0, 0, 0, 0)
    );
    let l = view_of(&views, loss);
    assert_eq!(
        (l.kind, l.flags, l.trigger, l.worst, l.expiry),
        (
            EXIT_STOP_LOSS,
            EXIT_VIEW_WHOLE | EXIT_VIEW_BELOW,
            950,
            r.record(a, loss).worst,
            0
        )
    );
    let s = view_of(&views, part);
    assert_eq!(
        (s.state, s.flags, s.lots, s.armed),
        (EXIT_VIEW_ARMED, EXIT_VIEW_BELOW, 4, 4)
    );
    for view in &views {
        let bytes = bytemuck::bytes_of(view);
        assert_eq!(bytes.len(), EXIT_VIEW_LEN);
        assert!(
            !bytes.windows(SECRET.len()).any(|window| window == SECRET),
            "the receipt secret is never listed"
        );
    }

    let read = handle_from_stored(s.handle).unwrap();
    assert_eq!(r.cancel(0, a, read).unwrap(), Ok(()), "the listed handle");
    let mut left: Vec<u64> = r.views(a).iter().map(|view| view.handle).collect();
    left.sort_unstable();
    let mut kept = vec![stored_handle(profit).unwrap(), stored_handle(loss).unwrap()];
    kept.sort_unstable();
    assert_eq!(left, kept);
}

#[test]
fn an_exit_an_order_carries_lists_as_waiting_until_its_order_fills_and_then_as_armed() {
    let (mut r, a, b, _) = long_with_room(8);
    let (placed, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 990, 4), &[take_share(1_100, 5_000)])
        .unwrap()
        .unwrap();
    let seq = placed.resting_order_seq.unwrap();
    let carried = handles[0].unwrap();
    let waiting = view_of(&r.views(a), carried);
    assert_eq!(
        (waiting.state, waiting.parent_seq, waiting.share_bps),
        (EXIT_VIEW_WAITING, seq, 5_000)
    );
    assert_eq!((waiting.armed, waiting.cum, waiting.lots), (0, 0, 0));

    r.place(0, b, ioc(Side::Ask, 990, 4)).unwrap();
    let armed = view_of(&r.views(a), carried);
    assert_eq!(
        (armed.state, armed.cum, armed.armed),
        (EXIT_VIEW_ARMED, 4, 2),
        "half of the four lots its order filled"
    );
    assert_eq!(armed.flags & EXIT_VIEW_PARENT_DONE, EXIT_VIEW_PARENT_DONE);
}

#[test]
fn a_position_that_ended_lists_no_exit_though_its_records_wait_to_be_reaped() {
    let (mut r, a, b, _) = long_on_one_market();
    r.set(0, a, stop(950)).unwrap().unwrap();
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(r.base(a, 0), 0);
    assert_eq!(r.exits_of(a), 1, "the record waits for a reap");
    assert!(r.views(a).is_empty());
    assert!(r.views_on(1, a).is_empty(), "nor on a market it never held");
}

#[test]
fn a_stop_tried_and_marked_lists_as_retried_with_its_mark() {
    let (mut r, _, b, c) = long_on_one_market();
    let (x, handle) = blocked_stop(&mut r, b, 950);
    r.set_mark(0, 900);
    r.place(0, c, limit(Side::Bid, 900, LOTS)).unwrap();
    r.fire(4);
    let view = view_of(&r.views(x), handle);
    assert_eq!(
        (view.state, view.flags, view.armed),
        (
            EXIT_VIEW_RETRY,
            EXIT_VIEW_WHOLE | EXIT_VIEW_BELOW | EXIT_VIEW_BLOCKED,
            LOTS as u32
        )
    );
}

#[test]
fn a_replaced_exit_keeps_its_place_and_its_room_fires_only_at_its_new_trigger_and_its_old_handle_dies(
) {
    let (mut r, a, _, c) = long_on_one_market();
    let [_, loss] = r
        .set_pair(0, a, [take_profit(1_100), stop(950)])
        .unwrap()
        .unwrap();
    let kinds = |r: &mut Rig| -> Vec<u8> { r.views(a).iter().map(|view| view.kind).collect() };
    let order = kinds(&mut r);
    let room = (free_on(&r, a), r.heap_counts(), r.live_exits(a));
    let flags = r.record(a, loss).flags;

    let new = r.replace(0, a, loss, stop(900)).unwrap().unwrap();
    assert_ne!(new, loss);
    assert_eq!(
        (free_on(&r, a), r.heap_counts(), r.live_exits(a)),
        room,
        "no slot and no heap room taken or given"
    );
    let record = r.record(a, new);
    assert_eq!((record.trigger, record.flags), (900, flags), "its place");
    assert_eq!(kinds(&mut r), order, "where it was on the list");
    assert_eq!(
        r.cancel(0, a, loss).unwrap(),
        Err(EngineError::ExitNotFound),
        "the old handle names nothing"
    );
    assert_eq!(
        r.replace(0, a, loss, stop(940)).unwrap(),
        Err(EngineError::ExitNotFound)
    );

    r.set_mark(0, 940);
    r.place(0, c, limit(Side::Bid, 940, LOTS)).unwrap();
    assert_eq!(r.fire(4).0.fired, 0, "the old trigger is gone");
    r.set_mark(0, 890);
    r.place(0, c, limit(Side::Bid, 890, LOTS)).unwrap();
    assert_eq!(r.fire(4).0.filled_lots, LOTS, "the new one fires");
    assert_eq!(r.base(a, 0), 0);
}

#[test]
fn a_replacement_the_position_or_the_mark_does_not_allow_changes_nothing() {
    let (mut r, a, _, _) = long_on_one_market();
    let [_, loss] = r
        .set_pair(0, a, [take_profit(1_100), stop(950)])
        .unwrap()
        .unwrap();
    for spec in [
        stop(1_000),
        take_profit(1_200),
        sized(stop(950), LOTS as u32 + 1),
        ExitSpec {
            worst: 960,
            ..stop(950)
        },
    ] {
        assert_eq!(
            r.replace(0, a, loss, spec).unwrap(),
            Err(EngineError::ExitInvalid),
            "{spec:?}"
        );
    }
    let carried_form = ExitSpec {
        share_bps: 1,
        ..stop(950)
    };
    assert_eq!(
        r.replace(0, a, loss, carried_form),
        Err(EngineError::ExitInvalid),
        "a spec that contradicts itself is an error"
    );
    r.w.now += 3_600;
    assert_eq!(
        r.replace(0, a, loss, stop(940)).unwrap(),
        Err(EngineError::ExitInvalid),
        "no usable mark"
    );
}

#[test]
fn a_replacement_names_only_the_callers_own_live_exit_on_the_market() {
    let (mut r, a, b, _) = long_on_one_market();
    let loss = r.set(0, a, stop(950)).unwrap().unwrap();
    let mut neighbour = r.funded(10_000);
    while home_page(neighbour) != home_page(a) {
        neighbour = r.funded(10_000);
    }
    r.trade(0, neighbour, b, MARK, LOTS);
    let theirs = r.set(0, neighbour, stop(950)).unwrap().unwrap();
    assert_eq!(
        r.replace(0, a, theirs, stop(940)).unwrap(),
        Err(EngineError::ExitNotFound),
        "another seat's, on the same page"
    );
    assert_eq!(r.record(neighbour, theirs).trigger, 950);
    assert_eq!(
        r.replace(1, a, loss, stop(940)).unwrap(),
        Err(EngineError::ExitNotFound),
        "another market's"
    );
    r.trade(0, b, a, MARK, LOTS);
    assert_eq!(
        r.replace(0, a, loss, stop(940)).unwrap(),
        Err(EngineError::ExitNotFound),
        "an exit of a position that ended"
    );
}

#[test]
fn replacing_an_exit_an_order_carried_makes_it_a_standalone_exit_in_its_place() {
    let (mut r, a, b, _) = long_with_room(8);
    let (_, handles) = r
        .place_with_exits(0, a, limit(Side::Bid, 990, 4), &[take_share(1_100, 5_000)])
        .unwrap()
        .unwrap();
    r.place(0, b, ioc(Side::Ask, 990, 4)).unwrap();
    let carried = handles[0].unwrap();
    let room = r.record(a, carried).flags & (RECORD_PLACE | RECORD_GUARANTEED);
    let new = r
        .replace(0, a, carried, take_profit(1_200))
        .unwrap()
        .unwrap();
    let record = r.record(a, new);
    assert_eq!(
        (
            record.share_bps,
            record.parent_seq,
            record.cum,
            record.trigger
        ),
        (0, 0, 0, 1_200)
    );
    assert_eq!(
        record.flags & (RECORD_PLACE | RECORD_GUARANTEED | RECORD_WHOLE),
        room | RECORD_WHOLE
    );
    let view = view_of(&r.views(a), new);
    assert_eq!((view.state, view.armed), (EXIT_VIEW_ARMED, LOTS as u32 + 4));
}

#[test]
fn a_list_lays_its_exits_where_a_sync_lays_orders_and_marks_the_snapshot() {
    const MARKER_AT: usize = 304 + 144 + 4 + 4 + 1 + 1;
    const VIEWS_AT: usize = MARKER_AT + 6;
    let (mut r, a, _, _) = long_on_one_market();
    r.set_pair(0, a, [take_profit(1_100), stop(950)])
        .unwrap()
        .unwrap();
    let mut listed = ExitViews::default();
    let views = r.views(a);
    for view in &views {
        listed.push(*view).unwrap();
    }
    let mut snapshot = SeatSnapshot::zeroed();
    snapshot.order_count = 3;
    snapshot.orders[31].price = 1;
    lay_exit_views(&mut snapshot, &listed);
    let bytes = bytemuck::bytes_of(&snapshot);
    assert_eq!(snapshot.order_count, 0, "no order is listed beside them");
    assert_eq!(&bytes[MARKER_AT..MARKER_AT + 2], &[EXITS_LISTED, 2]);
    assert_eq!(
        &bytes[VIEWS_AT..VIEWS_AT + 2 * EXIT_VIEW_LEN],
        bytemuck::cast_slice::<ExitView, u8>(&views)
    );
    assert!(
        bytes[VIEWS_AT + 2 * EXIT_VIEW_LEN..]
            .iter()
            .all(|byte| *byte == 0),
        "the rest of the order region is clear"
    );
    assert!(VIEWS_AT + EXIT_LIMIT as usize * EXIT_VIEW_LEN <= bytes.len());
}

#[test]
fn cancelling_every_exit_of_a_position_gives_back_their_room_and_keeps_the_position() {
    for pooled in [false, true] {
        let (mut r, a, _, _) = long_held(pooled);
        let empty = (r.heap_counts(), r.live_exits(a));
        assert_eq!(r.cancel_all_exits(0, a), 0, "nothing to cancel");
        r.set_pair(0, a, [take_profit(1_100), stop(950)])
            .unwrap()
            .unwrap();
        assert_eq!(r.cancel_all_exits(0, a), 2, "pooled {pooled}");
        assert!(r.views(a).is_empty());
        assert_eq!(r.records(), 0);
        assert_eq!((r.heap_counts(), r.live_exits(a)), empty);
        assert_eq!(r.base(a, 0), LOTS as i64, "the position stays");
        assert_eq!(r.cancel_all_exits(0, a), 0);
    }
}

#[test]
fn cancelling_every_exit_takes_records_that_no_longer_protect_anything_too() {
    let (mut r, a, b, _) = long_with_room(8);
    r.set_pair(0, a, [take_profit(1_100), stop(950)])
        .unwrap()
        .unwrap();
    r.set(0, a, sized(stop(900), 4)).unwrap().unwrap();
    r.trade(0, b, a, MARK, 4);
    let left = r.exits_of(a);
    assert_eq!(left, 3);
    assert_eq!(r.cancel_all_exits(0, a), left);
    assert_eq!((r.records(), r.exits_of(a)), (0, 0));
}

#[derive(Clone, Debug)]
enum Listing {
    Set {
        seat: usize,
        exit: Planned,
    },
    Replace {
        seat: usize,
        at: usize,
        exit: Planned,
    },
    Cancel {
        seat: usize,
        at: usize,
    },
    CancelAll {
        seat: usize,
    },
    Carried {
        seat: usize,
        buy: bool,
        share: u16,
        away: u64,
        /// Seconds the carrying order lives; zero never expires.
        life: i64,
    },
    CancelOrder {
        seat: usize,
        at: usize,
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

fn listing() -> impl Strategy<Value = Listing> {
    prop_oneof![
        (0..3usize, planned()).prop_map(|(seat, exit)| Listing::Set { seat, exit }),
        (0..3usize, 0..8usize, planned()).prop_map(|(seat, at, exit)| Listing::Replace {
            seat,
            at,
            exit
        }),
        (0..3usize, 0..8usize).prop_map(|(seat, at)| Listing::Cancel { seat, at }),
        (0..3usize).prop_map(|seat| Listing::CancelAll { seat }),
        (
            0..3usize,
            any::<bool>(),
            1..=10_000u16,
            1..20u64,
            prop_oneof![Just(0i64), 1..3 * RETRY]
        )
            .prop_map(|(seat, buy, share, away, life)| {
                Listing::Carried {
                    seat,
                    buy,
                    share,
                    away,
                    life,
                }
            }),
        (0..3usize, 0..8usize).prop_map(|(seat, at)| Listing::CancelOrder { seat, at }),
        (0..3usize).prop_map(|seat| Listing::Reap { seat }),
        (90..110u64).prop_map(Listing::Mark),
        (1..30u64).prop_map(Listing::Bids),
        (1..30u64).prop_map(Listing::Asks),
        (0..3usize, any::<bool>(), 1..15u64).prop_map(|(seat, buy, lots)| Listing::Trade {
            seat,
            buy,
            lots
        }),
        (1..=MAX_FIRES_PER_PASS).prop_map(Listing::Fire),
        Just(Listing::Wait),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Exits set, carried by orders, replaced, cancelled one by one by the handle the list
    /// gave, cancelled all at once, fired and partly closed, on positions inline and in
    /// the pool. After every step the owner's list is exactly the records its position's
    /// list holds that a reap would keep, in walk order, field for field, with the handle
    /// that names each; a reap changes no line of it; and no line arms more lots than the
    /// position holds.
    #[test]
    fn the_owners_list_is_the_walk_of_its_live_records(
        steps in proptest::collection::vec(listing(), 1..40),
    ) {
        let mut r = Rig::new(5, 32, 2 * LEDGER_SEATS + 8);
        let traders: Vec<u32> = (0..3).map(|_| r.funded(1_000_000)).collect();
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
        for step in steps {
            match step {
                Listing::Set { seat, exit } => {
                    let trader = traders[seat];
                    let mark = r.mark(0).unwrap();
                    let long = r.base(trader, 0) > 0;
                    let _ = r.set(0, trader, exit.spec(mark, long)).unwrap();
                }
                Listing::Replace { seat, at, exit } => {
                    let trader = traders[seat];
                    let views = r.views(trader);
                    if let Some(view) = views.get(at % views.len().max(1)) {
                        let mark = r.mark(0).unwrap();
                        let long = r.base(trader, 0) > 0;
                        let handle = handle_from_stored(view.handle).unwrap();
                        let replaced = r.replace(0, trader, handle, exit.spec(mark, long)).unwrap();
                        if let Ok(new) = replaced {
                            prop_assert_eq!(
                                r.cancel(0, trader, handle).unwrap(),
                                Err(EngineError::ExitNotFound)
                            );
                            let new = stored_handle(new).unwrap();
                            let listed = r.views(trader).iter().any(|line| line.handle == new);
                            prop_assert!(listed, "the new handle is listed");
                        }
                    }
                }
                Listing::Cancel { seat, at } => {
                    let trader = traders[seat];
                    let views = r.views(trader);
                    if let Some(view) = views.get(at % views.len().max(1)) {
                        let handle = handle_from_stored(view.handle).unwrap();
                        prop_assert_eq!(r.cancel(0, trader, handle).unwrap(), Ok(()));
                    }
                }
                Listing::CancelAll { seat } => {
                    let trader = traders[seat];
                    let listed = r.walked(trader, 0).len();
                    prop_assert_eq!(r.cancel_all_exits(0, trader) as usize, listed);
                    prop_assert!(r.views(trader).is_empty());
                }
                Listing::CancelOrder { seat, at } => {
                    let trader = traders[seat];
                    let resting: Vec<u64> = [Side::Bid, Side::Ask]
                        .into_iter()
                        .flat_map(|side| r.w.markets[0].resting(side))
                        .filter(|order| order.seat == trader)
                        .map(|order| order.sequence)
                        .collect();
                    if let Some(sequence) = resting.get(at % resting.len().max(1)) {
                        r.cancel_resting(0, trader, *sequence);
                    }
                }
                Listing::Reap { seat } => {
                    let _ = r.reap(traders[seat], usize::from(EXIT_LIMIT));
                }
                Listing::Carried { seat, buy, share, away, life } => {
                    let trader = traders[seat];
                    let mark = r.mark(0).unwrap();
                    let (side, price, trigger) = if buy {
                        (Side::Bid, mark - 10, mark + away * 10)
                    } else {
                        (Side::Ask, mark + 10, mark - away * 10)
                    };
                    let spec = take_share(trigger, share);
                    let order = NewOrder {
                        expiry: if life == 0 { 0 } else { r.w.now + life },
                        ..limit(side, price, 2)
                    };
                    let _ = r.place_with_exits(0, trader, order, &[spec]);
                }
                Listing::Mark(tens) => r.set_mark(0, tens * 10),
                Listing::Bids(lots) => {
                    let price = r.mark(0).unwrap();
                    let _ = r.place(0, maker, limit(Side::Bid, price, lots));
                }
                Listing::Asks(lots) => {
                    let price = r.mark(0).unwrap();
                    let _ = r.place(0, maker, limit(Side::Ask, price, lots));
                }
                Listing::Trade { seat, buy, lots } => {
                    let price = r.mark(0).unwrap();
                    let side = if buy { Side::Bid } else { Side::Ask };
                    let _ = r.place(0, traders[seat], ioc(side, price, lots));
                }
                Listing::Fire(max) => {
                    r.fire(max);
                }
                Listing::Wait => {
                    let mark = r.mark(0).unwrap();
                    r.later(RETRY, mark);
                }
            }
            for trader in &traders {
                let views = r.views(*trader);
                let mut reaped = r.clone();
                reaped.reap_on(*trader, 0, 64);
                prop_assert_eq!(reaped.views(*trader), views.clone(), "a reap moves no line");
                let walked = reaped.walked(*trader, 0);
                prop_assert_eq!(views.len(), walked.len());
                let held = r.base(*trader, 0).unsigned_abs();
                for (view, (handle, record)) in views.iter().zip(&walked) {
                    prop_assert_eq!(view.handle, stored_handle(*handle).unwrap());
                    prop_assert_eq!(
                        (view.kind, view.trigger, view.worst, view.expiry),
                        (record.exit_kind, record.trigger, record.worst, record.expiry)
                    );
                    prop_assert_eq!(
                        (view.parent_seq, view.share_bps, view.executed, view.cum, view.lots),
                        (record.parent_seq, record.share_bps, record.executed, record.cum, record.size)
                    );
                    prop_assert!(u64::from(view.armed) <= held);
                    match view.state {
                        EXIT_VIEW_WAITING => prop_assert_eq!(view.armed, 0),
                        EXIT_VIEW_ARMED => prop_assert!(matches!(record.region, 1 | 2)),
                        EXIT_VIEW_RETRY => prop_assert_eq!(record.region, 5),
                        other => prop_assert!(false, "state {}", other),
                    }
                }
            }
            no_waiting_exit_sits_in_a_heap_region(&mut r, &traders)?;
        }
    }
}

/// Every heap entry belongs to a record that says it is armed; no live record that waits
/// for its order's fills is armed; every armed share of an order protects some lots; and
/// every record whose order may still rest knows that order's price.
fn no_waiting_exit_sits_in_a_heap_region(
    r: &mut Rig,
    traders: &[u32],
) -> Result<(), TestCaseError> {
    let mut armed = 0u32;
    for trader in traders {
        for record in r.listed(*trader) {
            armed += u32::from(record.region != 0);
            if record.share_bps != 0 && record.flags & RECORD_PARENT_DONE == 0 {
                prop_assert_ne!(record.parent_price, 0, "{:?}", record);
            }
        }
        let views = r.views(*trader);
        let walked = r.walked(*trader, 0);
        for view in &views {
            let record = walked
                .iter()
                .find(|(handle, _)| stored_handle(*handle) == Ok(view.handle))
                .map(|(_, record)| *record)
                .expect("a listed exit is on the list");
            prop_assert_eq!(
                view.state == EXIT_VIEW_WAITING,
                record.region == 0,
                "{:?}",
                record
            );
            if record.share_bps != 0 && record.region != 0 {
                prop_assert!(view.armed > 0, "{:?}", record);
            }
        }
    }
    prop_assert_eq!(entries(r), armed);
    Ok(())
}
