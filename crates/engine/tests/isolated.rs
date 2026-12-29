//! Isolated margin (`docs/next-layout/02-money-margin-and-liquidation.md`, section 4): a
//! market held in isolated margin keeps its money in its bucket, is judged on the bucket
//! alone, never loses more than the bucket, and never moves the cross account except
//! through an explicit move, a return to cross or a close.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const PLENTY: u64 = 100_000_000;
const ISO: usize = 0;
const CROSS: usize = 1;
const HEAP_CAP: u32 = 64;
const SECRET: [u8; 16] = [7; 16];

/// A world of two markets with the sidecar rows, the eight pool pages, the undo scratch
/// and the heap of market `ISO`.
struct Iso {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heap: Vec<u8>,
    meter: Meter,
    inflow_open: bool,
    /// Whether calls open places (`OverflowStore::open_places`), as the program does while
    /// attached exits are open.
    places: bool,
    /// `Env::max_steps` of an order.
    steps: u32,
    /// `Env::exchange_paused` of a move.
    paused: bool,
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
        .map(|page| Some(bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice())));
    let pages: [Option<&mut [u8]>; HOME_PAGES] =
        core::array::from_fn(|_| supplied.next().flatten());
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

fn env_of(now: i64, risks: &[MarketRisk]) -> Env<'_> {
    Env {
        now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: risks,
        hash: sha,
    }
}

/// Five times leverage, 2,000 bps of initial margin and 500 of maintenance, a 10 bps
/// taker fee, no funding, half of each liquidation penalty to the insurance seat.
fn five_times(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.im_bps = 2_000;
    params.mm_bps = 500;
    params.taker_fee_bps = 10;
    params.funding_cap_bps = 0;
    params.band_bps = 1_500;
    params.liq_insurance_share_bps = 5_000;
    params
}

impl Iso {
    fn new() -> Iso {
        Iso::sized(16, 8)
    }

    /// `seats` seats and room for `book` orders a side on each market.
    fn sized(seats: usize, book: usize) -> Iso {
        let mut w = World::new(seats, book);
        w.add_market(five_times(0));
        w.add_market(five_times(1));
        let mut heap = vec![0u8; TriggerHeap::byte_len(HEAP_CAP).unwrap()];
        TriggerHeap::init(&mut heap, HEAP_CAP).unwrap();
        let mut iso = Iso {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(64)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
            meter: Meter {
                cap: u64::MAX,
                ..Zeroable::zeroed()
            },
            inflow_open: true,
            places: false,
            steps: 8,
            paused: false,
        };
        iso.set_mark(ISO, 100);
        iso.set_mark(CROSS, 100);
        iso
    }

