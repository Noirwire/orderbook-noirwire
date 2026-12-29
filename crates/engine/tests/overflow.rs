//! Positions beyond a seat's four inline slots (`docs/next-layout/01-seats-pool-and-conditional-orders.md`,
//! sections 3 to 5, 8 and 9): a fifth market takes a slot on the seat's home page in the
//! call that opens it and gives it back in the call that empties it, and every call that
//! walks a seat's markets values, settles and checks the overflow positions as it does
//! the inline ones.

mod common;

use bytemuck::Zeroable;
use common::pool::reserve_mark;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

/// Lots of every position the stories open, at the mark of 1,000 quote atoms a lot.
const LOTS: u64 = 10;
const COUNTERPARTY: u64 = 10_000_000;

/// The sidecar rows, the eight pool pages and the undo scratch beside a `World`. Every
/// call passes the pool to its entry point; a refused call must leave every byte
/// of all of them as it was, and after every call the ledger, the books and the pool
/// must agree (`check`).
struct Pooled {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    given: [bool; HOME_PAGES],
    undo: Vec<BodyUndo>,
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
    given: [bool; HOME_PAGES],
    undo: &'a mut [BodyUndo],
) -> OverflowStore<'a> {
    let mut supplied = pages.iter_mut().zip(given).map(|(page, given)| {
        given.then(|| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()))
    });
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

/// Perp markets without fees or funding, so every number below is position arithmetic,
/// with half of each liquidation penalty going to the insurance seat.
fn market(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.taker_fee_bps = 0;
    params.funding_cap_bps = 0;
    params.liq_insurance_share_bps = 5_000;
    params
}

impl Pooled {
    fn new(markets: u8, page_slots: u32) -> Pooled {
        let seats = 24;
        let mut w = World::new(seats, 8);
        for id in 0..markets {
            w.add_market(market(id));
        }
        Pooled {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(page_slots)).collect(),
            given: [true; HOME_PAGES],
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
        }
    }

    /// Takes the next seat off the free list for a key of its own. Straight through the
    /// engine: `World`'s own checks read inline positions only.
    fn open(&mut self) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let free = ledger.header.free_head as u8;
        let key = [200u8.wrapping_add(free); 32];
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        seat
    }

    fn deposit(&mut self, seat: u32, amount: u64) {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let seat = self.open();
        if amount > 0 {
            self.deposit(seat, amount);
        }
        seat
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes
    }

    fn with_store<T>(&mut self, call: impl FnOnce(&mut World, &mut OverflowStore<'_>) -> T) -> T {
        let mut store = store(&mut self.rows, &mut self.pages, self.given, &mut self.undo);
        call(&mut self.w, &mut store)
    }

    /// Runs `call`, which must change nothing when it fails, then checks every invariant.
    fn guarded<T>(
        &mut self,
        call: impl FnOnce(&mut World, &mut OverflowStore<'_>) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let before = self.snapshot();
        let result = self.with_store(call);
        if result.is_err() {
            assert!(before == self.snapshot(), "a refused call changed state");
        }
        self.check();
        result
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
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

    /// `buyer` takes `lots` from `seller`'s ask at `price`.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) {
        self.place(m, seller, limit(Side::Ask, price, lots))
            .unwrap();
        let outcome = self.place(m, buyer, ioc(Side::Bid, price, lots)).unwrap();
        assert_eq!(outcome.filled, lots);
    }

    fn withdraw(&mut self, seat: u32, amount: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            withdraw(
                &mut ledger,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                Asset::Collateral,
                amount,
            )?;
            w.custody_collateral -= i128::from(amount);
            Ok(())
        })
    }

    fn cancel(&mut self, m: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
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

    fn liquidate(
        &mut self,
        m: usize,
        liquidator: u32,
        target: u32,
    ) -> EngineResult<LiquidationOutcome> {
        let key = self.w.key(liquidator);
        let short = self.wide(target).slot(m).unwrap().base < 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        self.guarded(|w, store| {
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
    }

    fn close(&mut self, seat: u32) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, _| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            close_seat(&mut ledger, Trader { seat, owner: &key })
        })
    }

    /// The seat with its overflow positions, read from copies of the pool and the rows,
    /// every page present.
    fn try_wide(&self, seat: u32) -> EngineResult<Wide> {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, [true; HOME_PAGES], &mut undo);
        let stored = self.w.seats[seat as usize];
        let overflow = store.load(seat, &stored)?;
        Ok(Wide {
            overflow,
            ..Wide::inline(stored)
        })
    }

    fn wide(&self, seat: u32) -> Wide {
        self.try_wide(seat).unwrap()
    }

    fn count(&self, seat: u32) -> u8 {
        self.rows[seat as usize * SIDECAR_ROW_LEN + 120]
    }

    fn header(&self, page: u32) -> PoolHeader {
        let mut bytes = self.pages[(page - 1) as usize].clone();
        *Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes))
            .unwrap()
            .header()
    }

    fn slot(&self, page: u32, index: u32) -> PoolSlot {
        let mut bytes = self.pages[(page - 1) as usize].clone();
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes))
            .unwrap()
            .slots()[index as usize]
    }

    /// Slots a claim on `page` can still take.
    fn available(&self, page: u32) -> u32 {
        let header = self.header(page);
        header.capacity - header.bump + header.free_len
    }

    fn set_mark(&mut self, m: usize, price: u64) {
        let now = self.w.now;
        self.w.markets[m].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
    }

    /// Custody against every seat's collateral and positions, inline and overflow, each
    /// market's longs against its shorts and its open interest, each page's live
    /// positions against the counts the rows of the seats homed on it record, and no seat
    /// holding more than one slot taken from a reserve.
    fn check(&self) {
        let mut collateral = 0i128;
        let mut net = vec![0i128; self.w.markets.len()];
        let mut longs = vec![0i128; self.w.markets.len()];
        let mut live = [0u32; HOME_PAGES];
        for (at, seat) in self.w.seats.iter().enumerate() {
            let index = at as u32;
            if !seat.is_open() {
                assert_eq!(self.count(index), 0, "a closed seat holds no overflow");
                continue;
            }
            assert_eq!(
                seat.overflow_count,
                self.count(index),
                "the seat counts its row"
            );
            live[(home_page(index).unwrap() - 1) as usize] += u32::from(self.count(index));
            let wide = self.wide(index);
            collateral += i128::from(seat.collateral);
            for (market, slot) in wide.positions() {
                let funding_index = self.w.markets[market].book.funding_index;
                let moved = i128::from(funding_index) - i128::from(slot.funding_checkpoint);
                collateral += i128::from(slot.quote) - i128::from(slot.base) * moved;
                net[market] += i128::from(slot.base);
                longs[market] += i128::from(slot.base.max(0));
            }
        }
        assert_eq!(collateral, self.w.custody_collateral, "custody");
        for (m, state) in self.w.markets.iter().enumerate() {
            assert_eq!(net[m], 0, "longs equal shorts on market {m}");
            assert_eq!(
                longs[m],
                i128::from(state.book.open_interest),
                "open interest"
            );
        }
        for (page, held) in live.iter().enumerate() {
            let header = self.header(page as u32 + 1);
            assert_eq!(header.live_position, *held, "live positions of page {page}");
        }
        let mut from_reserve = vec![0u32; self.w.seats.len()];
        for page in &self.pages {
            let mut bytes = page.clone();
            let pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut bytes)).unwrap();
            for slot in pool.slots() {
                if slot.header.flags & SLOT_FROM_RESERVE != 0 {
                    from_reserve[slot.header.owner_seat as usize] += 1;
                }
            }
        }
        assert!(
            from_reserve.iter().all(|&held| held <= 1),
            "a seat holds at most one slot taken from the reserve: {from_reserve:?}"
        );
    }
}

