//! A refused call changes nothing. For each engine call a next-layout instruction makes,
//! every refusal the call can return is driven here, and the state the call is handed is
//! compared byte for byte before and after: the ledger header and every seat, every
//! market's settings, book and mark, the sidecar rows and the eight pool pages, the
//! trigger heap, the funding clock, the wind-down record and the custody meter.
//!
//! Left out on purpose: the journal, the undo scratch and the fill list, which the program
//! builds fresh in every instruction and never stores.
//!
//! A refusal that comes back as an outcome rather than an error (a liquidation status, an
//! idle exit pass, a post-only order that would match, a cover or a settlement that finds
//! nothing to do) is held to the same rule: nothing was done, so nothing changed.
//!
//! A set of exits refused for room keeps the release of the seat's own stale exits by
//! design; the runs here give it none, so it too must leave every byte. The one exception
//! is a vault opened with a single free seat, which is refused only after it takes that
//! seat; its test says why nothing lands.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;

/// Perp markets 0 to 5; market 6 is a spot market, for the refusals of a call that only a
/// perp takes.
const PERPS: u8 = 6;
const SPOT: usize = 6;
const PERP_MASK: u64 = (1 << PERPS) - 1;
const SEATS: usize = 24;
const BOOK: usize = 8;
const PAGE_SLOTS: u32 = 64;
/// Pages that `base` leaves alice's full: her fifth market's position and her stop.
const TIGHT_PAGE: u32 = 2;
const HEAP_CAP: u32 = 64;
const RICH: u64 = 1_000_000;
const LOTS: u64 = 10;
const STRANGER: [u8; 32] = [99; 32];
const NOBODY: [u8; 32] = [0; 32];
const NEVER_TAKEN: u32 = 20;
const OUT_OF_RANGE: u32 = 999;
const SECRET: [u8; 16] = [7; 16];
const STALE: i64 = 120;
const STOP: u64 = 900;
/// Asset classes: crypto never closes, a stock market does, and 3 (metal) is the last.
const CRYPTO_CLASS: u8 = 0;
const STOCK_CLASS: u8 = 1;
const UNKNOWN_CLASS: u8 = 4;

static NO_GROUPS: [u8; MARKET_IDS] = [NO_GROUP; MARKET_IDS];
static ALL_IN_GROUP_0: [u8; MARKET_IDS] = [0; MARKET_IDS];

/// The state a next-layout instruction hands the engine, but for the per-call scratch.
#[derive(Clone)]
struct Rig {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    /// Market 0's trigger heap; exits are set on market 0 only.
    heap: Vec<u8>,
    clock: FundingClock,
    wind_down: WindDown,
    meter: Meter,
}

/// The seats of `base`: alice and bob hold 10 lots on each of markets 0 to 4 against each
/// other (the fifth in the pool), alice rests a bid on market 2 and holds a stop on
/// market 0, bob rests an ask on market 1, and dave holds collateral only.
#[derive(Clone, Copy)]
struct Cast {
    alice: u32,
    bob: u32,
    dave: u32,
    stop: ExitHandle,
}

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
        quote_ok: w.quote_ok,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    }
}

fn trader(seat: u32, owner: &[u8; 32]) -> Trader<'_> {
    Trader { seat, owner }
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

fn hold() -> Hold<'static> {
    Hold {
        groups: &NO_GROUPS,
        gap_bps: [0; GROUPS],
        scoped: false,
        profit_wait: None,
        valuation_marks: false,
    }
}

fn request(target: u32, worst_price: u64) -> LiquidationRequest {
    LiquidationRequest {
        target,
        size: u64::MAX,
        worst_price,
    }
}

fn range(size: u64) -> RangeRequest {
    RangeRequest {
        start: 0,
        count: SEATS as u16,
        size,
        worst_price: u64::MAX,
        max_takeovers: u8::MAX,
    }
}

fn blocking() -> SeatAccess {
    SeatAccess {
        blocked: true,
        ..SeatAccess::default()
    }
}