    fn open(&mut self) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let free = ledger.header.free_head as u8;
        let key = [100u8.wrapping_add(free); 32];
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        seat
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let seat = self.open();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
        seat
    }

    fn set_mark(&mut self, m: usize, price: u64) {
        let now = self.w.now;
        self.w.markets[m].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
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

    fn guarded<T>(
        &mut self,
        call: impl FnOnce(&mut World, &mut OverflowStore<'_>, bool) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let before = self.snapshot();
        let inflow_open = self.inflow_open;
        let places = self.places;
        let result = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            if places {
                store.open_places();
            }
            call(&mut self.w, &mut store, inflow_open)
        };
        if result.is_err() {
            assert!(before == self.snapshot(), "a refused call changed state");
        }
        self.check();
        result
    }

    fn mode(&mut self, seat: u32, m: usize, isolated: bool) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store, _| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            set_margin_mode(
                &mut ledger,
                Some(store),
                Trader { seat, owner: &key },
                m as u8,
                isolated,
            )
        })
    }

    fn fund(&mut self, seat: u32, m: usize, amount: i64) -> EngineResult<i64> {
        let key = self.w.key(seat);
        let exchange_paused = self.paused;
        self.guarded(|w, store, inflow_open| {
            let risks = risks_of(w);
            let env = Env {
                exchange_paused,
                ..env_of(w.now, &risks)
            };
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            move_isolated(
                &mut ledger,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                m as u8,
                amount,
                inflow_open,
            )
        })
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let max_steps = self.steps;
        self.guarded(|w, store, _| {
            let risks = risks_of(w);
            let env = Env {
                max_steps,
                ..env_of(w.now, &risks)
            };
            let mut view = w.markets[m].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_order_under(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                &order,
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                &mut w.fills,
            )
        })
    }

    /// `buyer` takes `lots` from `seller`'s ask at `price`; the filled size.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) -> u64 {
        if self
            .place(m, seller, limit(Side::Ask, price, lots))
            .is_err()
        {
            return 0;
        }
        let filled = self
            .place(m, buyer, ioc(Side::Bid, price, lots))
            .map_or(0, |outcome| outcome.filled);
        let left = self.w.markets[m].resting(Side::Ask);
        for order in left.iter().filter(|order| order.seat == seller) {
            self.cancel(m, seller, order.sequence).unwrap();
        }
        filled
    }

    fn cancel(&mut self, m: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store, _| {
            let mut view = w.markets[m].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cancel_order(
                &mut ledger,
                &mut view,
                Some(store),
                Trader { seat, owner: &key },
                order_seq,
            )
        })
    }

    fn liquidate(&mut self, m: usize, liquidator: u32, target: u32) -> LiquidationOutcome {
        let key = self.w.key(liquidator);
        let short = self.wide(target).slot(m).unwrap().base < 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        self.guarded(|w, store, _| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[m].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            liquidate(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader {
                    seat: liquidator,
                    owner: &key,
                },
                &request,
            )
        })
        .unwrap()
    }

    fn withdraw(&mut self, seat: u32, amount: u64, with_store: bool) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store, _| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            withdraw(
                &mut ledger,
                with_store.then_some(store),
                &env,
                Trader { seat, owner: &key },
                Asset::Collateral,
                amount,
            )?;
            w.custody_collateral -= i128::from(amount);
            Ok(())
        })
    }

    fn close(&mut self, seat: u32) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, _, _| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            close_seat(&mut ledger, Trader { seat, owner: &key })
        })
    }

    /// Deposits into `seat` what takes its collateral up to `target`.
    fn top_up(&mut self, seat: u32, target: i64) {
        let short = target - self.collateral(seat);
        assert!(short >= 0, "seat {seat} already holds more than {target}");
        if short > 0 {
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            deposit(&mut ledger, seat, Asset::Collateral, short as u64).unwrap();
            self.w.custody_collateral += i128::from(short);
        }
    }

    fn recorded(&self, m: usize) -> u64 {
        self.w.markets[m].params.uncovered_shortfall
    }

    /// `cover_shortfall` of `seat` against market `m`'s record, with or without the pool.
    fn cover(&mut self, m: usize, seat: u32, with_store: bool) -> EngineResult<u64> {
        self.guarded(|w, store, _| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cover_shortfall(
                &mut ledger,
                &mut w.markets[m].params,
                with_store.then_some(store),
                seat,
            )
        })
    }

    /// `cover_shortfall_range` over the whole table against market `m`'s record.
    fn cover_range(&mut self, m: usize, with_store: bool) -> EngineResult<u64> {
        self.guarded(|w, store, _| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cover_shortfall_range(
                &mut ledger,
                &mut w.markets[m].params,
                with_store.then_some(store),
                0,
                u16::MAX,
            )
        })
    }

    /// One `reconcile_shortfall_named` call of `count` seats over both markets.
    fn reconcile(&mut self, count: u16) -> EngineResult<u64> {
        self.guarded(|w, store, _| {
            let mut markets: Vec<MarketParams> = w.markets.iter().map(|m| m.params).collect();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let removed =
                reconcile_shortfall_named(&mut ledger, &mut markets, Some(&*store), count)?;
            for (market, after) in w.markets.iter_mut().zip(markets) {
                market.params = after;
            }
            Ok(removed)
        })
    }

    /// The custody meter's scan of the whole table, both markets on risk page 0.
    fn scan(&mut self) -> Scan {
        let recorded = self.recorded(ISO) + self.recorded(CROSS);
        let mut meter = self.meter;
        let scan = self
            .guarded(|w, store, _| {
                let mut ledger = ledger(&mut w.header, &mut w.seats);
                scan_shortfall(&mut ledger, &mut meter, Some(&*store), 0b11, recorded, 64)
            })
            .unwrap();
        self.meter = meter;
        scan
    }

    /// Applies the meter's pending sweep to risk page 0.
    fn apply(&mut self) -> EngineResult<u64> {
        let debt_epoch = self.w.header.debt_epoch;
        let mut markets: Vec<MarketParams> = self.w.markets.iter().map(|m| m.params).collect();
        let removed = apply_sweep(&mut self.meter, debt_epoch, 0b11, 0, &mut markets)?;
        for (market, after) in self.w.markets.iter_mut().zip(markets) {
            market.params = after;
        }
        Ok(removed)
    }

    fn place_shared(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        self.guarded(|w, store, _| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[m].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_shared_order(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                &order,
                SharedLimits { show_cap: PLENTY },
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                &mut w.fills,
            )
        })
    }

    /// `set_exits` of `specs` on `seat`'s position on market `ISO`, at the mark.
    fn set_exits(
        &mut self,
        seat: u32,
        specs: &[ExitSpec],
    ) -> EngineResult<Result<[Option<ExitHandle>; EXITS_PER_CALL], EngineError>> {
        let key = self.w.key(seat);
        let now = self.w.now;
        let mark = Some(self.w.markets[ISO].price.price);
        let set = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[ISO].as_mut();
            let parents = Parents::of(&view, now);
            set_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader { seat, owner: &key },
                specs,
                Some(&parents),
            )
        };
        self.check();
        set
    }

    /// One pass of market `ISO`'s exits.
    fn fire(&mut self, max: usize) -> ExitPass {
        let places = self.places;
        let pass = {
            let w = &mut self.w;
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            if places {
                store.open_places();
            }
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let mut view = w.markets[ISO].as_mut();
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
                    retry_delay: 10,
                },
                |_, _| {},
            )
            .unwrap()
        };
        self.check();
        pass
    }

    /// Releases the seat's records on market `ISO` that protect nothing any more.
    fn reap(&mut self, seat: u32) -> u32 {
        let now = self.w.now;
        let released = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[ISO].as_mut();
            let parents = Parents::of(&view, now);
            reap_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                seat,
                ISO as u8,
                now,
                8,
                Some(&parents),
            )
            .unwrap()
        };
        self.check();
        released
    }

    /// Lets `seat`'s home page claim no slot of kind exit beyond those it holds.
    fn close_exit_room(&mut self, seat: u32) {
        let at = (home_page(seat).unwrap() - 1) as usize;
        let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut self.pages[at])).unwrap();
        let live = pool.header().live_exit;
        pool.set_limits(u32::MAX, live);
    }

    /// Whether each of `seat`'s inline slots lists an exit or a place.
    fn listing(&self, seat: u32) -> [bool; SEAT_SLOTS] {
        exit_slots_of(&self.rows, seat).unwrap()
    }

    /// `read` with the pool, writing nothing back.
    fn with_store<T>(&self, read: impl FnOnce(&World, &OverflowStore<'_>) -> T) -> T {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        read(&self.w, &store)
    }

    fn wide(&self, seat: u32) -> Wide {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let stored = self.w.seats[seat as usize];
        let overflow = store.load(seat, &stored).unwrap();
        Wide {
            overflow,
            ..Wide::inline(stored)
        }
    }

    fn cash(&self, seat: u32, m: usize) -> i64 {
        self.wide(seat).bucket_cash(m).unwrap()
    }

    fn collateral(&self, seat: u32) -> i64 {
        self.w.seats[seat as usize].collateral
    }

    fn cross_equity(&self, seat: u32) -> i128 {
        self.wide(seat).equity(&risks_of(&self.w)).unwrap()
    }

    /// Custody against every seat's collateral, bucket cash and positions; each market's
    /// longs against its shorts; every bucket row agreeing with its seat.
    fn check(&self) {
        let mut money = 0i128;
        let mut net = vec![0i128; self.w.markets.len()];
        for (at, seat) in self.w.seats.iter().enumerate() {
            let row = &self.rows[at * SIDECAR_ROW_LEN..(at + 1) * SIDECAR_ROW_LEN];
            if !seat.is_open() {
                assert!(
                    row[..96].iter().all(|byte| *byte == 0),
                    "a closed seat has no bucket"
                );
                continue;
            }
            let wide = self.wide(at as u32);
            money += i128::from(seat.collateral);
            money += wide
                .overflow
                .cash
                .iter()
                .map(|cash| i128::from(*cash))
                .sum::<i128>();
            for slot in 0..SEAT_SLOTS {
                let isolated = seat.isolated & (1 << slot) != 0;
                assert_eq!(
                    row[slot * 24 + 17],
                    u8::from(isolated),
                    "the row mirrors the mode"
                );
            }
            for (market, slot) in wide.positions() {
                let index = self.w.markets[market].book.funding_index;
                let unpaid = i128::from(slot.base) * i128::from(index - slot.funding_checkpoint);
                money += i128::from(slot.quote) - unpaid;
                net[market] += i128::from(slot.base);
            }
        }
        assert_eq!(money, self.w.custody_collateral, "custody");
        assert!(net.iter().all(|lots| *lots == 0), "longs equal shorts");
    }
}

/// A trader with 1,000 of collateral holding market 0 in isolated margin, a counterparty
/// and a liquidator with plenty.
fn isolated_trader() -> (Iso, u32, u32, u32) {
    let mut iso = Iso::new();
    let trader = iso.funded(1_000);
    let maker = iso.funded(PLENTY);
    let liquidator = iso.funded(PLENTY);
    iso.mode(trader, ISO, true).unwrap();
    (iso, trader, maker, liquidator)
}

#[test]
fn the_bucket_alone_carries_the_initial_margin_of_an_isolated_order() {
    for (fund, filled) in [(101, 5), (100, 0)] {
        let (mut iso, trader, maker, _) = isolated_trader();
        assert_eq!(iso.fund(trader, ISO, fund), Ok(fund));
        assert_eq!(iso.collateral(trader), 1_000 - fund);
        assert_eq!(iso.trade(ISO, trader, maker, 100, 5), filled, "fund {fund}");
        if filled > 0 {
            assert_eq!(
                iso.cash(trader, ISO),
                fund - 1,
                "the fee comes from the bucket"
            );
            assert_eq!(
                iso.collateral(trader),
                1_000 - fund,
                "and never from collateral"
            );
        }
    }
}

#[test]
fn a_bucket_is_judged_liquidatable_on_its_own_numbers() {
    for (mark, liquidatable) in [(80, true), (82, false)] {
        let (mut iso, trader, maker, _) = isolated_trader();
        iso.fund(trader, ISO, 119).unwrap();
        assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
        iso.set_mark(ISO, mark);
        let risks = risks_of(&iso.w);
        let wide = iso.wide(trader);
        assert_eq!(
            wide.is_liquidatable(&risks, ISO, iso.w.now),
            Ok(liquidatable),
            "mark {mark}"
        );
        assert!(!wide.is_liquidatable(&risks, CROSS, iso.w.now).unwrap());
    }
}