/// Seat 2 with 6,000 of collateral and seat 3, the counterparty, with plenty.
fn two_seats(markets: u8, page_slots: u32) -> (Pooled, u32, u32) {
    let mut p = Pooled::new(markets, page_slots);
    let a = p.funded(6_000);
    let b = p.funded(COUNTERPARTY);
    assert_eq!((a, b), (2, 3));
    (p, a, b)
}

/// Seat 2 long 10 lots at 1,000 on markets 0 to 5: the first four inline, 4 and 5 in
/// pool slots 0 and 1 of page 3 (`1 + 2 % 8`). Seat 3 is short the same, its markets 4
/// and 5 on page 4. Initial margin `6 * 10 * 1,000 * 10%` = 6,000, all of seat 2's
/// collateral; maintenance `6 * 10 * 1,000 * 5%` = 3,000.
fn six_markets(page_slots: u32) -> (Pooled, u32, u32) {
    let (mut p, a, b) = two_seats(10, page_slots);
    for m in 0..6 {
        p.trade(m, a, b, MARK, LOTS);
    }
    (p, a, b)
}

#[test]
fn a_fifth_and_a_sixth_market_take_slots_on_the_home_page() {
    let (p, a, _) = six_markets(8);
    assert_eq!(home_page(a).unwrap(), 3);
    assert_eq!(p.count(a), 2);
    assert_eq!(p.available(3), 6);
    let wide = p.wide(a);
    assert_eq!(wide.seat.slot_markets, [1, 2, 3, 4]);
    assert_eq!(wide.overflow.markets[..2], [5, 6]);
    assert_eq!(wide.overflow.stored, 0b11);
    assert_eq!(
        wide.overflow.handles[..2],
        [PositionHandle::new(0, 0), PositionHandle::new(1, 0)]
    );
    for entry in 0..2 {
        assert_eq!(wide.overflow.perp[entry].base, 10);
        assert_eq!(wide.overflow.perp[entry].quote, -10_000);
    }
    let risks = risks_of(&p.w);
    assert_eq!(wide.equity(&risks), Ok(6_000));
    assert_eq!(wide.initial_margin(&risks), Ok(6_000));
    assert_eq!(wide.maintenance_margin(&risks), Ok(3_000));
}