impl Rig {
    fn new(page_slots: u32, heap_cap: u32) -> Rig {
        let mut w = World::new(SEATS, BOOK);
        for id in 0..PERPS {
            w.add_market(perp_params(id));
        }
        w.add_market(spot_params(SPOT as u8));
        let mut heap = vec![0u8; TriggerHeap::byte_len(heap_cap).unwrap()];
        TriggerHeap::init(&mut heap, heap_cap).unwrap();
        let mut clock = FundingClock::zeroed();
        start_clock(&mut clock, 3_600, START).unwrap();
        Rig {
            w,
            rows: vec![0; SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(page_slots)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
            clock,
            wind_down: WindDown::default(),
            meter: Meter::zeroed(),
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes.extend_from_slice(&self.heap);
        bytes.extend_from_slice(bytemuck::bytes_of(&self.clock));
        bytes.extend_from_slice(bytemuck::bytes_of(&self.wind_down));
        bytes.extend_from_slice(bytemuck::bytes_of(&self.meter));
        bytes
    }

    /// `call` is refused with `expected` and leaves every byte as it was.
    fn refused<T>(&mut self, expected: E, call: impl FnOnce(&mut Rig) -> EngineResult<T>) {
        let before = self.snapshot();
        let refusal = call(self).err();
        assert_eq!(refusal, Some(expected), "not refused as expected");
        let after = self.snapshot();
        assert!(
            before == after,
            "a call refused with {expected:?} changed state"
        );
    }

    /// `call`, which does nothing, leaves every byte as it was; its outcome is returned.
    fn untouched<T>(&mut self, call: impl FnOnce(&mut Rig) -> T) -> T {
        let before = self.snapshot();
        let outcome = call(self);
        let after = self.snapshot();
        assert!(before == after, "a call that did nothing changed state");
        outcome
    }

    fn key(&self, seat: u32) -> [u8; 32] {
        self.w.key(seat)
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let free = self.w.header.free_head as u8;
        let key = [200u8.wrapping_add(free); 32];
        let seat = self.take(key).unwrap();
        self.w.keys[seat as usize] = key;
        self.add(seat, amount).unwrap();
        seat
    }

    fn add(&mut self, seat: u32, amount: u64) -> EngineResult<()> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount)?;
        self.w.custody_collateral += i128::from(amount);
        Ok(())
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

    /// The pool page `seat` claims its slots on.
    fn home_pool(&mut self, seat: u32) -> Pool<'_> {
        let at = home_page(seat).unwrap() as usize - 1;
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut self.pages[at])).unwrap()
    }

    fn place_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader(seat, &owner),
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            true,
            (m == 0).then_some(&mut heap),
            &mut w.fills,
        )
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let owner = self.key(seat);
        self.place_as(m, seat, owner, order)
    }

    fn quote(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        cap: u64,
    ) -> EngineResult<PlaceOutcome> {
        let owner = self.key(seat);
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        place_shared_order(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader(seat, &owner),
            &order,
            SharedLimits { show_cap: cap },
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            &mut w.fills,
        )
    }

    /// `buyer` takes `lots` at the mark from `seller`'s ask.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, lots: u64) {
        self.place(m, seller, limit(Side::Ask, MARK, lots)).unwrap();
        let outcome = self.place(m, buyer, ioc(Side::Bid, MARK, lots)).unwrap();
        assert_eq!(outcome.filled, lots);
    }

    fn cancel_as(&mut self, m: usize, seat: u32, owner: [u8; 32], seq: u64) -> EngineResult<()> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let trader = trader(seat, &owner);
        cancel_order(&mut ledger, &mut view, Some(&mut store), trader, seq)
    }

    fn cancel_all_as(&mut self, m: usize, seat: u32, owner: [u8; 32]) -> EngineResult<u32> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let trader = trader(seat, &owner);
        cancel_all(&mut ledger, &mut view, Some(&mut store), trader, 8)
    }

    fn withdraw_as(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        asset: Asset,
        amount: u64,
        hold: &Hold<'_>,
    ) -> EngineResult<()> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let trader = trader(seat, &owner);
        withdraw_held(
            &mut ledger,
            Some(&mut store),
            &env,
            trader,
            asset,
            amount,
            hold,
        )
    }

    /// `set_margin_mode`, with the sidecar when `pooled`.
    fn mode_as(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        m: u8,
        isolated: bool,
        pooled: bool,
    ) -> EngineResult<()> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let overflow = pooled.then_some(&mut store);
        set_margin_mode(&mut ledger, overflow, trader(seat, &owner), m, isolated)
    }

    /// `move_isolated` with the inflow open, and with the sidecar when `pooled`.
    fn move_as(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        m: u8,
        amount: i64,
        pooled: bool,
    ) -> EngineResult<i64> {
        self.move_flowing(seat, owner, m, amount, pooled, true)
    }

    fn move_flowing(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        m: u8,
        amount: i64,
        pooled: bool,
        inflow_open: bool,
    ) -> EngineResult<i64> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let overflow = pooled.then_some(&mut store);
        let trader = trader(seat, &owner);
        move_isolated(&mut ledger, overflow, &env, trader, m, amount, inflow_open)
    }

    fn liquidate_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        request: LiquidationRequest,
    ) -> EngineResult<LiquidationOutcome> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        liquidate_with(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader(seat, &owner),
            &request,
            &LossRules::default(),
        )
        .map(|(outcome, _)| outcome)
    }

    fn sweep_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        request: RangeRequest,
    ) -> EngineResult<RangeOutcome> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        liquidate_range_with(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader(seat, &owner),
            &request,
            &LossRules::default(),
        )
        .map(|(outcome, _)| outcome)
    }

    fn sweep_accounts_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        range: RangeRequest,
    ) -> EngineResult<AccountsOutcome> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let request = AccountsRequest {
            range,
            from_market: 0,
        };
        liquidate_accounts_metered(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            trader(seat, &owner),
            &request,
            &LossRules::default(),
            &mut |_| true,
        )
        .map(|(outcome, _)| outcome)
    }

    fn cover(&mut self, m: usize, seat: u32, room: Option<u64>) -> EngineResult<CoverTally> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let params = &mut w.markets[m].params;
        cover_shortfall_with(&mut ledger, params, Some(&mut store), seat, room)
    }

    fn cover_range(&mut self, m: usize, room: Option<u64>) -> EngineResult<CoverTally> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let params = &mut w.markets[m].params;
        let count = SEATS as u16;
        cover_shortfall_range_with(&mut ledger, params, Some(&mut store), 0, count, room)
    }

    /// `reconcile_shortfall_named` over every perp market, whose settings it may lower.
    fn reconcile(&mut self, count: u16) -> EngineResult<u64> {
        let perps = usize::from(PERPS);
        let mut params: Vec<MarketParams> =
            self.w.markets[..perps].iter().map(|m| m.params).collect();
        let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let reconciled = reconcile_shortfall_named(&mut ledger, &mut params, Some(&store), count);
        for (market, params) in self.w.markets.iter_mut().zip(params) {
            market.params = params;
        }
        reconciled
    }

    fn collect(&mut self, asset: Asset, amount: u64) -> EngineResult<()> {
        let params: Vec<MarketParams> = self.w.markets.iter().map(|m| m.params).collect();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        collect_fees(&mut ledger, &params, asset, amount)
    }

    fn fees_to_insurance(&mut self, amount: u64) -> EngineResult<()> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        move_fees_to_insurance(&mut ledger, amount)
    }

    fn close_as(&mut self, seat: u32, owner: [u8; 32]) -> EngineResult<()> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        close_seat_pooled(&mut ledger, trader(seat, &owner), &mut self.rows)
    }

    fn take(&mut self, owner: [u8; 32]) -> EngineResult<u32> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        take_seat(&mut ledger, &owner)
    }

    fn vault_seats(&mut self, owner: [u8; 32]) -> EngineResult<(u32, u32)> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        open_vault_seats(&mut ledger, &owner)
    }

    fn new_epoch_as(&mut self, seat: u32, owner: [u8; 32]) -> EngineResult<()> {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        reset_seat_epoch(&mut ledger, trader(seat, &owner))
    }

    /// `set_seat_access` with every perp book, or with none.
    fn access_as(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        access: SeatAccess,
        with_books: bool,
    ) -> EngineResult<u32> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut books: Vec<PerpBook<'_>> = w
            .markets
            .iter_mut()
            .filter(|market| with_books && market.params.kind == KIND_PERP)
            .map(|market| PerpBook {
                book: &mut market.book,
                bids: &mut market.bids,
                asks: &mut market.asks,
            })
            .collect();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let trader = trader(seat, &owner);
        set_seat_access(&mut ledger, &mut books, Some(&mut store), trader, access)
    }

    fn set_exits_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        specs: &[ExitSpec],
    ) -> EngineResult<[Option<ExitHandle>; EXITS_PER_CALL]> {
        let mark = self.mark(m);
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
            trader(seat, &owner),
            specs,
            Some(&parents),
        )
        .and_then(|set| set)
    }

    fn cancel_exit_as(
        &mut self,
        m: u8,
        seat: u32,
        owner: [u8; 32],
        handle: ExitHandle,
    ) -> EngineResult<()> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let seats = &mut self.w.seats;
        let trader = trader(seat, &owner);
        cancel_exit(seats, &mut store, &mut heap, m, trader, handle).and_then(|done| done)
    }

    fn cancel_exits_as(&mut self, m: u8, seat: u32, owner: [u8; 32]) -> EngineResult<u32> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let seats = &mut self.w.seats;
        cancel_exits(seats, &mut store, &mut heap, m, trader(seat, &owner))
    }

    fn replace_exit_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        handle: ExitHandle,
        spec: &ExitSpec,
    ) -> EngineResult<ExitHandle> {
        let mark = self.mark(m);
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
            trader(seat, &owner),
            handle,
            spec,
            Some(&parents),
        )
        .and_then(|replaced| replaced)
    }

    fn reap(&mut self, seat: u32) -> EngineResult<u32> {
        let now = self.w.now;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        let seats = &mut self.w.seats;
        let max = usize::from(EXIT_LIMIT);
        reap_exits(
            seats,
            &mut store,
            &mut heap,
            seat,
            0,
            now,
            max,
            Some(&parents),
        )
    }

    fn check_attached_as(
        &mut self,
        m: usize,
        seat: u32,
        owner: [u8; 32],
        order: NewOrder,
        specs: &[ExitSpec],
    ) -> EngineResult<AttachPlan> {
        let mark = self.mark(m);
        let now = self.w.now;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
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
            trader(seat, &owner),
            &order,
            specs,
            Some(&parents),
        )
        .and_then(|plan| plan)
    }

    fn fire(&mut self, m: usize, max: usize) -> EngineResult<ExitPass> {
        let risks = risks_of(&self.w);
        let env = env_of(&self.w, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        let rules = FireRules {
            max,
            retry_delay: 10,
        };
        fire_exits(
            &mut heap,
            &mut ledger,
            &mut view,
            &mut journal,
            &mut store,
            &env,
            Trading::Open,
            &mut w.fills,
            &rules,
            |_, _| {},
        )
    }

    fn start_wind(
        &mut self,
        m: usize,
        feed: &DeadFeed,
        price: u64,
        by: Starter,
    ) -> EngineResult<()> {
        let mut view = self.w.markets[m].as_mut();
        start_wind_down(&mut view, &mut self.wind_down, feed, price, by)
    }

    fn settle(&mut self, m: usize, seat: u32) -> EngineResult<WindDownSettlement> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let w = &mut self.w;
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        settle_wound_down(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &mut self.wind_down,
            seat,
            None,
        )
        .and_then(|settled| settled)
    }

    /// A feed silent since the start, as read now.
    fn dead_feed(&self, dead_after: u32) -> DeadFeed {
        DeadFeed {
            now: self.w.now,
            dead_after,
            source_publish_time: START,
            observed_publish_time: Some(START),
            incident_since: 0,
            session: SESSION_OPEN,
            session_changed_at: 0,
        }
    }

    fn publish(&mut self, price: u64, publish_time: i64) -> EngineResult<()> {
        let now = self.w.now;
        let market = &mut self.w.markets[0];
        publish_price(&mut market.price, &market.params, price, publish_time, now)
    }

    fn reset(&mut self, price: u64, publish_time: i64) -> EngineResult<()> {
        let now = self.w.now;
        let market = &mut self.w.markets[0];
        let params = &mut market.params;
        reset_price(&mut market.price, params, price, publish_time, now)
    }

    fn resume(&mut self) -> EngineResult<()> {
        let others: Vec<MarketParams> = self.w.markets.iter().map(|m| m.params).collect();
        resume_market(&mut self.w.markets[0].params, &others)
    }

    fn inputs(&self) -> StepInputs {
        let market = &self.w.markets[0];
        let pauses = PauseRecord::default();
        StepInputs::of(
            &market.params,
            &market.price,
            false,
            pauses,
            0,
            0,
            1,
            MULT_PPM_MAX,
        )
    }

    fn session(&mut self, asset_class: u8, session: u8) -> EngineResult<()> {
        let inputs = self.inputs();
        let now = self.w.now;
        let book = &mut self.w.markets[0].book;
        change_session(
            &mut self.clock,
            book,
            &inputs,
            now,
            true,
            asset_class,
            session,
        )
    }

    fn scan(&mut self, count: u16) -> EngineResult<Scan> {
        let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let meter = &mut self.meter;
        scan_shortfall(&mut ledger, meter, Some(&store), PERP_MASK, 0, count)
    }

    fn apply(&mut self, page: u8) -> EngineResult<u64> {
        let debt_epoch = self.w.header.debt_epoch;
        let mut params: Vec<MarketParams> = self.w.markets.iter().map(|m| m.params).collect();
        let applied = apply_sweep(&mut self.meter, debt_epoch, PERP_MASK, page, &mut params);
        for (market, params) in self.w.markets.iter_mut().zip(params) {
            market.params = params;
        }
        applied
    }
}

