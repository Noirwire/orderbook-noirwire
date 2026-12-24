//! The custody meter's shortfall sweep (docs/next-layout/02-money-margin-and-liquidation.md,
//! 10.7): a scan over any split of the seat table followed by its applies, one risk page a
//! call, takes off exactly what one whole reconcile pass takes off, and no interleaving of
//! debts, repayments, covers, fills, older reconciles and sweep calls lets an apply use a
//! surplus a later event made stale.

mod common;

use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

const DEBTOR_FUNDS: u64 = 1_100;
const LOTS: u64 = 10;
/// The perp markets the world trades on, ids 0 to 3, all on risk page 0.
const NEAR: u8 = 4;
/// The perp markets on risk page 1, ids 8 and 9. The world holds at most eight markets
/// and none of its seats trades on these, so they sit beside it, recording only stale
/// shortfall.
const FAR: [u8; 2] = [8, 9];

struct Scene {
    w: World,
    far: Vec<MarketParams>,
    meter: Meter,
    liquidator: u32,
    maker: u32,
}

fn scene(seat_capacity: usize) -> Scene {
    let mut w = World::new(seat_capacity, 8);
    for id in 0..NEAR {
        w.add_market(perp_params(id));
    }
    let maker = funded(&mut w, 1_000_000_000);
    let liquidator = funded(&mut w, 1_000_000_000);
    Scene {
        w,
        far: FAR.iter().map(|&id| perp_params(id)).collect(),
        meter: Meter {
            cap: u64::MAX,
            ..bytemuck::Zeroable::zeroed()
        },
        liquidator,
        maker,
    }
}

impl Scene {
    fn perp_mask(&self) -> u64 {
        self.params()
            .iter()
            .map(|market| 1u64 << market.market_id)
            .fold(0, |mask, bit| mask | bit)
    }

    /// Every perp market's settings, by rising id.
    fn params(&self) -> Vec<MarketParams> {
        let near = self.w.markets.iter().map(|market| market.params);
        near.chain(self.far.iter().copied()).collect()
    }

    fn set_params(&mut self, params: &[MarketParams]) {
        for after in params {
            match FAR.iter().position(|&id| id == after.market_id) {
                Some(at) => self.far[at] = *after,
                None => self.w.markets[usize::from(after.market_id)].params = *after,
            }
        }
    }

    /// Sets market `id`'s recorded shortfall, on either page.
    fn record(&mut self, id: u8, shortfall: u64) {
        let mut params = self.params();
        let market = params.iter_mut().find(|m| m.market_id == id).unwrap();
        market.uncovered_shortfall = shortfall;
        self.set_params(&params);
    }

    fn records(&self) -> Vec<u64> {
        self.params()
            .iter()
            .map(|market| market.uncovered_shortfall)
            .collect()
    }

    fn total(&self) -> u64 {
        self.records().iter().sum()
    }

    /// What flat seats owe, as the world counts it.
    fn owed(&self) -> u64 {
        self.w.flat_debt()
    }

    /// A new seat long ten lots at 1,000 on market 0, which the mark at 700 bankrupts.
    fn long(&mut self) -> u32 {
        self.w.set_price(0, 1_000);
        self.w.markets[0].params.status = STATUS_ACTIVE;
        let seat = funded(&mut self.w, DEBTOR_FUNDS);
        buy_from(&mut self.w, 0, seat, self.maker, 1_000, LOTS);
        seat
    }

    /// A seat that a liquidation at 700 leaves in debt, with the shortfall recorded.
    fn debtor(&mut self) -> u32 {
        let seat = self.long();
        self.w.set_price(0, 700);
        let outcome = self.w.liquidate(0, self.liquidator, seat, LOTS).unwrap();
        self.w.set_price(0, 1_000);
        assert!(outcome.uncovered > 0, "setup: no shortfall was recorded");
        seat
    }

    fn scan(&mut self, count: u16) -> EngineResult<Scan> {
        let perp = self.perp_mask();
        let recorded = self.total();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        scan_shortfall(&mut ledger, &mut self.meter, None, perp, recorded, count)
    }

