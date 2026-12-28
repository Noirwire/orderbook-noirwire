//! The custody meter's flows and its cap (docs/next-layout/02-money-margin-and-liquidation.md,
//! 7.1 to 7.3): every inflow is held to the cap, an insurance seat in distress may pass it
//! by its debt and never past the ceiling, every outflow lowers what is booked, and the
//! cap setter refuses a cap below what is booked, above the largest cap, a stage that
//! skips or goes back, and a rise custody does not cover. Over random sequences of
//! deposits, withdrawals, fills, funding, fee collection, insurance funding and inbox
//! credits, what the meter books is exactly what the seats are owed.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

fn meter(booked: u64, cap: u64) -> Meter {
    Meter {
        booked,
        cap,
        high_water: booked,
        baseline: booked,
        ..Zeroable::zeroed()
    }
}

#[test]
fn the_largest_cap_leaves_the_recapitalisation_headroom_under_the_ceiling() {
    assert_eq!(BOOKED_CEILING, 1 << 50);
    assert_eq!(RECAP_HEADROOM, 1 << 46);
    assert_eq!(MAX_CUSTODY_CAP, BOOKED_CEILING - RECAP_HEADROOM);
    assert_eq!(LAST_STAGE, 2);
}

#[test]
fn an_inflow_up_to_the_cap_is_booked_and_one_past_it_changes_nothing() {
    let mut m = meter(990, 1_000);
    m.book_inflow(10).unwrap();
    assert_eq!(
        (m.booked, m.inflow_total, m.high_water, m.outflow_total),
        (1_000, 10, 1_000, 0)
    );
    let before = m;
    assert_eq!(m.book_inflow(1), Err(E::CustodyCapReached));
    assert_eq!(m, before);
    let mut full = meter(u64::MAX - 1, u64::MAX);
    assert_eq!(full.book_inflow(2), Err(E::MathOverflow));
}

#[test]
fn an_outflow_lowers_what_is_booked_and_never_below_zero() {
    let mut m = meter(100, 1_000);
    m.book_inflow(50).unwrap();
    m.book_outflow(120).unwrap();
    assert_eq!(
        (m.booked, m.inflow_total, m.outflow_total, m.high_water),
        (30, 50, 120, 150)
    );
    let before = m;
    assert_eq!(m.book_outflow(31), Err(E::InvariantBroken));
    assert_eq!(m, before);
    m.book_outflow(30).unwrap();
    assert_eq!(m.booked, 0);
    assert_eq!(
        m.booked,
        m.baseline
            .wrapping_add(m.inflow_total)
            .wrapping_sub(m.outflow_total)
    );
}

#[test]
fn an_outflow_is_refused_while_custody_and_the_unswept_credit_hold_less_than_is_booked() {
    let mut m = meter(1_000, 2_000);
    let before = m;
    assert_eq!(m.book_covered_outflow(10, 999), Err(E::CustodyShort));
    assert_eq!(m, before, "a refused outflow books nothing");
    assert_eq!(m.book_covered_outflow(10, 0), Err(E::CustodyShort));
    m.book_covered_outflow(10, 1_000).unwrap();
    assert_eq!((m.booked, m.outflow_total), (990, 10));
    m.book_covered_outflow(990, u128::MAX).unwrap();
    assert_eq!(m.booked, 0);
    assert_eq!(
        m.book_covered_outflow(1, u128::MAX),
        Err(E::InvariantBroken),
        "covered or not, no outflow pays out more than is booked"
    );
}

#[test]
fn insurance_in_distress_may_pass_the_cap_by_its_debt_and_never_the_ceiling() {
    let mut m = meter(1_000, 1_000);
    assert_eq!(
        m.book_insurance(10, 0),
        Err(E::CustodyCapReached),
        "no debt, no waiver"
    );
    assert_eq!(
        m.book_insurance(11, 10),
        Err(E::CustodyCapReached),
        "more than the debt is held to the cap"
    );
    m.book_insurance(10, 10).unwrap();
    assert_eq!((m.booked, m.inflow_total, m.high_water), (1_010, 10, 1_010));
    let mut under = meter(500, 1_000);
    under.book_insurance(400, 0).unwrap();
    assert_eq!(under.booked, 900, "under the cap no debt is needed");
    let mut near = meter(BOOKED_CEILING - 5, MAX_CUSTODY_CAP);
    let before = near;
    assert_eq!(near.book_insurance(6, 100), Err(E::CustodyCapReached));
    assert_eq!(near, before);
    near.book_insurance(5, 100).unwrap();
    assert_eq!(near.booked, BOOKED_CEILING);
}