/// The state the refusals below start from (see `Cast`), on pages of `page_slots` slots
/// and a heap of `heap_cap` records.
fn base_with(page_slots: u32, heap_cap: u32) -> (Rig, Cast) {
    let mut r = Rig::new(page_slots, heap_cap);
    let alice = r.funded(RICH);
    let bob = r.funded(RICH);
    let dave = r.funded(RICH);
    for m in 0..5 {
        r.trade(m, alice, bob, LOTS);
    }
    r.place(1, bob, limit(Side::Ask, 1_010, 5)).unwrap();
    r.place(2, alice, limit(Side::Bid, 990, 5)).unwrap();
    let owner = r.key(alice);
    let handles = r.set_exits_as(0, alice, owner, &[stop(STOP)]).unwrap();
    assert!(r.w.seats[alice as usize].slot_index(4).is_none());
    let stop = handles[0].unwrap();
    let cast = Cast {
        alice,
        bob,
        dave,
        stop,
    };
    (r, cast)
}

fn base() -> (Rig, Cast) {
    base_with(PAGE_SLOTS, HEAP_CAP)
}

/// A copy of `base` changed by `setup`.
fn case(base: &Rig, setup: impl FnOnce(&mut Rig)) -> Rig {
    let mut r = base.clone();
    setup(&mut r);
    r
}

/// `order` from alice on market 0 is refused with `expected` in a copy of `b` changed by
/// `setup`.
fn order_refused(b: &Rig, c: Cast, expected: E, order: NewOrder, setup: impl FnOnce(&mut Rig)) {
    case(b, setup).refused(expected, |r| r.place(0, c.alice, order));
}

/// Dave's isolated bucket on market 5, 4,970 after a 10-lot buy.
fn with_bucket(base: &Rig, c: Cast) -> Rig {
    let mut r = base.clone();
    let dave = r.key(c.dave);
    r.mode_as(c.dave, dave, 5, true, true).unwrap();
    r.move_as(c.dave, dave, 5, 5_000, true).unwrap();
    r.trade(5, c.dave, c.bob, LOTS);
    r
}

/// Carol, with 2,000, long 10 lots on market 3 that a fall of the mark to 840 has left
/// below maintenance.
fn with_debtor(base: &Rig, c: Cast) -> (Rig, u32) {
    let mut r = base.clone();
    let carol = r.funded(2_000);
    r.trade(3, carol, c.bob, LOTS);
    r.set_mark(3, 840);
    (r, carol)
}

#[test]
fn a_refused_order_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let bid = limit(Side::Bid, MARK, 1);
    let unchanged = |_: &mut Rig| {};
    order_refused(&b, c, E::StepLimitTooLarge, bid, |r| {
        r.w.max_steps = MAX_FILLS as u32 + 1
    });
    order_refused(&b, c, E::JournalFull, bid, |r| r.w.journal.truncate(1));
    order_refused(&b, c, E::FeeSeatNotOpen, bid, |r| {
        r.w.seats[FEE_SEAT as usize] = Seat::zeroed()
    });
    order_refused(&b, c, E::InsuranceSeatNotOpen, bid, |r| {
        r.w.markets[0].params.fee_insurance_share_bps = 5_000;
        r.w.seats[INSURANCE_SEAT as usize] = Seat::zeroed();
    });
    order_refused(&b, c, E::MarketMismatch, bid, |r| {
        r.w.markets[0].book.market_id = 1
    });
    order_refused(&b, c, E::InvalidMarketParams, bid, |r| {
        r.w.markets[0].params.tick = 0
    });
    order_refused(&b, c, E::ExchangePaused, bid, |r| r.w.paused = true);
    order_refused(&b, c, E::MarketPaused, bid, |r| {
        r.w.markets[0].params.status = STATUS_PAUSED
    });
    let flags = reduce_only(post_only(Side::Ask, MARK, 1));
    order_refused(&b, c, E::InvalidOrderFlags, flags, unchanged);
    order_refused(&b, c, E::MarketReduceOnly, bid, |r| {
        r.w.markets[0].params.status = STATUS_REDUCE_ONLY
    });
    order_refused(&b, c, E::OracleDislocated, bid, |r| {
        r.w.markets[0].params.oracle_health = ORACLE_DISLOCATED
    });
    order_refused(&b, c, E::QuoteGuardTripped, bid, |r| r.w.quote_ok = false);
    order_refused(&b, c, E::MakerNotListed, bid, |r| {
        set_market_access(&mut r.w.markets[0].params, true, false).unwrap()
    });
    let take = ioc(Side::Bid, MARK, 1);
    order_refused(&b, c, E::TakerNotListed, take, |r| {
        set_market_access(&mut r.w.markets[0].params, false, true).unwrap()
    });
    let empty = limit(Side::Bid, MARK, 0);
    order_refused(&b, c, E::SizeTooSmall, empty, unchanged);
    order_refused(&b, c, E::SizeTooSmall, limit(Side::Bid, MARK, 4), |r| {
        r.w.markets[0].params.min_size = 5
    });
    let off_tick = limit(Side::Bid, MARK + 5, 1);
    order_refused(&b, c, E::PriceOffTick, off_tick, unchanged);
    order_refused(&b, c, E::NotionalTooSmall, bid, |r| {
        r.w.markets[0].params.min_notional = 1_000_000
    });
    order_refused(&b, c, E::OrderExpired, expiring(bid, START - 1), unchanged);
    order_refused(&b, c, E::PriceUnavailable, bid, |r| {
        r.w.markets[0].price.price = 0
    });
    let far = limit(Side::Bid, 1_100, 1);
    order_refused(&b, c, E::PriceOutsideBand, far, unchanged);
    order_refused(&b, c, E::StalePrice, bid, |r| r.w.now += STALE);
    let six = limit(Side::Bid, MARK, 6);
    order_refused(&b, c, E::PositionCapExceeded, six, |r| {
        r.w.markets[0].params.position_cap = 15
    });
    let growing = reduce_only(ioc(Side::Bid, MARK, 1));
    order_refused(&b, c, E::ReduceOnlyWouldIncrease, growing, unchanged);

    let mut r = b.clone();
    let fees = r.key(FEE_SEAT);
    r.refused(E::ReservedSeat, |r| r.place_as(0, FEE_SEAT, fees, bid));
    r.refused(E::NotSeatOwner, |r| r.place_as(0, c.alice, STRANGER, bid));
    r.refused(E::SeatNotOpen, |r| r.place_as(0, NEVER_TAKEN, NOBODY, bid));
    r.refused(E::SeatOutOfRange, |r| {
        r.place_as(0, OUT_OF_RANGE, STRANGER, bid)
    });
    let big = limit(Side::Bid, MARK, 20_000);
    r.refused(E::InsufficientMargin, |r| r.place(0, c.dave, big));
    let crossing = post_only(Side::Bid, 1_010, 1);
    let refused = r.untouched(|r| r.place(1, c.alice, crossing).unwrap());
    assert_eq!(refused.status, PlaceStatus::RefusedPostOnlyWouldMatch);

    let mut crowded = case(&b, |r| r.w.markets[2].params.max_open_orders = 1);
    let another = limit(Side::Bid, 980, 1);
    crowded.refused(E::TooManyOpenOrders, |r| r.place(2, c.alice, another));

    let mut blocked = b.clone();
    blocked.access_as(c.alice, a, blocking(), true).unwrap();
    blocked.refused(E::SeatBlocked, |r| r.place(0, c.alice, bid));
}