#[test]
fn a_withdrawal_counts_the_overflow_positions_to_the_atom() {
    let (mut p, a, _) = six_markets(8);
    p.deposit(a, 4_000);
    // Equity 10,000 against an initial margin of 6,000: 4,000 can leave, one atom more
    // cannot. Counting the four inline positions alone would let 6,000 leave.
    assert_eq!(p.withdraw(a, 4_001), Err(EngineError::InsufficientMargin));
    assert_eq!(p.withdraw(a, 4_000), Ok(()));
    assert_eq!(p.w.seats[a as usize].collateral, 6_000);
}

#[test]
fn a_call_without_the_home_page_of_a_seat_with_overflow_is_refused() {
    let (mut p, a, _) = six_markets(8);
    p.given[(home_page(a).unwrap() - 1) as usize] = false;
    assert_eq!(p.withdraw(a, 1), Err(EngineError::ChainIncomplete));
}

#[test]
fn a_view_synced_on_an_overflow_market_shows_that_position() {
    let (mut p, a, _) = six_markets(8);
    p.deposit(a, 10_000);
    p.place(5, a, limit(Side::Bid, MARK - 100, 3)).unwrap();
    let key = p.w.key(a);
    let mut shown = SeatSnapshot::zeroed();
    let mut inline_market = SeatSnapshot::zeroed();
    p.with_store(|w, store| {
        let trader = Trader {
            seat: a,
            owner: &key,
        };
        snapshot_seat(
            &w.seats,
            &w.markets[5].as_mut(),
            Some(store),
            trader,
            &mut shown,
        )
        .unwrap();
        snapshot_seat(
            &w.seats,
            &w.markets[2].as_mut(),
            Some(store),
            trader,
            &mut inline_market,
        )
        .unwrap();
    });
    let block: OverflowPositionBlock =
        *bytemuck::from_bytes(&shown._seat_reserved[..size_of::<OverflowPositionBlock>()]);
    assert_eq!(block.tag, OVERFLOW_POSITION_TAG);
    assert_eq!(block.market_id, 5);
    assert_eq!(block.order_count, 1);
    assert_eq!(block.position.base, 10);
    assert_eq!(block.position.quote, -10_000);
    assert_eq!(block.position.open_bid_lots, 3);
    assert_eq!(shown.seat.overflow_count, 2);
    assert_eq!(shown.order_count, 1);
    assert!(inline_market._seat_reserved.iter().all(|byte| *byte == 0));
}

#[test]
fn a_call_without_the_pool_never_reads_a_seat_with_overflow_as_inline_only() {
    let (mut p, a, _) = six_markets(8);
    let key = p.w.key(a);
    let before = p.snapshot();
    let refused = {
        let w = &mut p.w;
        let risks = risks_of(w);
        let env = env_of(w.now, &risks);
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        withdraw(
            &mut ledger,
            None,
            &env,
            Trader {
                seat: a,
                owner: &key,
            },
            Asset::Collateral,
            1,
        )
    };
    assert_eq!(refused, Err(EngineError::ChainIncomplete));
    assert!(before == p.snapshot());
}

#[test]
fn a_row_that_counts_more_positions_than_its_chain_holds_is_refused() {
    let (mut p, a, _) = six_markets(8);
    p.rows[a as usize * SIDECAR_ROW_LEN + 120] = 3;
    assert_eq!(p.try_wide(a), Err(EngineError::ChainIncomplete));
}

#[test]
fn a_stale_handle_never_reads_the_slot_it_once_named() {
    let (mut p, a, _) = six_markets(8);
    let head_generation = a as usize * SIDECAR_ROW_LEN + 100;
    p.rows[head_generation] = 1;
    assert_eq!(p.try_wide(a), Err(EngineError::PoolStaleHandle));
}