#[test]
fn a_loss_past_the_bucket_is_paid_by_insurance_and_never_by_collateral() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    let insurance_fund = 10_000;
    {
        let mut ledger = ledger(&mut iso.w.header, &mut iso.w.seats);
        deposit(
            &mut ledger,
            INSURANCE_SEAT,
            Asset::Collateral,
            insurance_fund,
        )
        .unwrap();
        iso.w.custody_collateral += i128::from(insurance_fund);
    }
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    let collateral = iso.collateral(trader);
    iso.set_mark(ISO, 60);
    let outcome = iso.liquidate(ISO, liquidator, trader);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(iso.wide(trader).slot(ISO).unwrap().base, 0);
    assert!(outcome.insurance_paid > 0, "the bucket fell below zero");
    assert_eq!(iso.cash(trader, ISO), 0, "and insurance made it whole");
    assert_eq!(iso.collateral(trader), collateral, "collateral never paid");
    assert!(iso.wide(trader).seat.slot_is_isolated(0), "the mode stays");
}

#[test]
fn closing_an_isolated_position_returns_the_bucket_to_collateral() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.set_mark(ISO, 120);
    assert_eq!(iso.trade(ISO, maker, trader, 120, 5), 5);
    assert_eq!(iso.cash(trader, ISO), 0, "the bucket closed");
    assert_eq!(
        iso.collateral(trader),
        1_000 - 1 + 100,
        "the profit and the bucket, less the taker fee of the open, back in collateral"
    );
    assert!(iso.wide(trader).seat.slot_is_isolated(0));
}

/// The trader's snapshot on `market`, written with the pool.
fn snapshot_of(iso: &Iso, trader: u32, market: usize) -> SeatSnapshot {
    let key = iso.w.key(trader);
    let mut rows = iso.rows.clone();
    let mut pages = iso.pages.clone();
    let mut undo = iso.undo.clone();
    let store = store(&mut rows, &mut pages, &mut undo);
    let mut state = iso.w.markets[market].clone();
    let mut out = SeatSnapshot::zeroed();
    snapshot_seat(
        &iso.w.seats,
        &state.as_mut(),
        Some(&store),
        Trader {
            seat: trader,
            owner: &key,
        },
        &mut out,
    )
    .unwrap();
    out
}

fn bucket_block(snapshot: &SeatSnapshot) -> BucketCashBlock {
    bytemuck::pod_read_unaligned(
        &snapshot._seat_reserved[BUCKET_CASH_AT..BUCKET_CASH_AT + size_of::<BucketCashBlock>()],
    )
}

#[test]
fn a_view_shows_the_cash_of_its_market_s_bucket_and_nothing_for_a_cross_market() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    let cash = iso.cash(trader, ISO);
    assert_ne!(cash, 0);
    assert_eq!(
        bucket_block(&snapshot_of(&iso, trader, ISO)),
        BucketCashBlock {
            tag: BUCKET_CASH_TAG,
            market_id: ISO as u8,
            _padding: [0; 6],
            cash,
        }
    );
    assert_eq!(
        bucket_block(&snapshot_of(&iso, trader, CROSS)),
        BucketCashBlock::zeroed(),
        "a cross market has no bucket"
    );
    assert_eq!(
        bucket_block(&snapshot_of(&iso, maker, ISO)),
        BucketCashBlock::zeroed(),
        "the maker holds the market in cross margin"
    );
}

#[test]
fn a_funded_bucket_with_nothing_in_it_keeps_its_cash() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 200).unwrap();
    let other = iso.funded(1_000);
    iso.trade(CROSS, other, maker, 100, 1);
    assert_eq!(iso.cash(trader, ISO), 200);
}

#[test]
fn the_mode_changes_only_while_the_market_holds_nothing() {
    let mut iso = Iso::new();
    let trader = iso.funded(10_000);
    let maker = iso.funded(PLENTY);
    assert_eq!(iso.trade(ISO, trader, maker, 100, 2), 2);
    assert_eq!(
        iso.mode(trader, ISO, true),
        Err(EngineError::MarginModeLocked)
    );
    assert_eq!(iso.trade(ISO, maker, trader, 100, 2), 2);
    iso.place(ISO, trader, limit(Side::Bid, 90, 1)).unwrap();
    assert_eq!(
        iso.mode(trader, ISO, true),
        Err(EngineError::MarginModeLocked)
    );
    let seq = iso.w.markets[ISO].resting(Side::Bid)[0].sequence;
    iso.cancel(ISO, trader, seq).unwrap();
    assert_eq!(iso.mode(trader, ISO, true), Ok(()));
    iso.fund(trader, ISO, 500).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 1), 1);
    assert_eq!(
        iso.mode(trader, ISO, false),
        Err(EngineError::MarginModeLocked)
    );
    assert_eq!(iso.trade(ISO, maker, trader, 100, 1), 1);
    iso.fund(trader, ISO, 50).unwrap();
    assert_eq!(iso.mode(trader, ISO, false), Ok(()));
    assert_eq!(
        iso.collateral(trader),
        10_000 - 1 - 1,
        "the two taker fees alone"
    );
    assert_eq!(iso.cash(trader, ISO), 0);
}

#[test]
fn isolated_margin_needs_a_free_inline_slot() {
    let mut iso = Iso::new();
    for id in 2..6 {
        iso.w.add_market(five_times(id));
        iso.set_mark(usize::from(id), 100);
    }
    let trader = iso.funded(100_000);
    let maker = iso.funded(PLENTY);
    for m in 1..5 {
        assert_eq!(iso.trade(m, trader, maker, 100, 1), 1);
    }
    assert_eq!(
        iso.mode(trader, 5, true),
        Err(EngineError::IsolatedNeedsInlineSlot)
    );
    assert_eq!(
        iso.mode(trader, 0, true),
        Err(EngineError::IsolatedNeedsInlineSlot)
    );
}

#[test]
fn margin_leaves_a_bucket_only_down_to_its_initial_margin() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(
        iso.fund(trader, ISO, -301),
        Err(EngineError::IsolatedBucketShort)
    );
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    let cash_after_fee = 299;
    let initial_margin = 100;
    assert_eq!(
        iso.fund(trader, ISO, initial_margin - cash_after_fee - 1),
        Err(EngineError::IsolatedBucketShort)
    );
    assert_eq!(
        iso.fund(trader, ISO, initial_margin - cash_after_fee),
        Ok(initial_margin)
    );
    assert_eq!(
        iso.fund(trader, ISO, -1),
        Err(EngineError::IsolatedBucketShort)
    );
    iso.w.now += 1_000;
    assert_eq!(
        iso.fund(trader, ISO, 1),
        Ok(101),
        "adding needs no mark of the bucket"
    );
    assert_eq!(iso.fund(trader, ISO, -1), Err(EngineError::StalePrice));
}

#[test]
fn money_moves_only_into_a_market_held_in_isolated_margin() {
    let (mut iso, trader, _, _) = isolated_trader();
    assert_eq!(iso.fund(trader, CROSS, 10), Err(EngineError::NotIsolated));
    assert_eq!(
        iso.fund(trader, ISO, 1_001),
        Err(EngineError::InsufficientCollateral)
    );
    assert_eq!(iso.fund(trader, ISO, 0), Err(EngineError::ZeroAmount));
    iso.inflow_open = false;
    assert_eq!(
        iso.fund(trader, ISO, 1),
        Err(EngineError::IsolatedInflowClosed)
    );
}