#[test]
fn an_order_refused_for_a_pool_slot_leaves_every_byte() {
    let opening = limit(Side::Bid, MARK, 1);
    let (b, c) = base_with(TIGHT_PAGE, HEAP_CAP);
    let mut full = b.clone();
    full.refused(E::PoolFull, |r| r.place(5, c.alice, opening));

    let (b, c) = base();
    let mut limited = case(&b, |r| r.home_pool(c.alice).set_limits(1, u32::MAX));
    limited.refused(E::PoolKindLimit, |r| r.place(5, c.alice, opening));
    let mut reserved = case(&b, |r| r.home_pool(c.alice).set_reserve(PAGE_SLOTS));
    reserved.refused(E::PoolReserveOnly, |r| r.place(5, c.alice, opening));
}

#[test]
fn a_refused_shared_quote_leaves_every_byte() {
    let (b, c) = base();
    let quote = post_only(Side::Bid, MARK, 1);
    let any = u64::MAX;
    let mut r = b.clone();
    let plain = limit(Side::Bid, MARK, 1);
    r.refused(E::SharedOrderInvalid, |r| r.quote(0, c.alice, plain, any));
    let shrinking = reduce_only(quote);
    r.refused(E::SharedOrderInvalid, |r| {
        r.quote(0, c.alice, shrinking, any)
    });
    r.refused(E::SharedOrderInvalid, |r| {
        r.quote(0, c.alice, quote, MARK - 1)
    });
    r.refused(E::NotPerpMarket, |r| r.quote(SPOT, c.alice, quote, any));
    let far = post_only(Side::Bid, 1_100, 1);
    r.refused(E::PriceOutsideBand, |r| r.quote(0, c.alice, far, any));
    let poor = r.funded(50);
    r.refused(E::InsufficientMargin, |r| r.quote(0, poor, quote, any));

    let mut paused = case(&b, |r| r.w.paused = true);
    paused.refused(E::ExchangePaused, |r| r.quote(0, c.alice, quote, any));
    let mut settling = case(&b, |r| {
        r.w.markets[0].params.oracle_health = ORACLE_SETTLING
    });
    settling.refused(E::StalePrice, |r| r.quote(0, c.alice, quote, any));

    let mut isolated = with_bucket(&b, c);
    let below = post_only(Side::Bid, 990, 1);
    isolated.refused(E::SharedBudgetIsolated, |r| r.quote(5, c.dave, below, any));
}

#[test]
fn a_refused_cancel_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let bobs = b.w.markets[1].resting(Side::Ask)[0].sequence;
    let alices = b.w.markets[2].resting(Side::Bid)[0].sequence;
    let mut r = b.clone();
    r.refused(E::OrderNotFound, |r| r.cancel_as(2, c.alice, a, 9_999));
    r.refused(E::OrderNotFound, |r| r.cancel_as(1, c.alice, a, bobs));
    r.refused(E::OrderNotFound, |r| r.cancel_as(1, c.alice, a, alices));
    r.refused(E::NotSeatOwner, |r| {
        r.cancel_as(2, c.alice, STRANGER, alices)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.cancel_as(2, NEVER_TAKEN, NOBODY, alices)
    });
    r.refused(E::SeatOutOfRange, |r| {
        r.cancel_as(2, OUT_OF_RANGE, STRANGER, alices)
    });
    r.refused(E::NotSeatOwner, |r| r.cancel_all_as(2, c.alice, STRANGER));
    r.refused(E::SeatNotOpen, |r| r.cancel_all_as(2, NEVER_TAKEN, NOBODY));

    let mut mismatched = case(&b, |r| r.w.markets[2].book.market_id = 3);
    mismatched.refused(E::MarketMismatch, |r| r.cancel_as(2, c.alice, a, alices));
    mismatched.refused(E::MarketMismatch, |r| r.cancel_all_as(2, c.alice, a));
}

#[test]
fn a_refused_withdrawal_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let d = b.key(c.dave);
    let fees = b.key(FEE_SEAT);
    let cash = Asset::Collateral;
    let free = hold();
    let mut r = b.clone();
    r.refused(E::ZeroAmount, |r| r.withdraw_as(c.alice, a, cash, 0, &free));
    r.refused(E::ReservedSeat, |r| {
        r.withdraw_as(FEE_SEAT, fees, cash, 1, &free)
    });
    r.refused(E::NotSeatOwner, |r| {
        r.withdraw_as(c.alice, STRANGER, cash, 1, &free)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.withdraw_as(NEVER_TAKEN, NOBODY, cash, 1, &free)
    });
    r.refused(E::SeatOutOfRange, |r| {
        r.withdraw_as(OUT_OF_RANGE, STRANGER, cash, 1, &free)
    });
    r.refused(E::InsufficientCollateral, |r| {
        r.withdraw_as(c.alice, a, cash, 10 * RICH, &free)
    });
    r.refused(E::InsufficientMargin, |r| {
        r.withdraw_as(c.alice, a, cash, RICH - 1_000, &free)
    });
    let token = Asset::Spot(BASE);
    r.refused(E::InsufficientBalance, |r| {
        r.withdraw_as(c.alice, a, token, 1, &free)
    });
    let waiting = Hold {
        profit_wait: Some(ProfitWait {
            principal: 100,
            wait: 3_600,
            last_unsettled: START,
            scope: None,
        }),
        ..hold()
    };
    r.refused(E::ProfitWaiting, |r| {
        r.withdraw_as(c.alice, a, cash, 1_000, &waiting)
    });

    let mut short = case(&b, |r| r.w.markets[0].params.uncovered_shortfall = 1);
    short.refused(E::ShortfallOutstanding, |r| {
        r.withdraw_as(c.dave, d, cash, 1, &free)
    });
    let mut settling = case(&b, |r| {
        r.w.markets[2].params.oracle_health = ORACLE_SETTLING
    });
    settling.refused(E::OracleIncident, |r| {
        r.withdraw_as(c.dave, d, cash, 1, &free)
    });
    let mut dislocated = case(&b, |r| {
        r.w.markets[2].params.oracle_health = ORACLE_DISLOCATED
    });
    dislocated.refused(E::OracleIncident, |r| {
        r.withdraw_as(c.dave, d, cash, 1, &free)
    });
    let scoped = Hold {
        groups: &ALL_IN_GROUP_0,
        scoped: true,
        ..hold()
    };
    dislocated.refused(E::OracleIncident, |r| {
        r.withdraw_as(c.alice, a, cash, 1, &scoped)
    });
    let mut stale = case(&b, |r| r.w.now += STALE);
    stale.refused(E::StalePrice, |r| r.withdraw_as(c.alice, a, cash, 1, &free));
}