#[test]
fn closing_an_overflow_position_gives_its_slot_back_and_the_next_owner_starts_from_zero() {
    let (mut p, a, b) = six_markets(8);
    let seats: Vec<u32> = (0..7).map(|_| p.open()).collect();
    let c = seats[6];
    assert_eq!(c, 10);
    assert_eq!(home_page(c), home_page(a));
    p.deposit(c, 6_000);

    p.trade(5, b, a, MARK, LOTS);
    assert_eq!(p.count(a), 1);
    assert_eq!(p.available(3), 7);
    let freed = p.slot(3, 1);
    assert_eq!(freed.header.generation, 1, "a release bumps the generation");
    assert_eq!(freed.body, [0; POOL_BODY_SIZE]);
    assert_eq!(p.wide(a).overflow.handles[0], PositionHandle::new(0, 0));

    for m in 0..4 {
        p.trade(m, c, b, MARK, 3);
    }
    p.trade(5, c, b, MARK, 3);
    assert_eq!(p.count(c), 1);
    let wide = p.wide(c);
    assert_eq!(wide.overflow.handles[0], PositionHandle::new(1, 1));
    let mut expected = [0u8; POOL_BODY_SIZE];
    expected[0..8].copy_from_slice(&3i64.to_le_bytes());
    expected[8..16].copy_from_slice(&(-3_000i64).to_le_bytes());
    expected[74] = 5;
    assert_eq!(
        p.slot(3, 1).body,
        expected,
        "nothing of seat 2's position is read"
    );
    assert_eq!(p.slot(3, 1).header.owner_seat, c);
}

#[test]
fn a_refused_order_leaves_the_pool_and_the_sidecar_as_they_were() {
    let (mut p, a, b) = six_markets(8);
    p.place(6, b, limit(Side::Ask, MARK, 1)).unwrap();
    let before = p.snapshot();
    assert_eq!(
        p.place(6, a, ioc(Side::Bid, MARK, 1)),
        Err(EngineError::InsufficientMargin)
    );
    assert!(before == p.snapshot());
    assert_eq!(p.count(a), 2);
}

#[test]
fn the_thirteenth_market_is_refused_with_slots_full() {
    let (mut p, a, b) = two_seats(13, 8);
    let c = p.funded(COUNTERPARTY);
    for m in 0..12 {
        p.trade(m, a, b, MARK, 1);
    }
    assert_eq!(p.count(a), (MAX_POSITIONS - 4) as u8);
    p.place(12, c, limit(Side::Ask, MARK, 1)).unwrap();
    assert_eq!(
        p.place(12, a, ioc(Side::Bid, MARK, 1)),
        Err(EngineError::SlotsFull)
    );
}

/// Every page holds two slots, so seat 2's two overflow positions fill page 3 and seat
/// 3's fill page 4. Seat 4, on page 5, sells the markets neither has yet.
fn full_page() -> (Pooled, u32, u32, u32) {
    let (mut p, a, b) = six_markets(2);
    assert_eq!(p.available(3), 0);
    p.deposit(a, 4_000);
    let seller = p.funded(COUNTERPARTY);
    (p, a, b, seller)
}

#[test]
fn a_full_home_page_refuses_the_order_that_opens_one_more_market() {
    let (mut p, a, _, seller) = full_page();
    p.place(6, seller, limit(Side::Ask, MARK, 1)).unwrap();
    let before = p.snapshot();
    assert_eq!(
        p.place(6, a, ioc(Side::Bid, MARK, 1)),
        Err(EngineError::PoolFull)
    );
    assert!(before == p.snapshot());
}

#[test]
fn a_full_home_page_never_refuses_a_reduce_a_cancel_a_withdrawal_or_a_close() {
    let (mut p, a, b, seller) = full_page();
    let reduce = reduce_only(ioc(Side::Ask, MARK, 4));
    p.place(4, b, limit(Side::Bid, MARK, 4)).unwrap();
    assert_eq!(p.place(4, a, reduce).unwrap().filled, 4);
    let rested = p.place(5, a, limit(Side::Ask, MARK + 10, 1)).unwrap();
    p.cancel(5, a, rested.resting_order_seq.unwrap()).unwrap();
    assert_eq!(p.withdraw(a, 1), Ok(()));
    p.trade(4, b, a, MARK, 6);
    assert_eq!(p.count(a), 1);
    assert_eq!(p.available(3), 1);
    p.trade(6, a, seller, MARK, 1);
    assert_eq!(p.count(a), 2, "the freed slot takes the next market");
}

/// Seat 2 of `six_markets` after market 5's mark falls to 600: equity
/// `6,000 - 10 * 400` = 2,000 against maintenance `5 * 500 + 10 * 600 * 5%` = 2,800.
/// Valued on its inline positions alone it would hold 6,000 against 2,000.
fn underwater(page_slots: u32) -> (Pooled, u32, u32, u32) {
    let (mut p, a, b) = six_markets(page_slots);
    let liquidator = p.funded(100_000);
    p.set_mark(5, 600);
    let risks = risks_of(&p.w);
    assert!(p.wide(a).is_liquidatable(&risks, 0, p.w.now).unwrap());
    assert!(!Wide::inline(p.w.seats[a as usize])
        .is_liquidatable(&risks, 0, p.w.now)
        .unwrap());
    (p, a, b, liquidator)
}

