//! `cover_shortfall_range_with` (`docs/next-layout/08-loss-bounds.md`, 3.1): a range of
//! covers that shares one room of the insurance seat, over cross debts and over the
//! bucket debts of seats whose home pages of the pool differ.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;

const SEATS: usize = 16;
const M: usize = 0;
/// What each bankrupt cross long owes: 1,100 of collateral less a loss of 1,500.
const DEBT: u64 = 400;

/// Four bankrupt longs at seats 4 to 7, taken over while the insurance and fee seats were
/// empty, so market 0 records all of their debts.
fn cross_debtors() -> (World, Vec<u32>) {
    let mut w = World::new(SEATS, 8);
    let m = w.add_market(free_perp());
    let maker = funded(&mut w, 1_000_000);
    let liquidator = funded(&mut w, 10_000_000);
    let debtors: Vec<u32> = (0..4).map(|_| funded(&mut w, 1_100)).collect();
    for debtor in &debtors {
        buy_from(&mut w, m, *debtor, maker, MARK, 10);
    }
    w.set_price(m, 850);
    for debtor in &debtors {
        w.liquidate(m, liquidator, *debtor, 10).unwrap();
        assert_eq!(w.collateral(*debtor), -(DEBT as i64));
    }
    assert_eq!(recorded(&w), 4 * DEBT);
    (w, debtors)
}

fn recorded(w: &World) -> u64 {
    w.markets[M].params.uncovered_shortfall
}

fn fill(w: &mut World, seat: u32, amount: u64) {
    if amount > 0 {
        w.deposit(seat, Asset::Collateral, amount).unwrap();
    }
}

fn cover(w: &mut World, start: u32, count: u16, room: Option<u64>) -> CoverTally {
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let tally = cover_shortfall_range_with(
        &mut ledger,
        &mut w.markets[M].params,
        None,
        start,
        count,
        room,
    )
    .unwrap();
    w.check_invariants();
    tally
}

fn debts(w: &World, debtors: &[u32]) -> Vec<i64> {
    debtors.iter().map(|seat| w.collateral(*seat)).collect()
}

#[test]
fn an_empty_range_covers_nothing_and_changes_nothing() {
    let (mut w, _) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 10_000);
    let before = w.bytes();
    let beyond = SEATS as u32;

    for (start, count) in [(4, 0), (beyond, 10), (u32::MAX, u16::MAX)] {
        for room in [None, Some(0), Some(u64::MAX)] {
            let tally = cover(&mut w, start, count, room);
            assert_eq!(tally, CoverTally::default(), "start {start} count {count}");
            assert_eq!(w.bytes(), before, "start {start} count {count}");
        }
    }
}

#[test]
fn a_range_of_one_seat_is_the_single_cover_of_it() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 10_000);
    let mut single = w.clone();

    let tally = cover(&mut w, debtors[1], 1, None);
    let mut view = ledger(&mut single.header, &mut single.seats);
    let by_one = cover_shortfall_with(
        &mut view,
        &mut single.markets[M].params,
        None,
        debtors[1],
        None,
    )
    .unwrap();

    assert_eq!(tally, by_one);
    assert_eq!((tally.paid, tally.insurance_spent), (DEBT, DEBT));
    assert_eq!(w.bytes(), single.bytes());
    assert_eq!(debts(&w, &debtors), [-400, 0, -400, -400]);
}

#[test]
fn a_range_over_the_whole_table_pays_every_debtor() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 10_000);

    let tally = cover(&mut w, 0, u16::MAX, None);

    assert_eq!((tally.paid, tally.insurance_spent), (1_600, 1_600));
    assert_eq!(debts(&w, &debtors), [0, 0, 0, 0]);
    assert_eq!(recorded(&w), 0);
    assert_eq!(w.collateral(INSURANCE_SEAT), 8_400);
}

#[test]
fn a_range_that_runs_out_of_insurance_pays_in_seat_order_and_keeps_the_rest_recorded() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 500);

    let tally = cover(&mut w, 0, u16::MAX, None);

    assert_eq!((tally.paid, tally.insurance_spent), (500, 500));
    assert_eq!(debts(&w, &debtors), [0, -300, -400, -400]);
    assert_eq!(recorded(&w), 1_100);
    assert_eq!(w.collateral(INSURANCE_SEAT), 0);
}

#[test]
fn the_fee_seat_pays_what_the_insurance_seat_cannot_over_the_range() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 500);
    fill(&mut w, FEE_SEAT, 300);

    let tally = cover(&mut w, 0, u16::MAX, None);

    assert_eq!((tally.paid, tally.insurance_spent), (800, 500));
    assert_eq!(debts(&w, &debtors), [0, 0, -400, -400]);
    assert_eq!(recorded(&w), 800);
    assert_eq!(w.collateral(FEE_SEAT), 0);
}