#[test]
fn a_refused_deposit_or_seat_change_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let d = b.key(c.dave);
    let fees = b.key(FEE_SEAT);
    let mut r = b.clone();
    r.refused(E::ZeroAmount, |r| r.add(c.alice, 0));
    r.refused(E::SeatNotOpen, |r| r.add(NEVER_TAKEN, 1));
    r.refused(E::SeatOutOfRange, |r| r.add(OUT_OF_RANGE, 1));

    r.refused(E::SeatNotEmpty, |r| r.close_as(c.alice, a));
    r.refused(E::SeatNotEmpty, |r| r.close_as(c.dave, d));
    r.refused(E::NotSeatOwner, |r| r.close_as(c.alice, STRANGER));
    r.refused(E::SeatNotOpen, |r| r.close_as(NEVER_TAKEN, NOBODY));
    r.refused(E::ReservedSeat, |r| r.close_as(FEE_SEAT, fees));

    r.refused(E::SeatNotOpen, |r| r.new_epoch_as(FEE_SEAT, fees));
    r.refused(E::NotSeatOwner, |r| r.new_epoch_as(c.alice, STRANGER));
    r.refused(E::SeatNotOpen, |r| r.new_epoch_as(NEVER_TAKEN, NOBODY));
    let mut worn = case(&b, |r| r.w.seats[c.alice as usize].seat_epoch = u32::MAX);
    worn.refused(E::SeatEpochExhausted, |r| r.new_epoch_as(c.alice, a));

    let none = SeatAccess::default();
    r.refused(E::SeatNotOpen, |r| r.access_as(FEE_SEAT, fees, none, true));
    r.refused(E::NotSeatOwner, |r| {
        r.access_as(c.alice, STRANGER, none, true)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.access_as(NEVER_TAKEN, NOBODY, none, true)
    });
    let maker_on_2 = SeatAccess {
        maker_markets: 1 << 2,
        taker_markets: u8::MAX,
        blocked: false,
    };
    let mut listed = b.clone();
    listed.access_as(c.alice, a, maker_on_2, true).unwrap();
    listed.refused(E::MarketDataMissing, |r| {
        r.access_as(c.alice, a, none, false)
    });

    r.refused(E::VaultOwnerInvalid, |r| r.vault_seats(NOBODY));
    let mut full = b.clone();
    while full.take([77; 32]).is_ok() {}
    full.refused(E::SeatTableFull, |r| r.take([78; 32]));
    full.refused(E::SeatTableFull, |r| r.vault_seats([78; 32]));
}

#[test]
fn a_seat_that_still_lists_an_exit_is_refused_its_close_and_keeps_every_byte() {
    let (b, c) = base();
    let mut r = b.clone();
    let erin = r.funded(10_000);
    let e = r.key(erin);
    r.trade(0, erin, c.bob, LOTS);
    r.set_exits_as(0, erin, e, &[stop(STOP)]).unwrap();
    r.place(0, c.bob, limit(Side::Bid, MARK, LOTS)).unwrap();
    let closing = reduce_only(ioc(Side::Ask, MARK, LOTS));
    r.place(0, erin, closing).unwrap();
    let left = u64::try_from(r.w.seats[erin as usize].collateral).unwrap();
    let cash = Asset::Collateral;
    r.withdraw_as(erin, e, cash, left, &hold()).unwrap();
    r.refused(E::SeatNotEmpty, |r| r.close_as(erin, e));
    assert_eq!(r.cancel_exits_as(0, erin, e), Ok(1));
    r.close_as(erin, e).unwrap();
}

#[test]
fn a_refused_market_setting_leaves_every_byte() {
    let (b, _) = base();
    let mut r = b.clone();
    r.refused(E::InvalidMarketParams, |r| {
        r.w.markets[0].params.tick = 0;
        let refused = set_market_access(&mut r.w.markets[0].params, true, true);
        r.w.markets[0].params.tick = 10;
        refused
    });
    let mut high = perp_params(9);
    let before = high;
    let refused = set_next_market_access(&mut high, true, false);
    assert_eq!(refused, Err(E::AccessListUnavailable));
    assert_eq!(bytemuck::bytes_of(&high), bytemuck::bytes_of(&before));

    let mut invalid = case(&b, |r| r.w.markets[0].params.tick = 0);
    invalid.refused(E::InvalidMarketParams, |r| r.resume());
    let mut own = case(&b, |r| r.w.markets[0].params.uncovered_shortfall = 1);
    own.refused(E::ShortfallOutstanding, |r| r.resume());
    let mut other = case(&b, |r| r.w.markets[3].params.uncovered_shortfall = 1);
    other.refused(E::ShortfallOutstanding, |r| r.resume());
    let mut settling = case(&b, |r| {
        r.w.markets[0].params.oracle_health = ORACLE_SETTLING
    });
    settling.refused(E::OracleIncident, |r| r.resume());

    let later = START + 10;
    let mut prices = case(&b, |r| r.w.now = later);
    prices.refused(E::ZeroPrice, |r| r.publish(0, later));
    prices.refused(E::PriceTooHigh, |r| r.publish(MAX_PRICE + 1, later));
    prices.refused(E::PriceFromTheFuture, |r| r.publish(MARK, later + 1));
    prices.refused(E::PriceTimeWentBackwards, |r| r.publish(MARK, START));
    prices.refused(E::PriceMoveTooLarge, |r| r.publish(2 * MARK, later));
    prices.refused(E::ZeroPrice, |r| r.reset(0, later));
    prices.refused(E::PriceTooHigh, |r| r.reset(MAX_PRICE + 1, later));
    prices.refused(E::PriceFromTheFuture, |r| r.reset(MARK, later + 1));
    let mut soon = case(&prices, |r| r.w.markets[0].params.min_publish_gap = 60);
    soon.refused(E::PricePublishedTooSoon, |r| r.publish(MARK, later));
    let mut unseeded = case(&prices, |r| r.w.markets[0].price.price = 0);
    unseeded.refused(E::FeedNotSeeded, |r| r.publish(MARK, later));

    let open = SESSION_OPEN;
    let closed = SESSION_CLOSED;
    let (stock, crypto) = (STOCK_CLASS, CRYPTO_CLASS);
    r.refused(E::SessionTransitionInvalid, |r| r.session(stock, open));
    r.refused(E::SessionTransitionInvalid, |r| r.session(stock, 7));
    r.refused(E::SessionNotAllowed, |r| r.session(crypto, closed));
    r.refused(E::FundingSettingsInvalid, |r| {
        r.session(UNKNOWN_CLASS, closed)
    });
    r.refused(E::InvalidMarketParams, |r| {
        let inputs = StepInputs {
            interval: 0,
            ..r.inputs()
        };
        let now = r.w.now;
        settle_clock(&mut r.clock, &mut r.w.markets[0].book, &inputs, now)
    });
    r.refused(E::InvalidMarketParams, |r| {
        let now = r.w.now;
        start_clock(&mut r.clock, 0, now)
    });
}