#[test]
fn an_inline_position_is_liquidated_on_a_shortfall_its_overflow_positions_make() {
    let (mut p, a, _, liquidator) = underwater(8);
    let insurance = p.w.seats[INSURANCE_SEAT as usize].collateral;
    let outcome = p.liquidate(0, liquidator, a).unwrap();
    // Penalty `ceil(1,000 * 1%)` = 10 a lot; restoring margin needs
    // `ceil((2,800 - 2,000) * 10,000 / (1,000 * 500 - 10 * 10,000))` = 20 lots, so the
    // whole 10. Half of the 100 of penalty goes to the insurance seat.
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((outcome.liquidated, outcome.price), (10, 990));
    assert_eq!(outcome.penalty_to_insurance, 50);
    assert_eq!(
        p.w.seats[INSURANCE_SEAT as usize].collateral,
        insurance + 50
    );
    assert_eq!(p.wide(liquidator).slot(0).unwrap().base, 10);
    assert_eq!(p.count(a), 2);
}

#[test]
fn an_overflow_position_is_liquidated_into_a_free_inline_slot_and_its_pool_slot_returns() {
    let (mut p, a, _, liquidator) = underwater(8);
    p.liquidate(0, liquidator, a).unwrap();
    let insurance = p.w.seats[INSURANCE_SEAT as usize].collateral;
    let outcome = p.liquidate(5, liquidator, a).unwrap();
    // Equity 2,000 less 100 of penalty is 1,900 against `4 * 500 + 300` = 2,300; the
    // penalty here is `ceil(600 * 1%)` = 6, so 594 a lot, 60 in all, 30 to insurance.
    assert_eq!((outcome.liquidated, outcome.price), (10, 594));
    assert_eq!(outcome.penalty_to_insurance, 30);
    assert_eq!(
        p.w.seats[INSURANCE_SEAT as usize].collateral,
        insurance + 30
    );
    assert_eq!(p.count(a), 1);
    assert_eq!(p.available(3), 7);
    let received = p.wide(liquidator);
    assert_eq!(received.seat.slot_markets[..2], [1, 6]);
    assert_eq!(received.seat.perp[1].base, 10);
    assert_eq!(p.count(liquidator), 0);
}

#[test]
fn an_overflow_position_is_liquidated_into_a_pool_slot_of_a_liquidator_with_four_markets() {
    let (mut p, a, b, liquidator) = underwater(8);
    for m in 6..10 {
        p.trade(m, liquidator, b, MARK, 1);
    }
    p.liquidate(5, liquidator, a).unwrap();
    assert_eq!(p.count(liquidator), 1);
    let received = p.wide(liquidator);
    assert_eq!(received.overflow.markets[0], 6);
    assert_eq!(received.overflow.perp[0].base, 10);
    assert_eq!(p.count(a), 1);
}

/// A liquidator with four markets of its own on seat 2's full page: receiving market 5
/// would need a pool slot there. The slot seat 2's position gives back is free only once
/// the call has ended, so it does not count.
#[test]
fn a_liquidator_whose_home_page_is_full_is_told_so_and_nothing_changes() {
    let (mut p, a, _, _) = underwater(2);
    let seller = p.funded(COUNTERPARTY);
    let fillers: Vec<u32> = (0..4).map(|_| p.open()).collect();
    let liquidator = p.funded(100_000);
    assert_eq!((seller, fillers[3], liquidator), (5, 9, 10));
    assert_eq!(home_page(liquidator), home_page(a));
    for m in 6..10 {
        p.trade(m, liquidator, seller, MARK, 1);
    }
    let before = p.snapshot();
    let outcome = p.liquidate(5, liquidator, a).unwrap();
    assert_eq!(outcome.status, LiquidationStatus::LiquidatorSlotsFull);
    assert!(before == p.snapshot());
}

/// A page of `slots` slots, all of them the reserve, so only a privileged claim can take one.
fn reserved_page(slots: u32) -> Vec<u64> {
    let mut storage = page(slots);
    Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage))
        .unwrap()
        .set_reserve(slots);
    storage
}