    /// Scans the whole table in calls of `counts`, cycled, and returns the outcome of
    /// the call that read the last seat.
    fn scan_through(&mut self, counts: &[u16]) -> Scan {
        for &count in counts.iter().cycle() {
            let outcome = self.scan(count).unwrap();
            if outcome != Scan::Reading {
                return outcome;
            }
        }
        unreachable!()
    }

    /// One apply call on `page`, naming exactly that page's markets.
    fn apply(&mut self, page: u8) -> EngineResult<u64> {
        let named: Vec<u8> = self
            .params()
            .iter()
            .map(|market| market.market_id)
            .filter(|id| id / 8 == page)
            .collect();
        self.apply_named(page, &named)
    }

    /// One apply call on `page` naming the markets `named`, which writes their records
    /// back only when it is not refused.
    fn apply_named(&mut self, page: u8, named: &[u8]) -> EngineResult<u64> {
        let perp = self.perp_mask();
        let all = self.params();
        let mut params: Vec<MarketParams> = named
            .iter()
            .map(|id| *all.iter().find(|m| m.market_id == *id).unwrap())
            .collect();
        let removed = apply_sweep(
            &mut self.meter,
            self.w.header.debt_epoch,
            perp,
            page,
            &mut params,
        )?;
        self.set_params(&params);
        Ok(removed)
    }

    /// Every apply the pending sweep still asks for, in its order, and what they removed.
    fn apply_all(&mut self) -> u64 {
        let mut removed = 0;
        while self.meter.sweep_next != 0 {
            removed += self.apply(self.meter.sweep_next - 1).unwrap();
        }
        removed
    }

    /// The records, the ledger header and the amount one whole pass of the older reconcile
    /// over every perp market leaves, on a copy.
    fn whole_pass(&self) -> (Vec<u64>, LedgerHeader, u64) {
        let mut header = self.w.header;
        let mut seats = self.w.seats.clone();
        let mut params = self.params();
        let removed = {
            let mut ledger = ledger(&mut header, &mut seats);
            reconcile_shortfall(&mut ledger, &mut params, u16::MAX).unwrap()
        };
        let records = params.iter().map(|m| m.uncovered_shortfall).collect();
        (records, header, removed)
    }

    /// A new long that a fall of the mark to 700, or funding of 200 a lot, leaves under
    /// water, then tries to close against the maker's bid. Whether it ended flat.
    fn closed_under_water(&mut self, by_funding: bool) -> bool {
        let seat = self.long();
        let price = if by_funding {
            let index = self.w.markets[0].book.funding_index;
            self.w.set_funding_index(0, index + 200);
            1_000
        } else {
            self.w.set_price(0, 700);
            700
        };
        let risks = self.w.risks();
        assert!(
            margins(&self.w.seats[seat as usize], &risks).0 < 0,
            "setup: the long is not under water"
        );
        self.w
            .place(0, self.maker, limit(Side::Bid, price, LOTS))
            .unwrap();
        let _ = self
            .w
            .place(0, seat, reduce_only(ioc(Side::Ask, price, LOTS)));
        self.w.cancel_all(0, self.maker, 32).unwrap();
        self.w.set_price(0, 1_000);
        self.w.seats[seat as usize]
            .perp
            .iter()
            .all(|slot| slot.base == 0)
    }

    /// The older reconcile over every perp market at once, as the next layout's named form.
    fn named_reconcile(&mut self, count: u16) -> EngineResult<u64> {
        let mut params = self.params();
        let removed = {
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            reconcile_shortfall_named(&mut ledger, &mut params, None, count)?
        };
        self.set_params(&params);
        Ok(removed)
    }
}

#[test]
fn the_meter_is_seventy_two_bytes_at_the_offsets_of_the_layout() {
    assert_eq!(METER_BODY_LEN, 72);
    assert_eq!(core::mem::size_of::<Meter>(), 72);
    let offsets = [
        (core::mem::offset_of!(Meter, booked), 16),
        (core::mem::offset_of!(Meter, cap), 24),
        (core::mem::offset_of!(Meter, high_water), 32),
        (core::mem::offset_of!(Meter, inflow_total), 40),
        (core::mem::offset_of!(Meter, outflow_total), 48),
        (core::mem::offset_of!(Meter, baseline), 64),
        (core::mem::offset_of!(Meter, sweep_surplus), 72),
        (core::mem::offset_of!(Meter, sweep_epoch), 80),
        (core::mem::offset_of!(Meter, stage), 84),
        (core::mem::offset_of!(Meter, sweep_next), 85),
    ];
    for (offset, in_account) in offsets {
        assert_eq!(offset + 16, in_account);
    }
}