#[test]
fn the_cap_setter_refuses_in_order_and_writes_only_the_cap_and_the_stage() {
    let mut m = meter(500, 1_000);
    let before = m;
    assert_eq!(
        m.set_cap(MAX_CUSTODY_CAP + 1, 0, u128::MAX),
        Err(E::CustodyCapInvalid)
    );
    assert_eq!(m.set_cap(2_000, 3, u128::MAX), Err(E::CustodyCapInvalid));
    assert_eq!(
        m.set_cap(2_000, 2, u128::MAX),
        Err(E::CustodyCapInvalid),
        "a stage rises by one a call"
    );
    assert_eq!(m.set_cap(499, 0, u128::MAX), Err(E::CustodyCapBelowBooked));
    assert_eq!(
        m.set_cap(2_000, 1, 499),
        Err(E::CustodyShort),
        "a rise needs custody and unswept credit to cover what is booked"
    );
    assert_eq!(m, before);
    m.set_cap(2_000, 1, 500).unwrap();
    assert_eq!((m.cap, m.stage), (2_000, 1));
    assert_eq!(m.set_cap(2_000, 0, u128::MAX), Err(E::CustodyCapInvalid));
    m.set_cap(500, 1, 0).unwrap();
    assert_eq!(m.cap, 500, "lowering to what is booked needs no cover");
    m.set_cap(MAX_CUSTODY_CAP, 2, 500).unwrap();
    assert_eq!((m.cap, m.stage), (MAX_CUSTODY_CAP, 2));
    let mut set = meter(500, 1_000);
    set.set_cap(1_000, 0, 0).unwrap();
    assert_eq!(set, meter(500, 1_000), "the same cap needs no cover");
    let written = Meter {
        cap: 7_000,
        stage: 1,
        ..meter(500, 1_000)
    };
    let mut changed = meter(500, 1_000);
    changed.set_cap(7_000, 1, 500).unwrap();
    assert_eq!(changed, written);
}

const SEATS: usize = 6;
const CAP: u64 = 40_000_000;

#[derive(Clone, Debug)]
enum Step {
    Deposit {
        seat: u8,
        asset: u8,
        amount: u32,
    },
    Withdraw {
        seat: u8,
        asset: u8,
        amount: u32,
    },
    Trade {
        buyer: u8,
        seller: u8,
        ticks: u8,
        size: u8,
    },
    Funding(u8),
    Fees {
        asset: u8,
        amount: u32,
    },
    Insure(u32),
    Credit {
        seat: u8,
        amount: u32,
    },
    Cap(u32),
}

fn step() -> impl Strategy<Value = Step> {
    let seat = 0..SEATS as u8;
    prop_oneof![
        4 => (seat.clone(), 0..3u8, 1..3_000_000u32)
            .prop_map(|(seat, asset, amount)| Step::Deposit { seat, asset, amount }),
        4 => (seat.clone(), 0..3u8, 1..3_000_000u32)
            .prop_map(|(seat, asset, amount)| Step::Withdraw { seat, asset, amount }),
        4 => (seat.clone(), seat.clone(), 0..10u8, 1..40u8)
            .prop_map(|(buyer, seller, ticks, size)| Step::Trade { buyer, seller, ticks, size }),
        1 => (1..120u8).prop_map(Step::Funding),
        2 => (0..3u8, 1..50_000u32).prop_map(|(asset, amount)| Step::Fees { asset, amount }),
        2 => (1..2_000_000u32).prop_map(Step::Insure),
        3 => (seat.clone(), 1..3_000_000u32)
            .prop_map(|(seat, amount)| Step::Credit { seat, amount }),
        1 => (1..80u32).prop_map(Step::Cap),
    ]
}

fn asset_of(code: u8) -> Asset {
    match code {
        0 => Asset::Collateral,
        1 => Asset::Spot(QUOTE),
        _ => Asset::Spot(BASE),
    }
}

/// Whether `asset` is held in the collateral token's custody, which the meter books. The
/// collateral token of this world is `QUOTE`.
fn metered(asset: Asset) -> bool {
    asset != Asset::Spot(BASE)
}

/// What the seats are owed in the collateral token: I1', as the migration's census
/// counts it.
fn owed(w: &World) -> i128 {
    let mut funding: FundingIndices = [None; MARKETS];
    let mut markets = 0u8;
    for market in &w.markets {
        funding[usize::from(market.params.market_id)] = Some(market.book.funding_index);
        markets |= 1 << market.params.market_id;
    }
    let mut census = Census::new(w.seats.len() as u32);
    for seat in &w.seats {
        census
            .read(seat, markets, &funding, usize::from(QUOTE))
            .unwrap();
    }
    census.owed()
}