/// The liquidator, seat 4, holds four markets inline and its home page 5 has two slots,
/// both of them the reserve. Its own fifth market is refused; its first takeover is not
/// and takes a reserve slot, marked. A second takeover that would need the reserve is
/// refused while the liquidator holds that slot, and nothing changes. Once the position
/// is closed the slot and its mark are given back, and the next takeover may use the
/// reserve again.
#[test]
fn a_takeover_dips_into_the_reserve_once_and_waits_for_that_slot_to_come_back() {
    let (mut p, a, b, liquidator) = underwater(8);
    p.pages[4] = reserved_page(2);
    for m in 6..10 {
        p.trade(m, liquidator, b, MARK, 1);
    }
    assert_eq!(home_page(liquidator), Ok(5));
    assert_eq!(p.available(5), 2);
    assert_eq!(
        p.place(4, liquidator, limit(Side::Bid, MARK - 100, 1)),
        Err(EngineError::PoolReserveOnly)
    );
    assert_eq!(
        p.liquidate(5, liquidator, a).unwrap().status,
        LiquidationStatus::Liquidated
    );
    assert_eq!((p.available(5), p.count(liquidator)), (1, 1));
    let before = p.snapshot();
    assert_eq!(
        p.liquidate(4, liquidator, a).unwrap().status,
        LiquidationStatus::LiquidatorSlotsFull
    );
    assert!(before == p.snapshot());
    assert_eq!(reserve_mark(&p.slot(5, 0)), 1);

    p.trade(5, b, liquidator, 600, 10);
    assert_eq!((p.available(5), p.count(liquidator)), (2, 0));
    assert_eq!(reserve_mark(&p.slot(5, 0)), 0);
    assert_eq!(
        p.liquidate(4, liquidator, a).unwrap().status,
        LiquidationStatus::Liquidated
    );
    assert_eq!((p.available(5), p.count(liquidator)), (1, 1));
    assert_eq!(reserve_mark(&p.slot(5, 0)), 1);
    let received = p.wide(liquidator).overflow.perp[0].base as u64;
    p.trade(4, b, liquidator, MARK, received);
    assert_eq!((p.available(5), p.count(liquidator)), (2, 0));
    assert_eq!(p.header(5).reserve, 2);
    assert_eq!(
        p.place(4, liquidator, limit(Side::Bid, MARK - 100, 1)),
        Err(EngineError::PoolReserveOnly)
    );
}

/// Page 5 has three slots and a reserve of two. The liquidator's first takeover finds a
/// free slot above the reserve and takes it as an ordinary claim, unmarked; so its
/// second, which finds only the reserve, may still take a reserve slot.
#[test]
fn a_takeover_with_room_above_the_reserve_takes_an_ordinary_slot_and_counts_against_nothing() {
    let (mut p, a, b, liquidator) = underwater(8);
    p.pages[4] = page(3);
    Pool::from_bytes(bytemuck::cast_slice_mut(&mut p.pages[4]))
        .unwrap()
        .set_reserve(2);
    for m in 6..10 {
        p.trade(m, liquidator, b, MARK, 1);
    }
    assert_eq!(
        p.liquidate(5, liquidator, a).unwrap().status,
        LiquidationStatus::Liquidated
    );
    assert_eq!(p.available(5), 2);
    assert_eq!(reserve_mark(&p.slot(5, 0)), 0);
    assert_eq!(
        p.liquidate(4, liquidator, a).unwrap().status,
        LiquidationStatus::Liquidated
    );
    assert_eq!((p.available(5), p.count(liquidator)), (1, 2));
    assert_eq!(
        [reserve_mark(&p.slot(5, 0)), reserve_mark(&p.slot(5, 1))],
        [0, 1]
    );
}

/// The liquidator holds a reserve slot of page 5. With the page's reserve lowered to
/// zero its own order on a new market is an ordinary claim above the reserve, and the
/// mark does not touch it.
#[test]
fn a_seat_holding_a_reserve_slot_still_makes_ordinary_claims_above_the_reserve() {
    let (mut p, a, b, liquidator) = underwater(8);
    p.pages[4] = reserved_page(2);
    for m in 6..10 {
        p.trade(m, liquidator, b, MARK, 1);
    }
    p.liquidate(5, liquidator, a).unwrap();
    assert_eq!(reserve_mark(&p.slot(5, 0)), 1);
    Pool::from_bytes(bytemuck::cast_slice_mut(&mut p.pages[4]))
        .unwrap()
        .set_reserve(0);
    assert!(p
        .place(4, liquidator, limit(Side::Bid, MARK - 100, 1))
        .is_ok());
    assert_eq!((p.available(5), p.count(liquidator)), (0, 2));
    assert_eq!(
        [reserve_mark(&p.slot(5, 0)), reserve_mark(&p.slot(5, 1))],
        [1, 0]
    );
}

#[test]
fn a_liquidation_with_the_targets_home_page_full_still_lands() {
    let (mut p, a, _, liquidator) = underwater(2);
    assert_eq!(p.available(3), 0);
    assert_eq!(
        p.liquidate(5, liquidator, a).unwrap().status,
        LiquidationStatus::Liquidated
    );
    assert_eq!(p.available(3), 1);
}