#[test]
fn a_bucket_in_debt_is_repaid_before_it_returns_to_cross() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.set_mark(ISO, 60);
    let outcome = iso.liquidate(ISO, liquidator, trader);
    assert_eq!(
        outcome.insurance_paid, 0,
        "the insurance seat holds nothing"
    );
    let debt = iso.cash(trader, ISO);
    assert!(debt < 0);
    assert_eq!(
        outcome.uncovered,
        debt.unsigned_abs(),
        "recorded on the market"
    );
    assert_eq!(
        iso.mode(trader, ISO, false),
        Err(EngineError::IsolatedDebtOutstanding)
    );
    assert_eq!(iso.close(trader), Err(EngineError::SeatNotEmpty));
    assert_eq!(
        iso.fund(trader, ISO, -debt + 1),
        Err(EngineError::ShortfallOutstanding),
        "beyond the debt is held while the shortfall is recorded"
    );
    iso.inflow_open = false;
    assert_eq!(
        iso.fund(trader, ISO, -debt + 1),
        Err(EngineError::IsolatedInflowClosed)
    );
    assert_eq!(
        iso.fund(trader, ISO, -debt),
        Ok(0),
        "repaying needs no open switch"
    );
    assert_eq!(iso.mode(trader, ISO, false), Ok(()));
}

#[test]
fn a_liquidator_never_takes_a_position_into_its_isolated_slot() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.mode(liquidator, ISO, true).unwrap();
    iso.set_mark(ISO, 70);
    let outcome = iso.liquidate(ISO, liquidator, trader);
    assert_eq!(outcome.status, LiquidationStatus::LiquidatorSlotsFull);
    assert_eq!(iso.wide(trader).slot(ISO).unwrap().base, 5);
}

#[test]
fn a_seat_with_an_isolated_slot_is_never_read_without_its_row() {
    let (mut iso, trader, _, _) = isolated_trader();
    assert_eq!(
        iso.withdraw(trader, 1, false),
        Err(EngineError::ChainIncomplete)
    );
    assert_eq!(iso.withdraw(trader, 1, true), Ok(()));
    assert_eq!(iso.close(trader), Err(EngineError::SeatNotEmpty));
}

#[test]
fn a_cross_order_never_takes_an_isolated_slot_however_idle() {
    let mut iso = Iso::new();
    for id in 2..5 {
        iso.w.add_market(five_times(id));
        iso.set_mark(usize::from(id), 100);
    }
    let trader = iso.funded(100_000);
    let maker = iso.funded(PLENTY);
    iso.mode(trader, ISO, true).unwrap();
    for m in 1..4 {
        assert_eq!(iso.trade(m, trader, maker, 100, 1), 1);
    }
    assert_eq!(iso.trade(4, trader, maker, 100, 1), 1, "taken in the pool");
    let wide = iso.wide(trader);
    assert_eq!(wide.isolated_slot(ISO), Ok(Some(0)));
    assert_eq!(wide.seat.overflow_count, 1);
    assert_eq!(
        iso.mode(trader, 4, true),
        Err(EngineError::MarginModeLocked),
        "a market held in the pool stays cross"
    );
}

#[test]
fn the_reserved_seats_stay_cross() {
    let mut iso = Iso::new();
    for seat in [FEE_SEAT, INSURANCE_SEAT] {
        assert_eq!(iso.mode(seat, ISO, true), Err(EngineError::ReservedSeat));
        assert_eq!(iso.fund(seat, ISO, 1), Err(EngineError::ReservedSeat));
    }
}

#[test]
fn a_call_with_another_seat_s_key_is_refused() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 200).unwrap();
    let key = iso.w.key(maker);
    let refused = iso.guarded(|w, store, open| {
        let risks = risks_of(w);
        let env = env_of(w.now, &risks);
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        move_isolated(
            &mut ledger,
            Some(store),
            &env,
            Trader {
                seat: trader,
                owner: &key,
            },
            ISO as u8,
            -200,
            open,
        )
    });
    assert_eq!(refused, Err(EngineError::NotSeatOwner));
}

#[test]
fn raising_the_maximum_leverage_never_raises_maintenance() {
    let mut params = five_times(0);
    params.status = STATUS_REDUCE_ONLY;
    assert_eq!(params.check_leverage_change(1_000, 500), Ok(()));
    assert_eq!(params.check_leverage_change(1_000, 400), Ok(()));
    assert_eq!(
        params.check_leverage_change(1_000, 600),
        Err(EngineError::LeverageChangeUnsafe)
    );
    assert_eq!(
        params.check_leverage_change(2_500, 600),
        Ok(()),
        "lowering the maximum may"
    );
}

/// Vector 4.8.3: a bucket funded with 119 buys 5 lots at 100, the insurance seat holds 100
/// and the fee seat 30, and the mark gaps to 40. The liquidation leaves the bucket 52 in
/// debt, recorded on the market, and the trader's collateral at 881.
fn bucket_in_debt() -> (Iso, u32) {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    assert_eq!(iso.cash(trader, ISO), 118);
    iso.top_up(INSURANCE_SEAT, 100);
    iso.top_up(FEE_SEAT, 30);
    iso.set_mark(ISO, 40);
    let outcome = iso.liquidate(ISO, liquidator, trader);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(
        (
            outcome.insurance_paid,
            outcome.fee_seat_paid,
            outcome.uncovered
        ),
        (100, 30, 52)
    );
    assert_eq!(iso.cash(trader, ISO), -52);
    assert_eq!(iso.recorded(ISO), 52);
    assert_eq!(iso.collateral(trader), 881);
    (iso, trader)
}

#[test]
fn a_bucket_in_debt_is_covered_once_insurance_can_pay() {
    let (mut iso, trader) = bucket_in_debt();
    assert_eq!(
        iso.cover(ISO, trader, true),
        Ok(0),
        "insurance and the fee seat are empty"
    );
    iso.top_up(INSURANCE_SEAT, 1_000);
    assert_eq!(
        iso.withdraw(trader, 1, true),
        Err(EngineError::ShortfallOutstanding)
    );
    assert_eq!(iso.cover(ISO, trader, true), Ok(52));
    assert_eq!(iso.cash(trader, ISO), 0);
    assert_eq!(iso.recorded(ISO), 0);
    assert_eq!(iso.collateral(INSURANCE_SEAT), 948);
    assert_eq!(iso.collateral(trader), 881, "collateral never pays");
    assert_eq!(
        iso.cover(ISO, trader, true),
        Ok(0),
        "nothing is left to pay"
    );
    assert_eq!(iso.withdraw(trader, 1, true), Ok(()), "the hold is lifted");
    assert_eq!(iso.mode(trader, ISO, false), Ok(()));
}

#[test]
fn a_bucket_cover_pays_at_most_what_the_named_market_records() {
    let (mut iso, trader) = bucket_in_debt();
    iso.top_up(INSURANCE_SEAT, 1_000);
    assert_eq!(
        iso.cover(CROSS, trader, true),
        Ok(0),
        "a market that records nothing pays nothing"
    );
    iso.w.markets[ISO].params.uncovered_shortfall = 20;
    assert_eq!(iso.cover(ISO, trader, true), Ok(20));
    assert_eq!(iso.cash(trader, ISO), -32);
    assert_eq!(iso.recorded(ISO), 0);
    iso.w.markets[CROSS].params.uncovered_shortfall = 100;
    assert_eq!(
        iso.cover(CROSS, trader, true),
        Ok(32),
        "any market's record pays a bucket"
    );
    assert_eq!((iso.cash(trader, ISO), iso.recorded(CROSS)), (0, 68));
}

#[test]
fn a_bucket_seat_without_the_pool_is_passed_over_and_with_it_is_covered() {
    let (mut iso, trader) = bucket_in_debt();
    iso.top_up(INSURANCE_SEAT, 1_000);
    assert_eq!(
        iso.cover(ISO, trader, false),
        Ok(0),
        "passed over, not refused"
    );
    assert_eq!(iso.cover_range(ISO, false), Ok(0));
    assert_eq!(iso.cash(trader, ISO), -52);
    assert_eq!(iso.cover_range(ISO, true), Ok(52));
    assert_eq!((iso.cash(trader, ISO), iso.recorded(ISO)), (0, 0));
}