/// The vector of file 02 10.7, with collateral standing in for the isolated bucket this
/// build does not have: A owes 30 and B 10, both flat; C owes 5 behind an open position
/// and is not counted. Market 0 records 40 and market 3 records 20, both on page 0, so
/// the scan finds 20 beyond what is owed and the apply takes it off market 0.
#[test]
fn the_worked_vector_lowers_market_zero_by_the_surplus() {
    let mut s = scene(8);
    let a = s.w.open();
    let b = s.w.open();
    let c = funded(&mut s.w, 1_000);
    buy_from(&mut s.w, 0, c, s.maker, 1_000, 1);
    s.w.seats[a as usize].collateral = -30;
    s.w.seats[b as usize].collateral = -10;
    s.w.seats[c as usize].collateral = -5;
    s.record(0, 40);
    s.record(3, 20);

    assert_eq!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { surplus: 20 })
    );
    assert_eq!(s.meter.sweep_surplus, 20);
    assert_eq!(s.meter.sweep_next, 1);
    assert_eq!(s.meter.sweep_epoch, s.w.header.debt_epoch);

    assert_eq!(s.apply(0), Ok(20));
    assert_eq!(s.records()[0], 20);
    assert_eq!(s.records()[3], 20);
    assert_eq!((s.meter.sweep_surplus, s.meter.sweep_next), (0, 0));
}

#[test]
fn a_scan_and_its_applies_over_any_split_take_off_what_one_whole_pass_does() {
    let splits: [&[u16]; 6] = [
        &[1],
        &[2],
        &[3, 1],
        &[5, 2, 7],
        &[64],
        &[SCAN_SEATS_PER_CALL],
    ];
    for counts in splits {
        let mut s = scene(16);
        let first = s.debtor();
        let _second = s.debtor();
        s.w.deposit(first, Asset::Collateral, 30).unwrap();
        s.record(2, 7);
        s.record(9, 11);
        let (records, header, expected) = s.whole_pass();
        assert!(expected > 0, "setup: nothing to lower");

        let outcome = s.scan_through(counts);
        assert_eq!(outcome, Scan::Finished { surplus: expected }, "{counts:?}");
        assert_eq!(s.apply_all(), expected, "{counts:?}");
        assert_eq!(s.records(), records, "{counts:?}");
        assert_eq!(s.w.header, header, "{counts:?}");
        assert_eq!(s.meter.sweep_surplus, 0);
        assert_eq!(s.total(), s.owed());
    }
}

#[test]
fn a_count_of_zero_or_above_the_limit_is_refused_and_changes_nothing() {
    let mut s = scene(8);
    s.debtor();
    assert_eq!(s.scan(3), Ok(Scan::Reading));
    let (header, meter) = (s.w.header, s.meter);
    for count in [0, SCAN_SEATS_PER_CALL + 1, u16::MAX] {
        assert_eq!(s.scan(count), Err(E::ScanRange), "{count}");
        assert_eq!((s.w.header, s.meter), (header, meter), "{count}");
    }
}

#[test]
fn no_scan_call_runs_over_a_pending_sweep_and_a_stale_one_is_cleared() {
    let mut s = scene(8);
    let debtor = s.debtor();
    s.w.deposit(debtor, Asset::Collateral, 10_000).unwrap();
    assert_eq!(
        s.owed(),
        0,
        "setup: page 0 alone cannot take the whole surplus"
    );
    s.record(9, 5);
    assert!(matches!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { .. })
    ));
    assert_eq!(s.meter.sweep_next, 1);
    assert_eq!(s.apply(0).map(|removed| removed > 0), Ok(true));
    assert_eq!(s.meter.sweep_next, 2, "page 1 is still to come");
    let (header, meter) = (s.w.header, s.meter);
    assert_eq!(s.scan(1), Err(E::SweepPending));
    assert_eq!((s.w.header, s.meter), (header, meter));

    s.debtor();
    assert!(!s.meter.sweep_pending(s.w.header.debt_epoch));
    assert_eq!(s.scan(1), Ok(Scan::Reading));
    assert_eq!((s.meter.sweep_surplus, s.meter.sweep_next), (0, 0));
}