#[test]
fn funding_on_an_overflow_market_is_settled_when_the_seat_trades_on_another() {
    let (mut p, a, b) = six_markets(8);
    p.deposit(a, 4_000);
    p.w.markets[5].book.funding_index = 7;
    p.place(0, b, limit(Side::Bid, MARK, 1)).unwrap();
    p.place(0, a, ioc(Side::Ask, MARK, 1)).unwrap();
    let settled = p.wide(a).overflow.perp[1];
    // Long 10 lots pays `10 * (7 - 0)` = 70 when the seat is next touched.
    assert_eq!(settled.funding_checkpoint, 7);
    assert_eq!(settled.quote, -10_000 - 70);
}

#[test]
fn a_seat_whose_only_holding_is_an_overflow_position_is_not_closed() {
    let (mut p, a, b) = six_markets(8);
    for m in [0, 1, 2, 3, 4] {
        p.trade(m, b, a, MARK, LOTS);
    }
    assert_eq!(p.count(a), 1);
    let collateral = i128::from(p.w.seats[a as usize].collateral);
    p.w.seats[a as usize].collateral = 0;
    p.w.custody_collateral -= collateral;
    let mut inline_part = p.w.seats[a as usize];
    inline_part.overflow_count = 0;
    assert!(inline_part.holds_nothing());
    assert_eq!(p.close(a), Err(EngineError::SeatNotEmpty));
    let released = p.with_store(|w, _| {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        release_if_empty(&mut ledger, a)
    });
    assert!(!released);
    p.place(5, b, limit(Side::Bid, MARK, LOTS)).unwrap();
    p.place(5, a, reduce_only(ioc(Side::Ask, MARK, LOTS)))
        .unwrap();
    assert_eq!(p.count(a), 0);
    assert_eq!(p.close(a), Ok(()));
}

#[test]
fn a_debtor_with_an_overflow_position_is_not_covered_as_flat() {
    let (mut p, a, b) = six_markets(8);
    for m in [0, 1, 2, 3, 4] {
        p.trade(m, b, a, MARK, LOTS);
    }
    p.deposit(INSURANCE_SEAT, 100);
    p.w.markets[0].params.uncovered_shortfall = 100;
    p.w.seats[a as usize].collateral -= 6_050;
    p.w.custody_collateral -= 6_050;
    let paid = p.with_store(|w, store| {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cover_shortfall(&mut ledger, &mut w.markets[0].params, Some(store), a)
    });
    assert_eq!(paid, Ok(0));
    let mut alone = p.w.clone();
    let mut alone_ledger = ledger(&mut alone.header, &mut alone.seats);
    let inline_only = cover_shortfall(&mut alone_ledger, &mut alone.markets[0].params, None, a);
    assert_eq!(inline_only, Ok(0), "not read as flat without the pool");
    assert!(alone.seats == p.w.seats);
    let flat_debtor = p.open();
    p.w.seats[flat_debtor as usize].collateral = -50;
    p.w.custody_collateral -= 50;
    let paid = p.with_store(|w, store| {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        cover_shortfall(
            &mut ledger,
            &mut w.markets[0].params,
            Some(store),
            flat_debtor,
        )
    });
    assert_eq!(paid, Ok(50), "the same debt on a flat seat is covered");
}

/// One position of a seat, on its own market.
#[derive(Clone, Copy, Debug)]
struct Held {
    base: i64,
    quote: i64,
    checkpoint: i64,
    bid_lots: u64,
    ask_lots: u64,
}

fn held() -> impl Strategy<Value = Held> {
    (
        -1_000i64..1_000,
        -2_000_000i64..2_000_000,
        -50i64..50,
        0u64..50,
        0u64..50,
    )
        .prop_map(|(base, quote, checkpoint, bid_lots, ask_lots)| Held {
            base,
            quote,
            checkpoint,
            bid_lots,
            ask_lots,
        })
}

fn slot_of(held: &Held) -> PerpSlot {
    PerpSlot {
        base: held.base,
        quote: held.quote,
        funding_checkpoint: held.checkpoint,
        open_bid_lots: held.bid_lots,
        open_ask_lots: held.ask_lots,
    }
}

/// RULES 6 written a second time over a list of positions: equity, and the two margins
/// in atoms rounded up.
fn reference(collateral: i64, held: &[(usize, Held)], risks: &[MarketRisk]) -> [i128; 3] {
    let mut equity = i128::from(collateral);
    let (mut initial, mut maintenance) = (0i128, 0i128);
    for (market, position) in held {
        let risk = &risks[*market];
        let mark = i128::from(risk.mark);
        let base = i128::from(position.base);
        let moved = i128::from(risk.funding_index) - i128::from(position.checkpoint);
        equity += base * mark + i128::from(position.quote) - base * moved;
        let long = (base + i128::from(position.bid_lots)).max(0);
        let short = (i128::from(position.ask_lots) - base).max(0);
        initial += long.max(short) * mark * i128::from(risk.im_bps);
        maintenance += base.abs() * mark * i128::from(risk.mm_bps);
    }
    let atoms = |times_bps: i128| (times_bps + 9_999).div_euclid(10_000);
    [equity, atoms(initial), atoms(maintenance)]
}