#[derive(Clone, Copy, Debug, Default)]
struct Tally {
    fills: u32,
    outflows: u32,
    cap_refusals: u32,
    unmetered: u32,
}

struct Rig {
    w: World,
    market: usize,
    seats: Vec<u32>,
    meter: Meter,
    waived: bool,
    tally: Tally,
}

impl Rig {
    fn new() -> Rig {
        let (mut w, market) = perp_world(perp_params(0));
        let seats = (0..SEATS).map(|_| w.open()).collect();
        Rig {
            w,
            market,
            seats,
            meter: meter(0, CAP),
            waived: false,
            tally: Tally::default(),
        }
    }

    fn seat(&self, at: u8) -> u32 {
        self.seats[usize::from(at)]
    }

    /// Books an inflow on a copy of the meter, then runs `credit`; the meter keeps the
    /// copy only when both pass, as one instruction would.
    fn inflow(
        &mut self,
        asset: Asset,
        amount: u64,
        book: impl FnOnce(&mut Meter) -> EngineResult<()>,
        credit: impl FnOnce(&mut World) -> EngineResult<()>,
    ) {
        let mut next = self.meter;
        if metered(asset) && book(&mut next).is_err() {
            assert!(self.meter.booked + amount > self.meter.cap);
            self.tally.cap_refusals += 1;
            return;
        }
        if credit(&mut self.w).is_ok() {
            self.meter = next;
            self.tally.unmetered += u32::from(!metered(asset));
        }
    }

    fn outflow(&mut self, asset: Asset, amount: u64, debit: impl FnOnce(&mut World) -> bool) {
        if debit(&mut self.w) {
            self.tally.outflows += 1;
            if metered(asset) {
                self.meter.book_outflow(amount).unwrap();
            }
        }
    }

    fn apply(&mut self, step: &Step) {
        match *step {
            Step::Deposit {
                seat,
                asset,
                amount,
            } => {
                let (seat, asset, amount) = (self.seat(seat), asset_of(asset), u64::from(amount));
                self.inflow(
                    asset,
                    amount,
                    |m| m.book_inflow(amount),
                    |w| w.deposit(seat, asset, amount),
                );
            }
            Step::Credit { seat, amount } => {
                let (seat, amount) = (self.seat(seat), u64::from(amount));
                self.inflow(
                    Asset::Collateral,
                    amount,
                    |m| m.book_inflow(amount),
                    |w| w.deposit(seat, Asset::Collateral, amount),
                );
            }
            Step::Insure(amount) => {
                let amount = u64::from(amount);
                let collateral = self.w.seats[INSURANCE_SEAT as usize].collateral;
                let debt = u64::try_from(-i128::from(collateral)).unwrap_or(0);
                let over = self.meter.booked + amount > self.meter.cap;
                self.inflow(
                    Asset::Collateral,
                    amount,
                    |m| m.book_insurance(amount, debt),
                    |w| w.deposit(INSURANCE_SEAT, Asset::Collateral, amount),
                );
                self.waived |= over && self.meter.booked > self.meter.cap;
            }
            Step::Withdraw {
                seat,
                asset,
                amount,
            } => {
                let (seat, asset, amount) = (self.seat(seat), asset_of(asset), u64::from(amount));
                self.outflow(asset, amount, |w| w.withdraw(seat, asset, amount).is_ok());
            }
            Step::Fees { asset, amount } => {
                let (asset, amount) = (asset_of(asset), u64::from(amount));
                self.outflow(asset, amount, |w| {
                    let markets: Vec<MarketParams> = w.markets.iter().map(|m| m.params).collect();
                    let mut ledger = ledger(&mut w.header, &mut w.seats);
                    let collected = collect_fees(&mut ledger, &markets, asset, amount).is_ok();
                    if collected {
                        match asset {
                            Asset::Collateral => w.custody_collateral -= i128::from(amount),
                            Asset::Spot(token) => {
                                w.custody_spot[usize::from(token)] -= u128::from(amount)
                            }
                        }
                    }
                    w.check_invariants();
                    collected
                });
            }
            Step::Trade {
                buyer,
                seller,
                ticks,
                size,
            } => {
                let (buyer, seller) = (self.seat(buyer), self.seat(seller));
                let price = MARK - 50 + 10 * u64::from(ticks);
                let size = u64::from(size);
                let market = self.market;
                if self
                    .w
                    .place(market, seller, limit(Side::Ask, price, size))
                    .is_ok()
                {
                    let taken = self.w.place(market, buyer, ioc(Side::Bid, price, size));
                    self.tally.fills += u32::from(taken.is_ok_and(|outcome| outcome.filled > 0));
                    let _ = self.w.cancel_all(market, seller, 8);
                }
            }
            Step::Funding(seconds) => {
                let now = self.w.now + i64::from(seconds) * 60;
                self.w.now = now;
                let price = &mut self.w.markets[self.market].price;
                price.publish_time = now;
                price.accepted_at = now;
                let _ = self.w.fund(self.market);
            }
            Step::Cap(millions) => {
                let cap = u64::from(millions) * 1_000_000;
                let covered = self.custody();
                let stage = self.meter.stage;
                let _ = self.meter.set_cap(cap, stage, covered as u128);
            }
        }
    }