#[test]
fn an_apply_out_of_order_or_while_idle_is_refused_and_changes_nothing() {
    let mut s = scene(8);
    let before = s.records();
    let meter = s.meter;
    for page in [0, 1, 6] {
        assert_eq!(s.apply(page), Err(E::ApplyOutOfOrder), "idle, page {page}");
        assert_eq!((s.records(), s.meter), (before.clone(), meter));
    }

    s.record(2, 9);
    s.record(8, 4);
    assert_eq!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { surplus: 13 })
    );
    let before = s.records();
    let meter = s.meter;
    for page in [1, 2, 6, 255] {
        assert_eq!(s.apply(page), Err(E::ApplyOutOfOrder), "page {page}");
        assert_eq!((s.records(), s.meter), (before.clone(), meter));
    }
    assert_eq!(s.apply(0), Ok(9));
    assert_eq!(s.apply(0), Err(E::ApplyOutOfOrder), "page 0 is done");
    assert_eq!(s.apply(1), Ok(4));
    assert_eq!(s.total(), 0);
    assert_eq!(s.apply(1), Err(E::ApplyOutOfOrder), "the sweep ended");
}

#[test]
fn an_apply_must_name_exactly_the_pages_markets_in_rising_order() {
    let mut s = scene(8);
    s.record(1, 9);
    assert!(matches!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { surplus: 9 })
    ));
    let before = s.records();
    let meter = s.meter;
    let every: Vec<u8> = (0..NEAR).collect();
    let mut reversed = every.clone();
    reversed.reverse();
    let mut twice = every.clone();
    twice.push(NEAR - 1);
    let without_zero: Vec<u8> = (1..NEAR).collect();
    let mut with_other_page = every.clone();
    with_other_page.push(FAR[0]);
    for named in [&[][..], &without_zero, &reversed, &twice, &with_other_page] {
        assert_eq!(s.apply_named(0, named), Err(E::RiskRowMissing), "{named:?}");
        assert_eq!((s.records(), s.meter), (before.clone(), meter));
    }
    assert_eq!(s.apply_named(0, &every), Ok(9));
}

/// A liquidation that records a shortfall after the scan moves `debt_epoch`, so the next
/// apply clears the sweep and lowers nothing: the new debt was never counted.
#[test]
fn a_debt_recorded_after_the_scan_makes_the_next_apply_lower_nothing() {
    let mut s = scene(10);
    let debtor = s.debtor();
    s.w.deposit(debtor, Asset::Collateral, 10_000).unwrap();
    s.record(9, 3);
    assert!(matches!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { .. })
    ));
    s.debtor();
    let before = s.records();
    assert_eq!(s.apply(0), Ok(0));
    assert_eq!(s.records(), before);
    assert_eq!((s.meter.sweep_surplus, s.meter.sweep_next), (0, 0));
    assert!(s.total() >= s.owed());
}

/// A scan leaves a surplus pending; the older reconcile then takes the same surplus off
/// itself. It moves `debt_epoch`, so the apply that follows takes nothing: without that the
/// records would end below what the flat seats owe.
#[test]
fn an_older_reconcile_after_a_scan_leaves_the_apply_nothing_to_take_twice() {
    let mut s = scene(8);
    let first = s.debtor();
    let second = s.debtor();
    s.w.deposit(first, Asset::Collateral, 10_000).unwrap();
    let owed = s.owed();
    assert!(owed > 0 && s.w.collateral(second) < 0);
    assert!(matches!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { surplus }) if surplus > 0
    ));
    let epoch = s.w.header.debt_epoch;
    assert!(s.named_reconcile(u16::MAX).unwrap() > 0);
    assert_eq!(s.total(), owed);
    assert_eq!(s.w.header.debt_epoch, epoch.wrapping_add(1));

    assert_eq!(s.apply(0), Ok(0));
    assert_eq!(s.total(), owed, "the records still hold what is owed");
    assert_eq!(s.meter.sweep_next, 0);
}