#[test]
fn a_refused_margin_mode_or_bucket_move_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let mut r = with_bucket(&b, c);
    let d = r.key(c.dave);
    let fees = r.key(FEE_SEAT);
    let (on, off) = (true, false);
    r.refused(E::ReservedSeat, |r| r.mode_as(FEE_SEAT, fees, 5, on, on));
    r.refused(E::ChainIncomplete, |r| r.mode_as(c.alice, a, 5, on, off));
    r.refused(E::NotSeatOwner, |r| r.mode_as(c.alice, STRANGER, 5, on, on));
    r.refused(E::SeatNotOpen, |r| {
        r.mode_as(NEVER_TAKEN, NOBODY, 5, on, on)
    });
    r.refused(E::MarginModeLocked, |r| r.mode_as(c.alice, a, 0, on, on));
    r.refused(E::MarginModeLocked, |r| r.mode_as(c.alice, a, 4, on, on));
    r.refused(E::IsolatedNeedsInlineSlot, |r| {
        r.mode_as(c.alice, a, 5, on, on)
    });
    r.refused(E::MarginModeLocked, |r| r.mode_as(c.dave, d, 5, off, on));
    r.untouched(|r| r.mode_as(c.dave, d, 5, on, on).unwrap());

    r.refused(E::ZeroAmount, |r| r.move_as(c.dave, d, 5, 0, on));
    r.refused(E::ReservedSeat, |r| r.move_as(FEE_SEAT, fees, 5, 1, on));
    r.refused(E::ChainIncomplete, |r| r.move_as(c.dave, d, 5, 1, off));
    r.refused(E::NotSeatOwner, |r| r.move_as(c.dave, STRANGER, 5, 1, on));
    r.refused(E::NotIsolated, |r| r.move_as(c.dave, d, 0, 1, on));
    r.refused(E::IsolatedInflowClosed, |r| {
        r.move_flowing(c.dave, d, 5, 1, on, off)
    });
    let too_much = 2 * RICH as i64;
    r.refused(E::InsufficientCollateral, |r| {
        r.move_as(c.dave, d, 5, too_much, on)
    });
    r.refused(E::IsolatedBucketShort, |r| {
        r.move_as(c.dave, d, 5, -10_000, on)
    });
    r.refused(E::IsolatedBucketShort, |r| {
        r.move_as(c.dave, d, 5, -4_500, on)
    });

    let mut short = case(&r, |r| r.w.markets[0].params.uncovered_shortfall = 1);
    short.refused(E::ShortfallOutstanding, |r| r.move_as(c.dave, d, 5, 1, on));
    let mut settling = case(&r, |r| {
        r.w.markets[2].params.oracle_health = ORACLE_SETTLING
    });
    settling.refused(E::OracleIncident, |r| r.move_as(c.dave, d, 5, 1, on));
    let mut stale = case(&r, |r| r.w.now += STALE);
    stale.refused(E::StalePrice, |r| r.move_as(c.dave, d, 5, -10, on));

    let mut levered = r.clone();
    levered.trade(1, c.dave, c.bob, 900);
    levered.refused(E::InsufficientMargin, |r| {
        r.move_as(c.dave, d, 5, 950_000, on)
    });
}

#[test]
fn a_refused_liquidation_leaves_every_byte() {
    let (b, c) = base();
    let (debt, carol) = with_debtor(&b, c);
    let d = debt.key(c.dave);
    let fees = debt.key(FEE_SEAT);
    let any = request(carol, u64::MAX);
    let none = LiquidationRequest { size: 0, ..any };
    let own = request(c.dave, u64::MAX);
    let mut r = debt.clone();
    r.refused(E::NotPerpMarket, |r| r.liquidate_as(SPOT, c.dave, d, any));
    r.refused(E::ZeroAmount, |r| r.liquidate_as(3, c.dave, d, none));
    r.refused(E::ReservedSeat, |r| r.liquidate_as(3, FEE_SEAT, fees, any));
    r.refused(E::SelfLiquidation, |r| r.liquidate_as(3, c.dave, d, own));
    r.refused(E::NotSeatOwner, |r| {
        r.liquidate_as(3, c.dave, STRANGER, any)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.liquidate_as(3, NEVER_TAKEN, NOBODY, any)
    });
    let mut paused = case(&debt, |r| r.w.paused = true);
    paused.refused(E::ExchangePaused, |r| r.liquidate_as(3, c.dave, d, any));
    let mut halted = case(&debt, |r| r.w.markets[3].params.status = STATUS_PAUSED);
    halted.refused(E::MarketPaused, |r| r.liquidate_as(3, c.dave, d, any));
    let mut cramped = case(&debt, |r| r.w.journal.truncate(1));
    cramped.refused(E::JournalFull, |r| r.liquidate_as(3, c.dave, d, any));
    let mut invalid = case(&debt, |r| r.w.markets[3].params.tick = 0);
    invalid.refused(E::InvalidMarketParams, |r| {
        r.liquidate_as(3, c.dave, d, any)
    });
    let mut blocked = debt.clone();
    blocked.access_as(c.dave, d, blocking(), true).unwrap();
    blocked.refused(E::SeatBlocked, |r| r.liquidate_as(3, c.dave, d, any));

    let statuses = [
        (LiquidationStatus::TargetSeatNotOpen, NEVER_TAKEN, u64::MAX),
        (LiquidationStatus::NoPosition, c.dave, u64::MAX),
        (LiquidationStatus::NotLiquidatable, c.alice, u64::MAX),
        (LiquidationStatus::WorstPriceExceeded, carol, 100),
    ];
    for (status, target, worst) in statuses {
        let mut r = debt.clone();
        let seat = r.funded(RICH);
        let owner = r.key(seat);
        let asked = request(target, worst);
        let outcome = r.untouched(|r| r.liquidate_as(3, seat, owner, asked).unwrap());
        assert_eq!(outcome.status, status);
    }
    let mut stale = case(&debt, |r| r.w.now += STALE);
    let outcome = stale.untouched(|r| r.liquidate_as(3, c.dave, d, any).unwrap());
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    let mut thin = debt.clone();
    let poor = thin.funded(10);
    let owner = thin.key(poor);
    let outcome = thin.untouched(|r| r.liquidate_as(3, poor, owner, any).unwrap());
    let short_margin = LiquidationStatus::LiquidatorMarginInsufficient;
    assert_eq!(outcome.status, short_margin);
}

#[test]
fn a_liquidator_with_no_slot_to_take_leaves_every_byte() {
    let (b, c) = base_with(TIGHT_PAGE, HEAP_CAP);
    let mut r = b.clone();
    let carol = r.funded(2_000);
    r.trade(5, carol, c.dave, LOTS);
    r.set_mark(5, 840);
    let a = r.key(c.alice);
    let any = request(carol, u64::MAX);
    let outcome = r.untouched(|r| r.liquidate_as(5, c.alice, a, any).unwrap());
    assert_eq!(outcome.status, LiquidationStatus::LiquidatorSlotsFull);
}