    fn custody(&self) -> i128 {
        self.w.custody_collateral + self.w.custody_spot[usize::from(QUOTE)] as i128
    }

    fn check(&self) {
        let m = &self.meter;
        assert_eq!(
            i128::from(m.booked),
            owed(&self.w),
            "I1: booked is what the seats are owed"
        );
        assert_eq!(i128::from(m.booked), self.custody(), "I2 with no surplus");
        assert_eq!(
            m.booked,
            m.baseline
                .wrapping_add(m.inflow_total)
                .wrapping_sub(m.outflow_total),
            "I3"
        );
        assert!(m.high_water >= m.booked);
        assert!(
            m.booked <= m.cap || self.waived,
            "only a recapitalisation passes the cap"
        );
        assert!(m.booked <= BOOKED_CEILING);
    }
}

fn run(steps: &[Step]) -> Tally {
    let mut rig = Rig::new();
    rig.check();
    for step in steps {
        rig.apply(step);
        rig.check();
    }
    rig.tally
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    #[test]
    fn the_meter_books_what_the_seats_are_owed_after_any_sequence(
        steps in prop::collection::vec(step(), 1..120),
    ) {
        run(&steps);
    }
}

#[test]
fn the_random_sequences_fill_withdraw_and_reach_the_cap_often() {
    use proptest::strategy::ValueTree;
    let strategy = prop::collection::vec(step(), 1..120);
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let cases = 100;
    let mut total = Tally::default();
    for _ in 0..cases {
        let steps = strategy.new_tree(&mut runner).unwrap().current();
        let tally = run(&steps);
        total.fills += tally.fills;
        total.outflows += tally.outflows;
        total.cap_refusals += tally.cap_refusals;
        total.unmetered += tally.unmetered;
    }
    assert!(total.fills >= cases, "{total:?}");
    assert!(total.outflows >= 3 * cases, "{total:?}");
    assert!(total.cap_refusals >= cases / 4, "{total:?}");
    assert!(total.unmetered >= cases / 2, "{total:?}");
}

#[test]
fn a_hand_driven_sequence_moves_money_through_every_metered_flow() {
    let mut rig = Rig::new();
    let steps = [
        Step::Deposit {
            seat: 0,
            asset: 0,
            amount: 2_000_000,
        },
        Step::Deposit {
            seat: 1,
            asset: 0,
            amount: 2_000_000,
        },
        Step::Deposit {
            seat: 2,
            asset: 1,
            amount: 500_000,
        },
        Step::Deposit {
            seat: 3,
            asset: 2,
            amount: 500_000,
        },
        Step::Trade {
            buyer: 0,
            seller: 1,
            ticks: 3,
            size: 20,
        },
        Step::Funding(90),
        Step::Trade {
            buyer: 1,
            seller: 0,
            ticks: 8,
            size: 20,
        },
        Step::Fees {
            asset: 0,
            amount: 1,
        },
        Step::Insure(300_000),
        Step::Credit {
            seat: 4,
            amount: 1_000_000,
        },
        Step::Withdraw {
            seat: 2,
            asset: 1,
            amount: 500_000,
        },
        Step::Withdraw {
            seat: 3,
            asset: 2,
            amount: 500_000,
        },
        Step::Withdraw {
            seat: 4,
            asset: 0,
            amount: 1_000_000,
        },
    ];
    for step in &steps {
        rig.apply(step);
        rig.check();
    }
    let m = rig.meter;
    assert!(m.inflow_total > 0 && m.outflow_total > 0);
    assert!(m.booked > 0);
}