#[test]
fn an_older_reconcile_that_lowers_nothing_leaves_the_debt_epoch() {
    let mut s = scene(8);
    s.debtor();
    let epoch = s.w.header.debt_epoch;
    assert_eq!(s.named_reconcile(u16::MAX), Ok(0));
    assert_eq!(s.w.header.debt_epoch, epoch);
}

#[test]
fn a_cover_and_a_repayment_between_the_scan_and_the_apply_keep_the_records_at_what_is_owed() {
    let mut s = scene(10);
    let covered = s.debtor();
    let repays = s.debtor();
    s.record(9, 17);
    assert_eq!(
        s.scan(SCAN_SEATS_PER_CALL),
        Ok(Scan::Finished { surplus: 17 })
    );
    s.w.deposit(INSURANCE_SEAT, Asset::Collateral, 50).unwrap();
    assert_eq!(s.w.cover_shortfall(0, covered), Ok(50));
    s.w.deposit(repays, Asset::Collateral, 25).unwrap();
    assert_eq!(s.apply_all(), 17);
    assert!(s.total() >= s.owed());
    s.scan_through(&[SCAN_SEATS_PER_CALL]);
    s.apply_all();
    assert_eq!(s.total(), s.owed());
}

#[test]
fn a_seat_under_water_cannot_close_into_flat_debt_so_only_a_liquidation_adds_debt_a_scan_missed() {
    let mut control = scene(8);
    let seat = control.long();
    let maker = control.maker;
    control
        .w
        .place(0, maker, limit(Side::Bid, 1_000, LOTS))
        .unwrap();
    control
        .w
        .place(0, seat, reduce_only(ioc(Side::Ask, 1_000, LOTS)))
        .unwrap();
    assert!(
        control.w.seats[seat as usize]
            .perp
            .iter()
            .all(|slot| slot.base == 0),
        "a seat above water closes"
    );
    for by_funding in [false, true] {
        let mut s = scene(8);
        s.debtor();
        s.record(9, 17);
        assert_eq!(
            s.scan(SCAN_SEATS_PER_CALL),
            Ok(Scan::Finished { surplus: 17 })
        );
        let (owed, epoch) = (s.owed(), s.w.header.debt_epoch);
        assert!(
            !s.closed_under_water(by_funding),
            "by funding {by_funding}: the close went through"
        );
        assert_eq!(s.owed(), owed, "by funding {by_funding}");
        assert_eq!(s.w.header.debt_epoch, epoch, "by funding {by_funding}");
        assert_eq!(s.apply_all(), 17);
        assert!(s.total() >= s.owed());
    }
}

#[test]
fn a_credit_books_the_inflow_and_raises_the_high_water_mark() {
    let mut meter = Meter {
        booked: 10,
        cap: u64::MAX,
        high_water: 50,
        inflow_total: u64::MAX,
        ..bytemuck::Zeroable::zeroed()
    };
    meter.book_inflow(5).unwrap();
    assert_eq!(
        (meter.booked, meter.inflow_total, meter.high_water),
        (15, 4, 50)
    );
    meter.book_inflow(40).unwrap();
    assert_eq!((meter.booked, meter.high_water), (55, 55));
    let before = meter;
    assert_eq!(meter.book_inflow(u64::MAX), Err(E::MathOverflow));
    assert_eq!(meter, before);
}

#[derive(Clone, Debug)]
enum Step {
    Debt,
    Repay { pick: u8, amount: u64 },
    Cover { pick: u8, insurance: u64 },
    Fill,
    Churn,
    Stale { market: u8, amount: u64 },
    Older { count: u16 },
    Scan { count: u16 },
    Apply,
    UnderWater { by_funding: bool },
}

fn steps() -> BoxedStrategy<Step> {
    let ids: Vec<u8> = (0..NEAR).chain(FAR).collect();
    prop_oneof![
        3 => Just(Step::Debt),
        3 => (any::<u8>(), 1u64..600).prop_map(|(pick, amount)| Step::Repay { pick, amount }),
        2 => (any::<u8>(), 1u64..400)
            .prop_map(|(pick, insurance)| Step::Cover { pick, insurance }),
        1 => Just(Step::Fill),
        1 => Just(Step::Churn),
        1 => (prop::sample::select(ids), 1u64..50)
            .prop_map(|(market, amount)| Step::Stale { market, amount }),
        1 => (1u16..9).prop_map(|count| Step::Older { count }),
        6 => (1u16..9).prop_map(|count| Step::Scan { count }),
        4 => Just(Step::Apply),
        1 => any::<bool>().prop_map(|by_funding| Step::UnderWater { by_funding }),
    ]
    .boxed()
}