/// The positions placed as `inline` says: inline slots in order, the rest overflow.
fn arranged(collateral: i64, held: &[(usize, Held)], inline: &[bool]) -> Wide {
    let mut seat = Seat::zeroed();
    seat.collateral = collateral;
    let mut overflow = NO_OVERFLOW;
    let (mut i, mut o) = (0, 0);
    for (at, ((market, position), keep_inline)) in held.iter().zip(inline).enumerate() {
        let tag = *market as u8 + 1;
        let must_be_inline = held.len() - at > OVERFLOW_SLOTS - o;
        if (*keep_inline || must_be_inline) && i < 4 {
            seat.slot_markets[i] = tag;
            seat.perp[i] = slot_of(position);
            i += 1;
        } else {
            overflow.markets[o] = tag;
            overflow.perp[o] = slot_of(position);
            o += 1;
        }
    }
    Wide {
        overflow,
        ..Wide::inline(seat)
    }
}

/// The wait bits are bits 5 to 7 of a seat's flags byte, row byte 122: writing them keeps
/// the house, vault, shared-budget and escrow flags, and a seat whose only flags are wait
/// bits is still given back by a blind release.
#[test]
fn the_wait_bits_keep_every_other_flag_and_never_keep_a_seat_from_release() {
    let mut rows = vec![0u8; 4 * SIDECAR_ROW_LEN];
    let flags = SIDECAR_ROW_LEN + 122;
    rows[flags] = 0b1_0111;
    set_wait_bits(&mut rows, 1, 0b101).unwrap();
    assert_eq!(rows[flags], 0b1011_0111);
    assert_eq!(wait_bits_of(&rows, 1), Ok(0b101));
    assert_eq!(
        set_wait_bits(&mut rows, 1, 0b1000),
        Err(EngineError::InvariantBroken)
    );
    assert_eq!(rows[flags], 0b1011_0111, "a refused write changes nothing");
    set_wait_bits(&mut rows, 1, 0).unwrap();
    assert_eq!(rows[flags], 0b1_0111);
    assert_eq!(wait_bits_of(&rows, 1), Ok(0));
    assert_eq!(release_listing(&rows, 1), Ok(None), "its own flags keep it");

    set_wait_bits(&mut rows, 2, 0b111).unwrap();
    assert_eq!(rows[2 * SIDECAR_ROW_LEN + 122], 0b1110_0000);
    assert_eq!(wait_bits_of(&rows, 2), Ok(0b111));
    assert_eq!(release_listing(&rows, 2), Ok(Some([false; SEAT_SLOTS])));
    let others = rows
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != flags && *at != 2 * SIDECAR_ROW_LEN + 122)
        .all(|(_, byte)| *byte == 0);
    assert!(others, "no other byte moves");
    assert_eq!(wait_bits_of(&rows, 4), Err(EngineError::ChainIncomplete));
    assert_eq!(
        set_wait_bits(&mut rows, 4, 1),
        Err(EngineError::ChainIncomplete)
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Every valuation counts a position the same wherever the seat keeps it, and agrees
    /// with the arithmetic written a second time, for up to `MAX_POSITIONS` markets.
    #[test]
    fn a_position_is_valued_the_same_inline_or_overflow(
        positions in proptest::collection::vec(held(), 0..=MAX_POSITIONS),
        inline in proptest::collection::vec(any::<bool>(), MAX_POSITIONS),
        marks in proptest::collection::vec(1u64..20_000, MAX_POSITIONS),
        indices in proptest::collection::vec(-50i64..50, MAX_POSITIONS),
        collateral in -1_000_000i64..10_000_000,
    ) {
        let mut w = World::new(4, 1);
        for id in 0..MAX_POSITIONS as u8 {
            let m = w.add_market(market(id));
            w.markets[m].price.price = marks[m];
            w.markets[m].book.funding_index = indices[m];
        }
        let risks = risks_of(&w);
        let held: Vec<(usize, Held)> = positions.into_iter().enumerate().collect();
        let spread = arranged(collateral, &held, &inline);
        let all_inline_first = arranged(collateral, &held, &[true; MAX_POSITIONS]);
        let expected = reference(collateral, &held, &risks);
        for wide in [spread, all_inline_first] {
            let valued = [
                wide.equity(&risks).unwrap(),
                wide.initial_margin(&risks).unwrap(),
                wide.maintenance_margin(&risks).unwrap(),
            ];
            prop_assert_eq!(valued, expected);
            prop_assert_eq!(wide.is_flat(), held.iter().all(|(_, h)| h.base == 0));
        }
    }
}