#[test]
fn one_room_is_shared_by_the_range_and_the_insurance_above_it_is_kept() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 10_000);

    let tally = cover(&mut w, 0, u16::MAX, Some(500));

    assert_eq!((tally.paid, tally.insurance_spent), (500, 500));
    assert_eq!(debts(&w, &debtors), [0, -300, -400, -400]);
    assert_eq!(w.collateral(INSURANCE_SEAT), 9_500);
}

#[test]
fn a_range_with_no_room_is_paid_by_the_fee_seat_alone() {
    let (mut w, debtors) = cross_debtors();
    fill(&mut w, INSURANCE_SEAT, 10_000);
    fill(&mut w, FEE_SEAT, 100);

    let tally = cover(&mut w, 0, u16::MAX, Some(0));

    assert_eq!((tally.paid, tally.insurance_spent), (100, 0));
    assert_eq!(debts(&w, &debtors), [-300, -400, -400, -400]);
    assert_eq!(w.collateral(INSURANCE_SEAT), 10_000);
}

const BUCKET_DEBT: u64 = 460;
const DEBTORS: usize = 10;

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
    store.set_group_waits(GroupWaits::UNKNOWN);
    store
}

#[derive(Clone)]
struct Pooled {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    debtors: Vec<u32>,
}

impl Pooled {
    /// Ten seats, 4 to 13, so their home pages run 5 to 8 and then 1 to 6, each holding a
    /// long of 10 lots in isolated margin with a bucket of 1,000, wound down at 854 while
    /// the insurance seat was empty, so market 0 records every bucket's debt.
    fn bucket_debtors() -> Pooled {
        let mut w = World::new(SEATS, 32);
        w.add_market(free_perp());
        let maker = funded(&mut w, 1_000_000);
        let _idle = funded(&mut w, 1);
        let debtors: Vec<u32> = (0..DEBTORS).map(|_| funded(&mut w, 2_000)).collect();
        let mut pooled = Pooled {
            w,
            rows: vec![0; SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(64)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            debtors,
        };
        for seat in pooled.debtors.clone() {
            pooled.open_isolated_long(seat, maker);
        }
        pooled.wind_down_at(854, maker);
        assert_eq!(recorded(&pooled.w), DEBTORS as u64 * BUCKET_DEBT);
        pooled
    }

    fn open_isolated_long(&mut self, seat: u32, maker: u32) {
        let key = self.w.key(seat);
        let risks = self.w.risks();
        let env = Env {
            now: self.w.now,
            exchange_paused: false,
            quote_ok: true,
            max_steps: 8,
            markets: &risks,
            hash: sha,
        };
        {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            let trader = Trader { seat, owner: &key };
            set_margin_mode(&mut ledger, Some(&mut store), trader, M as u8, true).unwrap();
            move_isolated(
                &mut ledger,
                Some(&mut store),
                &env,
                trader,
                M as u8,
                1_000,
                true,
            )
            .unwrap();
        }
        self.place(maker, limit(Side::Ask, MARK, 10));
        self.place(seat, ioc(Side::Bid, MARK, 10));
    }

    fn place(&mut self, seat: u32, order: NewOrder) {
        let key = self.w.key(seat);
        let risks = self.w.risks();
        let env = Env {
            now: self.w.now,
            exchange_paused: false,
            quote_ok: true,
            max_steps: 8,
            markets: &risks,
            hash: sha,
        };
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = self.w.markets[M].as_mut();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let mut journal = Journal::new(&mut self.w.journal);
        place_order_under(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            &mut self.w.fills,
        )
        .unwrap();
    }

    fn wind_down_at(&mut self, price: u64, maker: u32) {
        let marked = self.w.now;
        self.w.markets[M].price = Price {
            price: 880,
            publish_time: marked,
            accepted_at: marked,
        };
        self.w.now += 3_600;
        let feed = DeadFeed {
            now: self.w.now,
            dead_after: 3_600,
            source_publish_time: marked,
            observed_publish_time: Some(marked),
            incident_since: 0,
            session: SESSION_OPEN,
            session_changed_at: 0,
        };
        let mut wind_down = WindDown::default();
        let mut view = self.w.markets[M].as_mut();
        start_wind_down(&mut view, &mut wind_down, &feed, price, Starter::Admin).unwrap();
        for seat in self.debtors.clone() {
            let settled = self.settle(&mut wind_down, seat);
            assert_eq!(settled.uncovered, BUCKET_DEBT);
        }
        self.settle(&mut wind_down, maker);
    }

    fn settle(&mut self, wind_down: &mut WindDown, seat: u32) -> WindDownSettlement {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = self.w.markets[M].as_mut();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let mut journal = Journal::new(&mut self.w.journal);
        settle_wound_down(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            wind_down,
            seat,
            None,
        )
        .unwrap()
        .unwrap()
    }

    /// Pays the insurance seat past the world's own invariant check, which does not read
    /// bucket cash.
    fn pay_insurance(&mut self, amount: u64) {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, INSURANCE_SEAT, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
    }

    fn cover(&mut self, start: u32, count: u16, room: Option<u64>) -> CoverTally {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        cover_shortfall_range_with(
            &mut ledger,
            &mut self.w.markets[M].params,
            Some(&mut store),
            start,
            count,
            room,
        )
        .unwrap()
    }

    /// Every seat's collateral and bucket cash add up to what custody holds, every
    /// position being closed.
    fn check_custody(&self) {
        let collateral: i128 = self
            .w
            .seats
            .iter()
            .filter(|seat| seat.is_open())
            .map(|seat| i128::from(seat.collateral))
            .sum();
        let buckets: i128 = self.buckets().iter().map(|cash| i128::from(*cash)).sum();
        assert_eq!(collateral + buckets, self.w.custody_collateral);
    }

    fn buckets(&self) -> Vec<i64> {
        let mut scratch = self.clone();
        let store = store(&mut scratch.rows, &mut scratch.pages, &mut scratch.undo);
        self.debtors
            .iter()
            .map(|seat| {
                let stored = self.w.seats[*seat as usize];
                let wide = Wide {
                    seat: stored,
                    overflow: store.load(*seat, &stored).unwrap(),
                    traded: false,
                };
                wide.bucket_cash(M).unwrap()
            })
            .collect()
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes
    }
}

#[test]
fn a_range_across_home_pages_pays_each_bucket_on_its_own_page() {
    let mut pooled = Pooled::bucket_debtors();
    pooled.pay_insurance(10_000);
    let debtors = pooled.debtors.clone();
    let pages: Vec<u32> = debtors
        .iter()
        .map(|seat| home_page(*seat).unwrap())
        .collect();
    assert_eq!(pages, [5, 6, 7, 8, 1, 2, 3, 4, 5, 6]);
    let mut by_singles = pooled.clone();

    let tally = pooled.cover(6, 4, None);
    for seat in 6..10 {
        let mut store = store(
            &mut by_singles.rows,
            &mut by_singles.pages,
            &mut by_singles.undo,
        );
        let mut ledger = ledger(&mut by_singles.w.header, &mut by_singles.w.seats);
        cover_shortfall_with(
            &mut ledger,
            &mut by_singles.w.markets[M].params,
            Some(&mut store),
            seat,
            None,
        )
        .unwrap();
    }

    assert_eq!(tally.paid, 4 * BUCKET_DEBT);
    assert_eq!(tally.insurance_spent, 4 * BUCKET_DEBT);
    assert_eq!(
        pooled.buckets(),
        [-460, -460, 0, 0, 0, 0, -460, -460, -460, -460]
    );
    assert_eq!(pooled.snapshot(), by_singles.snapshot());
    pooled.check_custody();
}

#[test]
fn a_room_runs_out_part_way_across_home_pages() {
    let mut pooled = Pooled::bucket_debtors();
    pooled.pay_insurance(10_000);

    let tally = pooled.cover(0, u16::MAX, Some(5 * BUCKET_DEBT + 100));

    assert_eq!(tally.paid, 5 * BUCKET_DEBT + 100);
    assert_eq!(tally.insurance_spent, tally.paid);
    assert_eq!(
        pooled.buckets(),
        [0, 0, 0, 0, 0, -360, -460, -460, -460, -460]
    );
    assert_eq!(
        recorded(&pooled.w),
        DEBTORS as u64 * BUCKET_DEBT - tally.paid
    );
    assert_eq!(
        pooled.w.collateral(INSURANCE_SEAT),
        10_000 - tally.paid as i64
    );
    pooled.check_custody();
}

#[test]
fn a_range_without_the_pool_passes_over_every_bucket_debt() {
    let mut pooled = Pooled::bucket_debtors();
    pooled.pay_insurance(10_000);
    let before = pooled.snapshot();

    let mut view = ledger(&mut pooled.w.header, &mut pooled.w.seats);
    let tally = cover_shortfall_range_with(
        &mut view,
        &mut pooled.w.markets[M].params,
        None,
        0,
        u16::MAX,
        None,
    )
    .unwrap();

    assert_eq!(tally, CoverTally::default());
    assert_eq!(pooled.snapshot(), before);
}