#[test]
fn a_refused_liquidation_sweep_leaves_every_byte() {
    let (b, c) = base();
    let (debt, _) = with_debtor(&b, c);
    let d = debt.key(c.dave);
    let fees = debt.key(FEE_SEAT);
    let (one, none) = (range(1), range(0));
    let mut r = debt.clone();
    r.refused(E::NotPerpMarket, |r| r.sweep_as(SPOT, c.dave, d, one));
    r.refused(E::ZeroAmount, |r| r.sweep_as(3, c.dave, d, none));
    r.refused(E::NotSeatOwner, |r| r.sweep_as(3, c.dave, STRANGER, one));
    r.refused(E::SeatNotOpen, |r| r.sweep_as(3, NEVER_TAKEN, NOBODY, one));
    r.refused(E::ReservedSeat, |r| r.sweep_as(3, FEE_SEAT, fees, one));
    r.refused(E::NotPerpMarket, |r| {
        r.sweep_accounts_as(SPOT, c.dave, d, one)
    });
    r.refused(E::ZeroAmount, |r| r.sweep_accounts_as(3, c.dave, d, none));
    r.refused(E::NotSeatOwner, |r| {
        r.sweep_accounts_as(3, c.dave, STRANGER, one)
    });
    let mut paused = case(&debt, |r| r.w.paused = true);
    paused.refused(E::ExchangePaused, |r| r.sweep_as(3, c.dave, d, one));
    paused.refused(E::ExchangePaused, |r| {
        r.sweep_accounts_as(3, c.dave, d, one)
    });
    let mut halted = case(&debt, |r| r.w.markets[3].params.status = STATUS_PAUSED);
    halted.refused(E::MarketPaused, |r| r.sweep_as(3, c.dave, d, one));
    halted.refused(E::MarketPaused, |r| r.sweep_accounts_as(3, c.dave, d, one));

    let all = range(u64::MAX);
    let mut stale = case(&debt, |r| r.w.now += STALE);
    let swept = stale.untouched(|r| r.sweep_as(3, c.dave, d, all).unwrap());
    assert_eq!(swept.stopped, Some(LiquidationStatus::StalePrice));
    let mut healthy = b.clone();
    let swept = healthy.untouched(|r| r.sweep_as(3, c.dave, d, all).unwrap());
    assert_eq!((swept.stopped, swept.taken), (None, 0));
    let swept = healthy.untouched(|r| r.sweep_accounts_as(3, c.dave, d, all).unwrap());
    assert_eq!(swept.range.taken, 0);
}

#[test]
fn a_refused_cover_reconcile_or_fee_move_leaves_every_byte() {
    let (b, c) = base();
    let mut r = case(&b, |r| r.w.markets[0].params.uncovered_shortfall = 1);
    let reserved = [FEE_SEAT, INSURANCE_SEAT];
    let seats = [c.alice, c.dave, NEVER_TAKEN, OUT_OF_RANGE];
    for seat in seats.into_iter().chain(reserved) {
        for room in [None, Some(0)] {
            let paid = r.untouched(|r| r.cover(0, seat, room).unwrap());
            assert_eq!(paid, CoverTally::default());
        }
    }
    let paid = r.untouched(|r| r.cover_range(0, None).unwrap());
    assert_eq!(paid, CoverTally::default());
    let mut invalid = case(&r, |r| r.w.markets[0].params.tick = 0);
    invalid.refused(E::InvalidMarketParams, |r| r.cover(0, c.dave, None));
    invalid.refused(E::InvalidMarketParams, |r| r.cover_range(0, None));

    r.refused(E::ZeroAmount, |r| r.reconcile(0));
    r.refused(E::ShortfallOutstanding, |r| r.collect(Asset::Collateral, 1));
    let mut clear = b.clone();
    clear.refused(E::NoShortfallRecorded, |r| r.reconcile(8));
    clear.refused(E::ZeroAmount, |r| r.fees_to_insurance(0));
    clear.refused(E::InsufficientCollateral, |r| r.fees_to_insurance(RICH));
    let cash = Asset::Collateral;
    clear.refused(E::ZeroAmount, |r| r.collect(cash, 0));
    clear.refused(E::InsufficientCollateral, |r| r.collect(cash, RICH));
    clear.refused(E::InsufficientBalance, |r| r.collect(Asset::Spot(BASE), 1));
    let mut settling = case(&b, |r| {
        r.w.markets[2].params.oracle_health = ORACLE_SETTLING
    });
    settling.refused(E::OracleIncident, |r| r.collect(Asset::Collateral, 1));
}

#[test]
fn a_refused_exit_call_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let d = b.key(c.dave);
    let lower = [stop(800)];
    let mut r = b.clone();
    r.refused(E::ExitInvalid, |r| r.set_exits_as(0, c.alice, a, &[]));
    let too_many = [stop(800); EXITS_PER_CALL + 1];
    r.refused(E::ExitInvalid, |r| r.set_exits_as(0, c.alice, a, &too_many));
    r.refused(E::NotPerpMarket, |r| {
        r.set_exits_as(SPOT, c.alice, a, &lower)
    });
    r.refused(E::NotSeatOwner, |r| {
        r.set_exits_as(0, c.alice, STRANGER, &lower)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.set_exits_as(0, NEVER_TAKEN, NOBODY, &lower)
    });
    r.refused(E::ExitInvalid, |r| r.set_exits_as(0, c.dave, d, &lower));
    let wrong_side = [stop(1_100)];
    r.refused(E::ExitInvalid, |r| {
        r.set_exits_as(0, c.alice, a, &wrong_side)
    });
    let past_limit = [stop(800); EXITS_PER_CALL];
    r.refused(E::ExitLimit, |r| r.set_exits_as(0, c.alice, a, &past_limit));

    let upper = [take_profit(1_100)];
    let gone = r.set_exits_as(0, c.alice, a, &upper).unwrap()[0].unwrap();
    r.cancel_exit_as(0, c.alice, a, gone).unwrap();
    r.refused(E::ExitNotFound, |r| r.cancel_exit_as(0, c.alice, a, gone));
    r.refused(E::ExitNotFound, |r| r.cancel_exit_as(1, c.alice, a, c.stop));
    r.refused(E::NotSeatOwner, |r| {
        r.cancel_exit_as(0, c.alice, STRANGER, c.stop)
    });
    r.refused(E::SeatNotOpen, |r| {
        r.cancel_exit_as(0, NEVER_TAKEN, NOBODY, c.stop)
    });

    let unknown = ExitSpec {
        kind: 9,
        ..stop(800)
    };
    let (held, lower) = (c.stop, stop(800));
    r.refused(E::ExitInvalid, |r| {
        r.replace_exit_as(0, c.alice, a, held, &unknown)
    });
    r.refused(E::NotPerpMarket, |r| {
        r.replace_exit_as(SPOT, c.alice, a, held, &lower)
    });
    r.refused(E::NotSeatOwner, |r| {
        r.replace_exit_as(0, c.alice, STRANGER, held, &lower)
    });
    r.refused(E::ExitNotFound, |r| {
        r.replace_exit_as(0, c.alice, a, gone, &lower)
    });
    let other_kind = take_profit(1_100);
    r.refused(E::ExitInvalid, |r| {
        r.replace_exit_as(0, c.alice, a, held, &other_kind)
    });
    let wrong_side = stop(1_100);
    r.refused(E::ExitInvalid, |r| {
        r.replace_exit_as(0, c.alice, a, held, &wrong_side)
    });

    r.refused(E::NotSeatOwner, |r| r.cancel_exits_as(0, c.alice, STRANGER));
    r.refused(E::SeatNotOpen, |r| {
        r.cancel_exits_as(0, NEVER_TAKEN, NOBODY)
    });
    assert_eq!(r.untouched(|r| r.cancel_exits_as(0, c.dave, d).unwrap()), 0);
    r.refused(E::SeatOutOfRange, |r| r.reap(OUT_OF_RANGE));
    assert_eq!(r.untouched(|r| r.reap(c.alice).unwrap()), 0);
}