#[test]
fn a_reconcile_counts_a_bucket_s_debt_until_it_is_repaid() {
    let (mut iso, trader) = bucket_in_debt();
    assert_eq!(iso.reconcile(u16::MAX), Ok(0), "the record is what is owed");
    assert_eq!(iso.recorded(ISO), 52);
    assert_eq!(iso.fund(trader, ISO, 52), Ok(0), "the owner repays");
    assert_eq!(iso.reconcile(5), Ok(0), "a sweep in parts");
    assert_eq!(iso.reconcile(5), Ok(0));
    assert_eq!(iso.reconcile(u16::MAX), Ok(52), "the last part applies it");
    assert_eq!(iso.recorded(ISO), 0);
    assert_eq!(iso.collateral(trader), 829);
}

#[test]
fn the_meter_scan_counts_a_bucket_s_debt_until_it_is_repaid() {
    let (mut iso, trader) = bucket_in_debt();
    assert_eq!(iso.scan(), Scan::Finished { surplus: 0 });
    assert_eq!(
        iso.apply(),
        Err(EngineError::ApplyOutOfOrder),
        "nothing pending"
    );
    iso.fund(trader, ISO, 52).unwrap();
    assert_eq!(iso.scan(), Scan::Finished { surplus: 52 });
    assert_eq!(iso.apply(), Ok(52));
    assert_eq!(iso.recorded(ISO), 0);
}

#[test]
fn a_dislocated_cross_market_never_shields_a_bucket() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    assert_eq!(iso.trade(CROSS, trader, maker, 100, 1), 1);
    iso.fund(trader, ISO, 200).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.w.markets[CROSS].params.oracle_health = ORACLE_DISLOCATED;
    assert_eq!(
        iso.fund(trader, ISO, -50),
        Ok(149),
        "a move out reads the bucket's market alone"
    );
    iso.set_mark(ISO, 72);
    let risks = risks_of(&iso.w);
    assert!(iso
        .wide(trader)
        .is_liquidatable(&risks, ISO, iso.w.now)
        .unwrap());
    assert_eq!(
        iso.liquidate(ISO, liquidator, trader).status,
        LiquidationStatus::Liquidated
    );
}

#[test]
fn money_leaves_a_bucket_while_paused_and_a_live_one_only_at_a_usable_mark() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 300).unwrap();
    iso.paused = true;
    iso.w.markets[ISO].params.oracle_health = ORACLE_DISLOCATED;
    assert_eq!(
        iso.fund(trader, ISO, -100),
        Ok(200),
        "a flat bucket reads no price"
    );
    iso.paused = false;
    iso.w.markets[ISO].params.oracle_health = ORACLE_HEALTHY;
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.w.markets[ISO].params.oracle_health = ORACLE_DISLOCATED;
    assert_eq!(
        iso.fund(trader, ISO, -1),
        Err(EngineError::OracleDislocated)
    );
    iso.w.markets[ISO].params.oracle_health = ORACLE_HEALTHY;
    iso.w.now += 100_000;
    assert_eq!(iso.fund(trader, ISO, -1), Err(EngineError::StalePrice));
    iso.set_mark(ISO, 100);
    iso.paused = true;
    assert_eq!(
        iso.fund(trader, ISO, -1),
        Ok(198),
        "a pause never holds a move out"
    );
}

#[test]
fn a_dislocated_isolated_market_never_shields_the_cross_account() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.fund(trader, ISO, 200).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 1), 1);
    assert_eq!(iso.trade(CROSS, trader, maker, 100, 30), 30);
    iso.w.markets[ISO].params.oracle_health = ORACLE_DISLOCATED;
    iso.set_mark(CROSS, 75);
    let risks = risks_of(&iso.w);
    assert!(iso
        .wide(trader)
        .is_liquidatable(&risks, CROSS, iso.w.now)
        .unwrap());
    assert_eq!(
        iso.liquidate(CROSS, liquidator, trader).status,
        LiquidationStatus::Liquidated
    );
    assert_eq!(
        iso.wide(trader).slot(ISO).unwrap().base,
        1,
        "the bucket stands"
    );
}

#[test]
fn a_range_sweep_liquidates_each_bucket_on_its_own_numbers() {
    let mut iso = Iso::new();
    let maker = iso.funded(PLENTY);
    let liquidator = iso.funded(PLENTY);
    let cross = iso.funded(1_000);
    assert_eq!(iso.trade(ISO, cross, maker, 100, 5), 5);
    let isolated: Vec<u32> = (0..2)
        .map(|_| {
            let trader = iso.funded(1_000);
            iso.mode(trader, ISO, true).unwrap();
            iso.fund(trader, ISO, 119).unwrap();
            assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
            trader
        })
        .collect();
    iso.set_mark(ISO, 80);
    let key = iso.w.key(liquidator);
    let request = RangeRequest {
        start: 0,
        count: u16::MAX,
        size: u64::MAX,
        worst_price: u64::MAX,
        max_takeovers: 8,
    };
    let swept = iso
        .guarded(|w, store, _| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[ISO].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            liquidate_range(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader {
                    seat: liquidator,
                    owner: &key,
                },
                &request,
            )
        })
        .unwrap();
    assert_eq!(swept.taken, 2, "the cross seat is sound");
    assert_eq!(iso.wide(cross).slot(ISO).unwrap().base, 5);
    for trader in isolated {
        assert!(iso.wide(trader).slot(ISO).unwrap().base < 5);
        assert_eq!(iso.collateral(trader), 881, "collateral never pays");
    }
}

/// One account-wide call acting on market `acting` over the whole table.
fn accounts_call(iso: &mut Iso, acting: usize, liquidator: u32) -> AccountsOutcome {
    let key = iso.w.key(liquidator);
    let request = AccountsRequest {
        range: RangeRequest {
            start: 0,
            count: u16::MAX,
            size: u64::MAX,
            worst_price: u64::MAX,
            max_takeovers: 8,
        },
        from_market: 0,
    };
    iso.guarded(|w, store, _| {
        let risks = risks_of(w);
        let env = env_of(w.now, &risks);
        let mut view = w.markets[acting].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        liquidate_accounts(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(store),
            &env,
            Trader {
                seat: liquidator,
                owner: &key,
            },
            &request,
        )
    })
    .unwrap()
}

#[test]
fn an_account_wide_sweep_judges_each_bucket_and_the_cross_account_apart() {
    let mut iso = Iso::new();
    let maker = iso.funded(PLENTY);
    let liquidator = iso.funded(PLENTY);
    let trader = iso.funded(1_000);
    iso.mode(trader, ISO, true).unwrap();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    assert_eq!(iso.trade(CROSS, trader, maker, 100, 5), 5);
    iso.set_mark(ISO, 80);
    let collateral = iso.collateral(trader);

    let named = accounts_call(&mut iso, CROSS, liquidator);
    assert!(
        named.named,
        "the bucket is under, the cross account is sound"
    );
    assert_eq!(
        (named.range.next_start, usize::from(named.next_market)),
        (trader, ISO)
    );
    assert_eq!(named.range.taken, 0);

    let taken = accounts_call(&mut iso, ISO, liquidator);
    assert_eq!(taken.range.taken, 1);
    assert!(!taken.named, "the sound cross market is no candidate");
    assert!(iso.wide(trader).slot(ISO).unwrap().base < 5);
    assert_eq!(iso.wide(trader).slot(CROSS).unwrap().base, 5);
    assert_eq!(iso.collateral(trader), collateral, "collateral never pays");
}