fn pick_of(debtors: &[u32], pick: u8) -> Option<u32> {
    if debtors.is_empty() {
        return None;
    }
    debtors.get(usize::from(pick) % debtors.len()).copied()
}

/// Random interleavings of liquidations that leave debt, repayments, covers, real fills,
/// seats released and taken, stale records, the older reconcile and scan and apply calls
/// of any size. After every step the records are at least what flat seats owe, an apply
/// lowers by exactly what it reports, and one whose sweep a recorded debt or an older
/// reconcile's lowering made stale lowers nothing.
#[test]
fn no_interleaving_lets_an_apply_lower_a_record_below_what_flat_seats_owe() {
    let config = Config {
        cases: Config::default().cases.max(64),
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[11; 32]);
    let mut runner = TestRunner::new_with_rng(config, rng);
    let histories = prop::collection::vec(steps(), 20..120);

    runner
        .run(&histories, |history| {
            let mut s = scene(40);
            let mut debtors: Vec<u32> = Vec::new();
            let mut applied = 0u32;
            for step in &history {
                match step {
                    Step::Debt => {
                        if s.w.seats.iter().filter(|seat| !seat.is_open()).count() > 2 {
                            debtors.push(s.debtor());
                        }
                    }
                    Step::Repay { pick, amount } => {
                        if let Some(seat) = pick_of(&debtors, *pick) {
                            s.w.deposit(seat, Asset::Collateral, *amount).unwrap();
                        }
                    }
                    Step::Cover { pick, insurance } => {
                        if let Some(seat) = pick_of(&debtors, *pick) {
                            s.w.deposit(INSURANCE_SEAT, Asset::Collateral, *insurance)
                                .unwrap();
                            s.w.cover_shortfall(0, seat).unwrap();
                        }
                    }
                    Step::Fill => {
                        if s.w.seats.iter().filter(|seat| !seat.is_open()).count() > 2 {
                            s.long();
                        }
                    }
                    Step::Churn => {
                        if s.w.seats.iter().filter(|seat| !seat.is_open()).count() > 2 {
                            let seat = s.w.open();
                            s.w.close(seat).unwrap();
                        }
                    }
                    Step::UnderWater { by_funding } => {
                        if s.w.seats.iter().filter(|seat| !seat.is_open()).count() > 2 {
                            prop_assert!(
                                !s.closed_under_water(*by_funding),
                                "a seat under water closed into debt"
                            );
                        }
                    }
                    Step::Stale { market, amount } => {
                        let record = s
                            .params()
                            .iter()
                            .find(|m| m.market_id == *market)
                            .unwrap()
                            .uncovered_shortfall;
                        s.record(*market, record + amount);
                    }
                    Step::Older { count } => match s.named_reconcile(*count) {
                        Ok(_) | Err(E::NoShortfallRecorded) => {}
                        Err(error) => panic!("older reconcile: {error:?}"),
                    },
                    Step::Scan { count } => match s.scan(*count) {
                        Ok(_) | Err(E::SweepPending) => {}
                        Err(error) => panic!("scan: {error:?}"),
                    },
                    Step::Apply => {
                        if s.meter.sweep_next != 0 {
                            let stale = s.meter.sweep_epoch != s.w.header.debt_epoch;
                            let before = s.total();
                            let removed = s.apply(s.meter.sweep_next - 1).unwrap();
                            prop_assert_eq!(before - removed, s.total());
                            prop_assert!(!stale || removed == 0, "a stale sweep applied");
                            applied += u32::from(removed > 0);
                        }
                    }
                }
                prop_assert!(
                    s.total() >= s.owed(),
                    "recorded {} owed {}",
                    s.total(),
                    s.owed()
                );
            }
            let _ = applied;
            Ok(())
        })
        .unwrap();
}