#[test]
fn a_refused_exit_on_an_order_leaves_every_byte() {
    let (b, c) = base();
    let a = b.key(c.alice);
    let d = b.key(c.dave);
    let opening = limit(Side::Bid, MARK, 1);
    let lower = [stop(800)];
    let higher = [stop(1_100)];
    let mut r = b.clone();
    r.refused(E::ExitInvalid, |r| {
        r.check_attached_as(0, c.dave, d, opening, &[])
    });
    let too_many = [stop(800); EXITS_PER_CALL + 1];
    r.refused(E::ExitLimit, |r| {
        r.check_attached_as(0, c.dave, d, opening, &too_many)
    });
    let closing = reduce_only(ioc(Side::Ask, MARK, 1));
    r.refused(E::InvalidOrderFlags, |r| {
        r.check_attached_as(0, c.alice, a, closing, &higher)
    });
    r.refused(E::NotPerpMarket, |r| {
        r.check_attached_as(SPOT, c.dave, d, opening, &lower)
    });
    r.refused(E::NotSeatOwner, |r| {
        r.check_attached_as(0, c.dave, STRANGER, opening, &lower)
    });
    let against = limit(Side::Ask, MARK, 1);
    r.refused(E::ExitOnClosingOrder, |r| {
        r.check_attached_as(0, c.alice, a, against, &higher)
    });
    r.refused(E::ExitInvalid, |r| {
        r.check_attached_as(0, c.dave, d, opening, &higher)
    });
}

#[test]
fn an_exit_refused_for_room_leaves_every_byte_when_no_exit_is_stale() {
    let (b, c) = base_with(PAGE_SLOTS, 1);
    let a = b.key(c.alice);
    let d = b.key(c.dave);
    let mut r = b.clone();
    let upper = [take_profit(1_100)];
    r.refused(E::HeapFull, |r| r.set_exits_as(0, c.alice, a, &upper));
    let second = [stop(800)];
    r.refused(E::HeapBestEffortFull, |r| {
        r.set_exits_as(0, c.alice, a, &second)
    });
    let opening = limit(Side::Bid, MARK, 1);
    r.refused(E::HeapFull, |r| {
        r.check_attached_as(0, c.dave, d, opening, &second)
    });

    let (b, c) = base_with(TIGHT_PAGE, HEAP_CAP);
    let a = b.key(c.alice);
    let mut r = b.clone();
    r.refused(E::PoolFull, |r| r.set_exits_as(0, c.alice, a, &second));

    let (b, c) = base();
    let a = b.key(c.alice);
    let mut limited = case(&b, |r| r.home_pool(c.alice).set_limits(u32::MAX, 1));
    limited.refused(E::PoolKindLimit, |r| r.set_exits_as(0, c.alice, a, &second));
    let mut reserved = case(&b, |r| r.home_pool(c.alice).set_reserve(PAGE_SLOTS));
    reserved.refused(E::PoolReserveOnly, |r| {
        r.set_exits_as(0, c.alice, a, &second)
    });
}

#[test]
fn an_idle_exit_pass_leaves_every_byte() {
    let (b, _) = base();
    let most = MAX_FIRES_PER_PASS;
    let mut r = b.clone();
    for max in [0, most + 1] {
        let pass = r.untouched(|r| r.fire(0, max).unwrap());
        assert_eq!(pass.idle, Some(ExitIdle::BadBudget));
    }
    let pass = r.untouched(|r| r.fire(0, most).unwrap());
    assert_eq!((pass.idle, pass.fired), (None, 0));
    let pass = r.untouched(|r| r.fire(SPOT, most).unwrap());
    assert_eq!(pass.idle, Some(ExitIdle::NotPerp));
    let mut paused = case(&b, |r| r.w.paused = true);
    let pass = paused.untouched(|r| r.fire(0, most).unwrap());
    assert_eq!(pass.idle, Some(ExitIdle::ExchangePaused));
    let mut halted = case(&b, |r| r.w.markets[0].params.status = STATUS_PAUSED);
    let pass = halted.untouched(|r| r.fire(0, most).unwrap());
    assert_eq!(pass.idle, Some(ExitIdle::MarketPaused));
    let mut stale = case(&b, |r| r.w.now += STALE);
    let pass = stale.untouched(|r| r.fire(0, most).unwrap());
    assert_eq!(pass.idle, Some(ExitIdle::MarkNotUsable));
}

#[test]
fn a_refused_wind_down_leaves_every_byte() {
    let (b, c) = base();
    let mut r = case(&b, |r| r.w.now = START + 10_000);
    let feed = r.dead_feed(3_600);
    let (admin, anyone) = (Starter::Admin, Starter::Anyone);
    r.refused(E::WindDownState, |r| r.start_wind(SPOT, &feed, MARK, admin));
    let never = r.dead_feed(0);
    r.refused(E::WindDownEarly, |r| r.start_wind(0, &never, MARK, admin));
    let not_twice = r.dead_feed(6_000);
    r.refused(E::WindDownEarly, |r| {
        r.start_wind(0, &not_twice, MARK, anyone)
    });
    let unfed = DeadFeed {
        source_publish_time: 0,
        ..feed
    };
    r.refused(E::WindDownEarly, |r| r.start_wind(0, &unfed, MARK, admin));
    let shut = DeadFeed {
        session: SESSION_CLOSED,
        ..feed
    };
    r.refused(E::WindDownEarly, |r| r.start_wind(0, &shut, MARK, admin));
    r.refused(E::WindDownPrice, |r| r.start_wind(0, &feed, 0, admin));
    r.refused(E::WindDownPrice, |r| r.start_wind(0, &feed, 1_100, admin));
    let off_mark = MARK + 10;
    r.refused(E::WindDownPrice, |r| {
        r.start_wind(0, &feed, off_mark, anyone)
    });
    let mut fresh = case(&b, |r| r.w.now = START + 1);
    let fresh_feed = DeadFeed {
        now: START + 1,
        ..feed
    };
    fresh.refused(E::WindDownEarly, |r| {
        r.start_wind(0, &fresh_feed, MARK, admin)
    });

    r.refused(E::WindDownState, |r| r.settle(0, c.alice));
    let mut wound = r.clone();
    wound.start_wind(0, &feed, MARK, admin).unwrap();
    wound.refused(E::WindDownState, |r| r.start_wind(0, &feed, MARK, admin));
    wound.refused(E::WindDownState, |r| r.settle(SPOT, c.alice));
    for seat in [NEVER_TAKEN, c.dave] {
        let settled = wound.untouched(|r| r.settle(0, seat).unwrap());
        assert_eq!(settled, WindDownSettlement::default());
    }
    let mut cramped = case(&wound, |r| r.w.journal.truncate(1));
    cramped.refused(E::JournalFull, |r| r.settle(0, c.alice));
}

#[test]
fn a_refused_meter_or_sidecar_call_leaves_every_byte() {
    let (b, c) = base();
    let mut r = b.clone();
    r.refused(E::ScanRange, |r| r.scan(0));
    r.refused(E::ScanRange, |r| r.scan(SCAN_SEATS_PER_CALL + 1));
    r.refused(E::ApplyOutOfOrder, |r| r.apply(0));
    let mut pending = case(&b, |r| {
        r.meter.sweep_next = 1;
        r.meter.sweep_epoch = r.w.header.debt_epoch;
    });
    pending.refused(E::SweepPending, |r| r.scan(8));
    pending.refused(E::ApplyOutOfOrder, |r| r.apply(1));

    let (alice, nobody) = (c.alice, OUT_OF_RANGE);
    r.refused(E::InvariantBroken, |r| {
        set_wait_bits(&mut r.rows, alice, 0xff)
    });
    r.refused(E::ChainIncomplete, |r| {
        set_wait_bits(&mut r.rows, nobody, 1)
    });
    r.refused(E::ChainIncomplete, |r| {
        set_principal(&mut r.rows, nobody, 1)
    });
}

/// The one refusal here that does not leave every byte: a vault that finds a single free
/// seat has taken it before the second take is refused. The call still fails, and the
/// instruction passes the failure on, so the transaction and the taken seat with it are
/// discarded.
#[test]
fn a_vault_that_finds_one_free_seat_is_refused() {
    let (b, _) = base();
    let mut free = 0;
    let mut probe = b.clone();
    while probe.take([77; 32]).is_ok() {
        free += 1;
    }
    let mut r = b.clone();
    for _ in 1..free {
        r.take([77; 32]).unwrap();
    }
    assert_eq!(r.vault_seats([78; 32]), Err(E::SeatTableFull));
}