#[test]
fn a_moving_funding_index_is_charged_to_the_bucket_and_never_to_collateral() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.w.markets[ISO].book.funding_index += 4;
    assert_eq!(
        iso.fund(trader, ISO, -180),
        Err(EngineError::IsolatedBucketShort),
        "the bucket owes 20 of funding"
    );
    assert_eq!(iso.fund(trader, ISO, -179), Ok(120));
    assert_eq!(iso.cross_equity(trader), i128::from(iso.collateral(trader)));
    iso.place(ISO, maker, limit(Side::Bid, 100, 5)).unwrap();
    let close = iso
        .place(ISO, trader, reduce_only(ioc(Side::Ask, 100, 5)))
        .unwrap();
    assert_eq!(close.filled, 5);
    assert_eq!(
        iso.collateral(trader),
        1_000 - 1 - 1 - 20,
        "two taker fees and the funding, all paid by the bucket"
    );
    assert_eq!(iso.cash(trader, ISO), 0);
}

#[test]
fn funding_at_a_non_zero_rate_is_paid_by_the_bucket() {
    let mut iso = Iso::new();
    let trader = iso.funded(100_000);
    let maker = iso.funded(PLENTY);
    iso.mode(trader, ISO, true).unwrap();
    iso.w.markets[ISO].params.funding_cap_bps = 100;
    iso.set_mark(ISO, 10_000);
    iso.fund(trader, ISO, 20_000).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 11_000, 5), 5);
    iso.w.now += iso.w.markets[ISO].params.funding_interval;
    iso.set_mark(ISO, 10_000);
    let charged = {
        let w = &mut iso.w;
        let risks = risks_of(w);
        let env = env_of(w.now, &risks);
        let incident = w.markets[ISO].incident;
        let mut view = w.markets[ISO].as_mut();
        update_funding(&mut view, &incident, &env)
    };
    assert_eq!(charged, Ok(true));
    let index = iso.w.markets[ISO].book.funding_index;
    assert!(index > 0, "trading above the mark makes longs pay");
    iso.check();
    let owed = 5 * index;
    iso.place(ISO, maker, limit(Side::Bid, 10_000, 5)).unwrap();
    let close = iso
        .place(ISO, trader, reduce_only(ioc(Side::Ask, 10_000, 5)))
        .unwrap();
    assert_eq!(close.filled, 5);
    assert_eq!(iso.cash(trader, ISO), 0);
    assert_eq!(
        iso.collateral(trader),
        100_000 - 55 - 50 - 5_000 - owed,
        "both fees, the loss and the funding, from the bucket"
    );
}

#[test]
fn the_mode_never_changes_without_the_sidecar() {
    let mut iso = Iso::new();
    let trader = iso.funded(1_000);
    let key = iso.w.key(trader);
    let refused = iso.guarded(|w, _, _| {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        set_margin_mode(
            &mut ledger,
            None,
            Trader {
                seat: trader,
                owner: &key,
            },
            ISO as u8,
            true,
        )
    });
    assert_eq!(refused, Err(EngineError::ChainIncomplete));
}

#[test]
fn funding_that_takes_a_bucket_below_maintenance_is_liquidated_on_the_bucket() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.fund(trader, ISO, 119).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    let risks = risks_of(&iso.w);
    assert!(!iso
        .wide(trader)
        .is_liquidatable(&risks, ISO, iso.w.now)
        .unwrap());
    iso.w.markets[ISO].book.funding_index += 19;
    let risks = risks_of(&iso.w);
    assert!(iso
        .wide(trader)
        .is_liquidatable(&risks, ISO, iso.w.now)
        .unwrap());
    let outcome = iso.liquidate(ISO, liquidator, trader);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(iso.collateral(trader), 881, "collateral never pays");
}

#[test]
fn a_closing_limit_order_never_rests_on_the_bucket_it_closed() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.place(ISO, maker, limit(Side::Bid, 100, 5)).unwrap();
    let sold = iso.place(ISO, trader, limit(Side::Ask, 100, 10)).unwrap();
    assert_eq!((sold.filled, sold.rested), (5, 0));
    assert_eq!(sold.status, PlaceStatus::RemainderCancelledFillCheck);
    assert!(iso.w.markets[ISO]
        .resting(Side::Ask)
        .iter()
        .all(|order| order.seat != trader));
    assert_eq!(iso.cash(trader, ISO), 0);
    assert_eq!(iso.collateral(trader), 1_000 - 1 - 1);
}

#[test]
fn an_order_that_closes_through_one_maker_stops_before_it_opens_through_the_next() {
    let (mut iso, trader, maker, _) = isolated_trader();
    let second = iso.funded(PLENTY);
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    iso.place(ISO, maker, limit(Side::Bid, 100, 5)).unwrap();
    iso.place(ISO, second, limit(Side::Bid, 100, 5)).unwrap();
    let sold = iso.place(ISO, trader, ioc(Side::Ask, 100, 10)).unwrap();
    assert_eq!(sold.filled, 5);
    assert_eq!(sold.status, PlaceStatus::RemainderCancelledFillCheck);
    assert_eq!(
        iso.wide(trader).slot(ISO).unwrap().base,
        0,
        "flat, not short"
    );
}

#[test]
fn an_order_needs_the_isolated_switch_exactly_when_it_may_grow_a_bucket() {
    let (iso, trader, _, _) = isolated_trader();
    let needs = |m: usize, reduce_only: bool| {
        iso.with_store(|w, store| {
            order_needs_isolated_margin(
                &w.seats,
                Some(store),
                trader,
                &w.markets[m].params,
                reduce_only,
            )
        })
    };
    assert_eq!(needs(ISO, false), Ok(true));
    assert_eq!(
        needs(ISO, true),
        Ok(false),
        "a reduce-only order never waits"
    );
    assert_eq!(needs(CROSS, false), Ok(false));
    assert_eq!(
        order_needs_isolated_margin(
            &iso.w.seats,
            None,
            trader,
            &iso.w.markets[ISO].params,
            false
        ),
        Err(EngineError::ChainIncomplete),
        "leaving the sidecar out never hides a bucket"
    );
}

#[test]
fn isolating_a_market_claims_a_slot_exactly_when_the_seat_holds_none_there() {
    let mut iso = Iso::new();
    let trader = iso.funded(10_000);
    let maker = iso.funded(PLENTY);
    let claims = |iso: &Iso, m: usize| {
        iso.with_store(|w, store| isolating_may_claim(&w.seats, Some(store), trader, m as u8))
    };
    assert_eq!(claims(&iso, ISO), Ok(true));
    assert_eq!(iso.trade(CROSS, trader, maker, 100, 1), 1);
    assert_eq!(claims(&iso, CROSS), Ok(false), "a position holds the slot");
    iso.mode(trader, ISO, true).unwrap();
    assert_eq!(claims(&iso, ISO), Ok(false), "the mode holds it");
}

#[test]
fn a_shared_order_on_an_isolated_market_is_refused() {
    let (mut iso, trader, _, _) = isolated_trader();
    iso.fund(trader, ISO, 500).unwrap();
    assert_eq!(
        iso.place_shared(ISO, trader, post_only(Side::Bid, 90, 1)),
        Err(EngineError::SharedBudgetIsolated)
    );
    let rested = iso
        .place_shared(CROSS, trader, post_only(Side::Bid, 90, 1))
        .unwrap();
    assert_eq!(
        rested.status,
        PlaceStatus::Rested,
        "a cross market takes it"
    );
}

#[test]
fn one_order_closes_a_full_sweep_of_isolated_makers_within_the_undo_room() {
    for places in [false, true] {
        full_sweep_of_isolated_makers(places);
    }
}

fn full_sweep_of_isolated_makers(places: bool) {
    let mut iso = Iso::sized(48, 40);
    for id in 2..12 {
        iso.w.add_market(five_times(id));
        iso.set_mark(usize::from(id), 100);
    }
    iso.steps = MAX_FILLS as u32;
    iso.places = places;
    let taker = iso.funded(100_000);
    let other = iso.funded(PLENTY);
    iso.mode(taker, ISO, true).unwrap();
    iso.fund(taker, ISO, 2_000).unwrap();
    for m in 1..12 {
        assert_eq!(iso.trade(m, taker, other, 100, 1), 1);
    }
    assert_eq!(iso.wide(taker).seat.overflow_count, 8);
    let makers: Vec<u32> = (0..MAX_FILLS)
        .map(|_| {
            let maker = iso.funded(1_000);
            iso.mode(maker, ISO, true).unwrap();
            iso.fund(maker, ISO, 200).unwrap();
            assert_eq!(iso.trade(ISO, other, maker, 100, 1), 1);
            maker
        })
        .collect();
    for &maker in &makers {
        iso.place(ISO, maker, limit(Side::Bid, 100, 1)).unwrap();
    }
    let sold = iso
        .place(ISO, taker, ioc(Side::Ask, 100, MAX_FILLS as u64))
        .unwrap();
    assert_eq!(sold.filled, MAX_FILLS as u64);
    for &maker in &makers {
        assert_eq!(iso.wide(maker).slot(ISO).unwrap().base, 0);
        assert_eq!(iso.cash(maker, ISO), 0, "each bucket returned at its close");
    }
}

fn stop_loss(trigger: u64) -> ExitSpec {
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
        ..stop_loss(trigger)
    }
}

#[test]
fn an_isolated_position_holds_its_two_places_and_its_exits_close_it_into_the_bucket() {
    let (mut iso, trader, maker, _) = isolated_trader();
    iso.places = true;
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    assert!(
        iso.listing(trader)[0],
        "the isolated slot holds its two places"
    );
    iso.close_exit_room(trader);
    let set = iso.set_exits(trader, &[take_profit(150), stop_loss(80)]);
    assert!(
        matches!(set, Ok(Ok(_))),
        "a full page never refuses the pair: {set:?}"
    );
    iso.place(ISO, maker, limit(Side::Bid, 80, 5)).unwrap();
    iso.set_mark(ISO, 80);
    let pass = iso.fire(4);
    assert_eq!(pass.filled_lots, 5);
    assert_eq!(iso.wide(trader).slot(ISO).unwrap().base, 0);
    assert_eq!(iso.cash(trader, ISO), 0, "the bucket returned at the close");
    assert_eq!(
        iso.collateral(trader),
        1_000 - 1 - 100 - 1,
        "the loss and both fees, from the bucket"
    );
    iso.reap(trader);
    assert!(!iso.listing(trader)[0], "the places go with the position");
    assert_eq!(iso.mode(trader, ISO, false), Ok(()));
}

#[test]
fn a_funded_bucket_holding_only_its_places_returns_to_cross() {
    let (mut iso, trader, _, _) = isolated_trader();
    iso.places = true;
    iso.fund(trader, ISO, 300).unwrap();
    let missed = iso.place(ISO, trader, ioc(Side::Bid, 100, 1)).unwrap();
    assert_eq!(missed.filled, 0, "nothing to buy");
    assert!(
        iso.listing(trader)[0],
        "the funded slot is in use and holds its places"
    );
    assert_eq!(iso.mode(trader, ISO, false), Ok(()));
    assert_eq!(iso.collateral(trader), 1_000);
    assert!(!iso.listing(trader)[0], "and gives them back");
}

/// One step of a random history on the isolated market and the cross market.
#[derive(Clone, Debug)]
enum Step {
    Fund(i64),
    Open(u64, bool),
    Close,
    Mark(u64),
    Liquidate,
    CrossTrade(u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (-400i64..400).prop_map(Step::Fund),
        (1u64..6, any::<bool>()).prop_map(|(lots, long)| Step::Open(lots, long)),
        Just(Step::Close),
        (5u64..16).prop_map(|tens| Step::Mark(tens * 10)),
        Just(Step::Liquidate),
        (1u64..4).prop_map(Step::CrossTrade),
    ]
}

/// Runs `steps`, checking after each one that the cross account moved only by what an
/// explicit move or a close carried, and returns the world.
fn run(steps: &[Step]) -> Iso {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    {
        let mut ledger = ledger(&mut iso.w.header, &mut iso.w.seats);
        deposit(&mut ledger, INSURANCE_SEAT, Asset::Collateral, 2_000).unwrap();
        iso.w.custody_collateral += 2_000;
    }
    for step in steps {
        let collateral = iso.collateral(trader);
        let cash = iso.cash(trader, ISO);
        let base = iso.wide(trader).slot(ISO).unwrap().base;
        let price = iso.w.markets[ISO].price.price;
        let mut moved = 0i64;
        match *step {
            Step::Fund(amount) => {
                if iso.fund(trader, ISO, amount).is_ok() {
                    moved = amount;
                }
            }
            Step::Open(lots, long) => {
                if long {
                    iso.trade(ISO, trader, maker, price, lots);
                } else {
                    iso.trade(ISO, maker, trader, price, lots);
                }
            }
            Step::Close if base > 0 => {
                iso.trade(ISO, maker, trader, price, base.unsigned_abs());
            }
            Step::Close if base < 0 => {
                iso.trade(ISO, trader, maker, price, base.unsigned_abs());
            }
            Step::Close => {}
            Step::Mark(mark) => iso.set_mark(ISO, mark),
            Step::Liquidate if base != 0 => {
                iso.liquidate(ISO, liquidator, trader);
            }
            Step::Liquidate => {}
            Step::CrossTrade(lots) => {
                iso.trade(CROSS, trader, maker, 100, lots);
                iso.trade(CROSS, maker, trader, 100, lots);
            }
        }
        let closed = iso.wide(trader).slot(ISO).unwrap().base == 0 && base != 0;
        let change = iso.collateral(trader) - collateral;
        if closed {
            assert!(
                change >= -moved,
                "{step:?}: a close took {change} from collateral"
            );
            assert!(
                iso.cash(trader, ISO) <= 0,
                "a close leaves no cash in the bucket"
            );
        } else if !matches!(step, Step::CrossTrade(_)) {
            assert_eq!(
                change, -moved,
                "{step:?}: collateral moved, explicitly {moved}"
            );
            if !matches!(step, Step::Fund(_)) {
                assert!(iso.cash(trader, ISO) >= cash.min(0), "{step:?}: debt grew");
            }
        }
        assert!(iso.cash(trader, ISO) >= 0 || iso.wide(trader).slot(ISO).unwrap().base == 0);
    }
    iso
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn money_is_conserved_and_a_bucket_never_reaches_collateral(steps in prop::collection::vec(step(), 1..24)) {
        run(&steps);
    }

    #[test]
    fn a_loss_never_takes_more_than_the_bucket(
        fund in 101i64..600,
        lots in 1u64..6,
        long in any::<bool>(),
        exit in 5u64..20,
    ) {
        let (mut iso, trader, maker, liquidator) = isolated_trader();
        iso.fund(trader, ISO, fund).unwrap();
        let collateral = iso.collateral(trader);
        let opened = if long {
            iso.trade(ISO, trader, maker, 100, lots)
        } else {
            iso.trade(ISO, maker, trader, 100, lots)
        };
        prop_assume!(opened == lots);
        iso.set_mark(ISO, exit * 10);
        let risks = risks_of(&iso.w);
        if iso.wide(trader).is_liquidatable(&risks, ISO, iso.w.now).unwrap() {
            iso.liquidate(ISO, liquidator, trader);
        }
        prop_assert!(iso.collateral(trader) >= collateral, "collateral fell");
        prop_assert_eq!(iso.cross_equity(trader), i128::from(iso.collateral(trader)));
    }

    #[test]
    fn cross_health_never_reads_a_bucket(
        fund in 101i64..600,
        lots in 1u64..4,
        marks in prop::collection::vec(5u64..20, 1..6),
    ) {
        let (mut iso, trader, maker, _) = isolated_trader();
        assert_eq!(iso.trade(CROSS, trader, maker, 100, 1), 1);
        iso.fund(trader, ISO, fund).unwrap();
        let before = iso.cross_equity(trader);
        let margin = iso.wide(trader).initial_margin(&risks_of(&iso.w)).unwrap();
        prop_assume!(iso.trade(ISO, trader, maker, 100, lots) == lots);
        for mark in marks {
            iso.set_mark(ISO, mark * 10);
            prop_assert_eq!(iso.cross_equity(trader), before);
            prop_assert_eq!(iso.wide(trader).initial_margin(&risks_of(&iso.w)).unwrap(), margin);
        }
    }

    #[test]
    fn the_mode_is_locked_exactly_while_the_market_holds_something(
        lots in 0u64..3,
        resting in any::<bool>(),
    ) {
        let mut iso = Iso::new();
        let trader = iso.funded(10_000);
        let maker = iso.funded(PLENTY);
        if lots > 0 {
            iso.trade(ISO, trader, maker, 100, lots);
        }
        if resting {
            iso.place(ISO, trader, limit(Side::Ask, 150, 1)).unwrap();
        }
        let expected = if lots > 0 || resting { Err(EngineError::MarginModeLocked) } else { Ok(()) };
        prop_assert_eq!(iso.mode(trader, ISO, true), expected);
    }

    #[test]
    fn the_largest_removal_is_exactly_what_initial_margin_leaves(
        fund in 101i64..900,
        lots in 1u64..6,
        mark in 9u64..12,
    ) {
        let (mut iso, trader, maker, _) = isolated_trader();
        iso.fund(trader, ISO, fund).unwrap();
        prop_assume!(iso.trade(ISO, trader, maker, 100, lots) == lots);
        iso.set_mark(ISO, mark * 10);
        let wide = iso.wide(trader);
        let base = i128::from(wide.slot(ISO).unwrap().base);
        let quote = i128::from(wide.slot(ISO).unwrap().quote);
        let equity = i128::from(iso.cash(trader, ISO)) + base * i128::from(mark * 10) + quote;
        let initial = base * i128::from(mark * 10) * 2_000;
        let largest = (equity * 10_000 - initial).div_euclid(10_000).min(i128::from(iso.cash(trader, ISO)));
        prop_assume!(largest >= 0);
        if largest < i128::from(iso.cash(trader, ISO)) {
            prop_assert_eq!(
                iso.fund(trader, ISO, -(largest as i64) - 1),
                Err(EngineError::IsolatedBucketShort)
            );
        }
        if largest > 0 {
            prop_assert!(iso.fund(trader, ISO, -(largest as i64)).is_ok());
        }
    }
}

fn dislocate(iso: &mut Iso, market: usize) {
    iso.w.markets[market].params.oracle_health = ORACLE_DISLOCATED;
}

#[test]
fn a_dislocated_bucket_holds_back_no_cross_order() {
    for holds_position in [true, false] {
        let (mut iso, trader, maker, _) = isolated_trader();
        iso.fund(trader, ISO, 300).unwrap();
        if holds_position {
            assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
        } else {
            iso.place(ISO, trader, limit(Side::Bid, 90, 1)).unwrap();
        }
        dislocate(&mut iso, ISO);
        assert_eq!(
            iso.place(ISO, trader, limit(Side::Bid, 90, 1)),
            Err(EngineError::OracleDislocated),
            "the bucket is refused for itself"
        );
        let other = iso.funded(PLENTY);
        iso.place(CROSS, other, limit(Side::Ask, 100, 1)).unwrap();
        let bought = iso.place(CROSS, trader, ioc(Side::Bid, 100, 1)).unwrap();
        assert_eq!(bought.filled, 1, "position {holds_position}");
        iso.place(CROSS, trader, limit(Side::Bid, 90, 1)).unwrap();
        let sold = iso.place(CROSS, other, ioc(Side::Ask, 90, 1)).unwrap();
        assert_eq!(sold.filled, 1, "and its resting cross order fills");
    }
}

#[test]
fn a_dislocated_cross_market_holds_back_no_bucket_order() {
    let (mut iso, trader, maker, _) = isolated_trader();
    assert_eq!(iso.trade(CROSS, trader, maker, 100, 1), 1);
    iso.fund(trader, ISO, 300).unwrap();
    dislocate(&mut iso, CROSS);
    let other = iso.funded(PLENTY);
    iso.place(ISO, other, limit(Side::Ask, 100, 5)).unwrap();
    let bought = iso.place(ISO, trader, ioc(Side::Bid, 100, 5)).unwrap();
    assert_eq!(bought.filled, 5);
    iso.place(ISO, trader, limit(Side::Ask, 110, 10)).unwrap();
    let mut reduce = ioc(Side::Ask, 100, 5);
    reduce.reduce_only = true;
    assert!(
        iso.place(ISO, trader, reduce).is_ok(),
        "a reduce-only order that needs the margin check reads the bucket alone"
    );
    let taken = iso.place(ISO, other, ioc(Side::Bid, 110, 1)).unwrap();
    assert_eq!(taken.filled, 1, "and its resting bucket order fills");
}

#[test]
fn a_dislocated_cross_leg_or_order_holds_back_every_cross_order() {
    for holds_position in [true, false] {
        let (mut iso, _, maker, _) = isolated_trader();
        let crossed = iso.funded(1_000);
        if holds_position {
            assert_eq!(iso.trade(CROSS, crossed, maker, 100, 1), 1);
        } else {
            iso.place(CROSS, crossed, limit(Side::Bid, 90, 1)).unwrap();
        }
        dislocate(&mut iso, CROSS);
        assert_eq!(
            iso.place(ISO, crossed, limit(Side::Bid, 90, 1)),
            Err(EngineError::OracleDislocated),
            "position {holds_position}"
        );
    }
}

#[test]
fn no_resting_order_on_a_dislocated_market_fills_by_any_path() {
    let (mut iso, trader, maker, liquidator) = isolated_trader();
    iso.places = true;
    iso.fund(trader, ISO, 300).unwrap();
    assert_eq!(iso.trade(ISO, trader, maker, 100, 5), 5);
    assert!(matches!(
        iso.set_exits(trader, &[take_profit(110)]),
        Ok(Ok(_))
    ));
    iso.set_mark(ISO, 110);
    iso.place(ISO, maker, limit(Side::Bid, 110, 5)).unwrap();
    let quoter = iso.funded(PLENTY);
    iso.place_shared(ISO, quoter, post_only(Side::Bid, 110, 2))
        .unwrap();
    let resting = iso.w.markets[ISO].resting(Side::Bid);
    dislocate(&mut iso, ISO);

    assert_eq!(
        iso.place(ISO, liquidator, ioc(Side::Ask, 110, 7)),
        Err(EngineError::OracleDislocated),
        "a taker, against a plain order and a shared quote"
    );
    let pass = iso.fire(4);
    assert_eq!(pass.idle, Some(ExitIdle::MarkNotUsable));
    assert_eq!(pass.filled_lots, 0);
    assert_eq!(
        iso.liquidate(ISO, liquidator, trader).status,
        LiquidationStatus::StalePrice
    );
    assert_eq!(iso.w.markets[ISO].resting(Side::Bid), resting);
}
