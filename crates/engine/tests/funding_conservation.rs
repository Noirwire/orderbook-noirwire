//! Random runs under the funding clock (base rate plus imbalance) on eleven markets, the
//! house seat holding positions on several of them: after every funding step what the
//! longs pay is exactly what the shorts and the house receive, and no atom appears or is
//! lost.

mod common;
mod pooled_rig;

use bytemuck::Zeroable;
use common::rig::risks_of;
use common::*;
use noirwire_orderbook_engine::*;
use pooled_rig::Rig;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::cell::Cell;

const MARKETS_USED: usize = 11;
const USERS: usize = 4;
const HOUR: i64 = 3_600;
const FIRST_MARK: u64 = 1_000_000;
const PLENTY: u64 = 1_000_000_000_000;
const BASE_MICRO_BP: u32 = 1_000_000;
const SKEW_MAX_MICRO_BP: u32 = 10_000_000;
const SCALE_ATOMS: u64 = 100_000_000;
const MULT_PPM: u32 = 1_000_000;

fn market_params(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.im_bps = 2_000;
    params.mm_bps = 500;
    params.taker_fee_bps = 10;
    params.funding_cap_bps = 50;
    params.funding_interval = HOUR;
    params.max_price_age = 1 << 40;
    params.band_bps = 1_500;
    params.max_open_orders = 8;
    params.liq_insurance_share_bps = 5_000;
    params
}

#[derive(Clone, Debug)]
enum Op {
    Quote {
        market: usize,
        bid: bool,
        lots: u64,
    },
    Take {
        market: usize,
        user: usize,
        buys: bool,
        lots: u64,
    },
    HouseTakes {
        market: usize,
        user: usize,
        buys: bool,
        lots: u64,
    },
    Between {
        market: usize,
        buyer: usize,
        seller: usize,
        lots: u64,
    },
    Liquidate {
        market: usize,
        user: usize,
    },
    Mark {
        market: usize,
        price: u64,
    },
    Wait {
        seconds: i64,
    },
    Step {
        seconds: i64,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let market = 0..MARKETS_USED;
    let user = 0..USERS;
    prop_oneof![
        3 => (market.clone(), any::<bool>(), 1u64..60)
            .prop_map(|(market, bid, lots)| Op::Quote { market, bid, lots }),
        5 => (market.clone(), user.clone(), any::<bool>(), 1u64..60).prop_map(
            |(market, user, buys, lots)| Op::Take { market, user, buys, lots }
        ),
        2 => (market.clone(), user.clone(), any::<bool>(), 1u64..40).prop_map(
            |(market, user, buys, lots)| Op::HouseTakes { market, user, buys, lots }
        ),
        2 => (market.clone(), user.clone(), user.clone(), 1u64..40).prop_map(
            |(market, buyer, seller, lots)| Op::Between { market, buyer, seller, lots }
        ),
        1 => (market.clone(), user)
            .prop_map(|(market, user)| Op::Liquidate { market, user }),
        2 => (market, 85_000u64..115_000)
            .prop_map(|(market, ten)| Op::Mark { market, price: ten * 10 }),
        2 => (1i64..2_000).prop_map(|seconds| Op::Wait { seconds }),
        3 => (HOUR..3 * HOUR).prop_map(|seconds| Op::Step { seconds }),
    ]
}

#[derive(Default)]
struct Seen {
    steps_that_moved: Cell<u32>,
    remainders_carried: Cell<u32>,
    house_paid: Cell<u32>,
    house_received: Cell<u32>,
    realised: Cell<u32>,
    most_house_markets: Cell<u32>,
}

fn bump(cell: &Cell<u32>) {
    cell.set(cell.get() + 1);
}

/// One position as a funding step finds it: what it is worth with its unpaid funding.
struct Held {
    seat: u32,
    market: usize,
    base: i64,
    value: i128,
}

struct Run {
    rig: Rig,
    clocks: Vec<FundingClock>,
    house: u32,
    record: HouseSeat,
    users: [u32; USERS],
    liquidator: u32,
}

impl Run {
    fn new(user_collateral: u64, opening: &[(usize, bool, u64)]) -> Run {
        let markets: Vec<_> = (0..MARKETS_USED as u8).map(market_params).collect();
        let mut rig = Rig::new(12, 16, &markets);
        let house = rig.funded(PLENTY);
        let liquidator = rig.funded(PLENTY);
        let users = core::array::from_fn(|_| rig.funded(user_collateral));
        rig.deposit(INSURANCE_SEAT, PLENTY);
        for market in 0..MARKETS_USED {
            rig.set_mark(market, FIRST_MARK);
        }
        let now = rig.w.now;
        let clocks = (0..MARKETS_USED)
            .map(|_| {
                let mut clock = FundingClock::zeroed();
                start_clock(&mut clock, HOUR, now).unwrap();
                clock
            })
            .collect();
        let record = HouseSeat::of(house, &rig.w.key(house)).unwrap();
        let mut run = Run {
            rig,
            clocks,
            house,
            record,
            users,
            liquidator,
        };
        for (market, (user, buys, lots)) in opening.iter().enumerate() {
            run.take(market, *user, *buys, *lots);
        }
        run
    }

    fn inputs(&self, market: usize) -> StepInputs {
        let state = &self.rig.w.markets[market];
        StepInputs::of(
            &state.params,
            &state.price,
            false,
            PauseRecord::default(),
            BASE_MICRO_BP,
            SKEW_MAX_MICRO_BP,
            SCALE_ATOMS,
            MULT_PPM,
        )
    }

    fn settle_clock(&mut self, market: usize) {
        let inputs = self.inputs(market);
        let now = self.rig.w.now;
        touch_clock(
            &mut self.clocks[market],
            &mut self.rig.w.markets[market].book,
            &inputs,
            now,
            true,
        )
        .unwrap();
    }

    /// An engine call that can move a position, with the clock settled before it and the
    /// house position counted around it, as the exchange does.
    fn counted(&mut self, market: usize, call: impl FnOnce(&mut Rig)) {
        self.settle_clock(market);
        let before = self.rig.house_lots(self.record, market);
        call(&mut self.rig);
        let after = self.rig.house_lots(self.record, market);
        let inputs = self.inputs(market);
        let now = self.rig.w.now;
        house_moved(
            &mut self.clocks[market],
            &mut self.rig.w.markets[market].book,
            &inputs,
            now,
            true,
            after - before,
        )
        .unwrap();
    }

    fn cancel_all_on(&mut self, market: usize) {
        let state = &self.rig.w.markets[market];
        let resting: Vec<(u32, u64)> = state
            .live(Side::Bid)
            .iter()
            .chain(state.live(Side::Ask))
            .map(|order| (order.seat, order.sequence))
            .collect();
        for (seat, sequence) in resting {
            self.rig.cancel(market, seat, sequence).unwrap();
        }
    }

    /// The house quotes and `user` takes the quote.
    fn take(&mut self, market: usize, user: usize, buys: bool, lots: u64) {
        let (quote, taking) = if buys {
            (Side::Ask, Side::Bid)
        } else {
            (Side::Bid, Side::Ask)
        };
        let mark = self.rig.w.markets[market].price.price;
        let (house, seat) = (self.house, self.users[user]);
        self.cancel_all_on(market);
        self.counted(market, |rig| {
            let _ = rig.place_shared(market, house, post_only(quote, mark, lots));
        });
        self.counted(market, |rig| {
            let _ = rig.place(market, seat, ioc(taking, mark, lots));
        });
        self.cancel_all_on(market);
    }

    /// `maker` rests at the mark and `taker` takes it.
    fn trade(&mut self, market: usize, taker: u32, maker: u32, buys: bool, lots: u64) {
        let (rest, taking) = if buys {
            (Side::Ask, Side::Bid)
        } else {
            (Side::Bid, Side::Ask)
        };
        let mark = self.rig.w.markets[market].price.price;
        self.cancel_all_on(market);
        self.counted(market, |rig| {
            let _ = rig.place(market, maker, limit(rest, mark, lots));
        });
        self.counted(market, |rig| {
            let _ = rig.place(market, taker, ioc(taking, mark, lots));
        });
        self.cancel_all_on(market);
    }

    fn held(&self) -> Vec<Held> {
        let mut held = Vec::new();
        for seat in self.rig.open_seats() {
            let wide = self.rig.wide(seat);
            for (market, slot) in wide.positions() {
                if slot.base == 0 {
                    continue;
                }
                held.push(Held {
                    seat,
                    market,
                    base: slot.base,
                    value: self.value(slot, market),
                });
            }
        }
        held
    }

    fn value(&self, slot: &PerpSlot, market: usize) -> i128 {
        let index = self.rig.w.markets[market].book.funding_index;
        i128::from(slot.quote) - i128::from(slot.base) * i128::from(index - slot.funding_checkpoint)
    }

    fn units(&self, market: usize) -> i128 {
        let book = &self.rig.w.markets[market].book;
        i128::from(book.funding_index) * 65_536 + i128::from(book.funding_carry)
    }

    /// The carry units the steps that end by `now` must add to `market`'s index, from the
    /// clock and the house position before they are written.
    fn expected_units(&self, market: usize, now: i64) -> i128 {
        let clock = &self.clocks[market];
        if now < clock.due {
            return 0;
        }
        let mark = self.rig.w.markets[market].price.price;
        let users = -i128::from(clock.house_net_lots);
        let params = self.inputs(market).rate;
        let step = |seconds: u32, integral: i128| {
            if seconds == 0 {
                return 0;
            }
            let average = integral / i128::from(seconds);
            let rate = funding_rate_micro_bp(&params, average * i128::from(mark), false).unwrap();
            step_units(mark, rate, seconds).unwrap()
        };
        let left = clock.due - clock.touch;
        let first = step(
            clock.open_seconds + u32::try_from(left).unwrap(),
            clock.integral() + users * i128::from(left),
        );
        let whole = i128::from((now - clock.due) / HOUR);
        first + whole * step(HOUR as u32, users * i128::from(HOUR))
    }

    /// Time passes, every clock settles, and every seat's funding is paid into its
    /// positions by a real engine call.
    fn funding_step(&mut self, seconds: i64, seen: &Seen) -> Result<(), TestCaseError> {
        let held = self.held();
        let index_before: Vec<i64> = self
            .rig
            .w
            .markets
            .iter()
            .map(|state| state.book.funding_index)
            .collect();
        let insurance = self.rig.w.seats[INSURANCE_SEAT as usize].collateral;
        let seats = self.rig.open_seats();
        let risks = risks_of(&self.rig.w);
        let equity: Vec<i128> = seats
            .iter()
            .map(|seat| self.rig.wide(*seat).equity(&risks).unwrap())
            .collect();

        self.rig.w.now += seconds;
        let now = self.rig.w.now;
        for market in 0..MARKETS_USED {
            let units = self.units(market) + self.expected_units(market, now);
            self.settle_clock(market);
            prop_assert_eq!(
                self.units(market),
                units,
                "market {} index and carry",
                market
            );
            let carry = self.rig.w.markets[market].book.funding_carry;
            prop_assert!(carry.unsigned_abs() < 65_536);
            if carry != 0 {
                bump(&seen.remainders_carried);
            }
            let mark = self.rig.w.markets[market].price.price;
            self.rig.set_mark(market, mark);
        }
        let risks = risks_of(&self.rig.w);
        let owed_after: Vec<i128> = seats
            .iter()
            .map(|seat| self.rig.wide(*seat).equity(&risks).unwrap())
            .collect();

        for seat in &seats {
            if *seat == INSURANCE_SEAT || *seat == FEE_SEAT {
                continue;
            }
            if self.rig.withdraw(*seat, 1).is_ok() {
                self.rig.deposit(*seat, 1);
                bump(&seen.realised);
            }
        }
        self.rig.check_money();
        prop_assert_eq!(
            self.rig.w.seats[INSURANCE_SEAT as usize].collateral,
            insurance,
            "funding moved insurance money"
        );

        for (market, start) in index_before.iter().enumerate() {
            let moved = i128::from(self.rig.w.markets[market].book.funding_index - start);
            let (mut longs_paid, mut shorts_received, mut house_received) = (0i128, 0i128, 0i128);
            for position in held.iter().filter(|p| p.market == market) {
                let wide = self.rig.wide(position.seat);
                let slot = wide.slot(market).unwrap();
                prop_assert_eq!(slot.base, position.base);
                let paid = position.value - self.value(slot, market);
                prop_assert_eq!(
                    paid,
                    i128::from(position.base) * moved,
                    "seat {} market {}",
                    position.seat,
                    market
                );
                if position.seat == self.house {
                    house_received = -paid;
                } else if position.base > 0 {
                    longs_paid += paid;
                } else {
                    shorts_received -= paid;
                }
            }
            prop_assert_eq!(
                longs_paid,
                shorts_received + house_received,
                "market {}",
                market
            );
            let house_lots = self.clocks[market].house_net_lots;
            prop_assert_eq!(house_lots, self.rig.house_lots(self.record, market));
            prop_assert_eq!(house_received, -i128::from(house_lots) * moved);
            if moved != 0 {
                bump(&seen.steps_that_moved);
            }
            if house_received > 0 {
                bump(&seen.house_received);
            }
            if house_received < 0 {
                bump(&seen.house_paid);
            }
        }

        let mut all_paid = 0i128;
        for (at, seat) in seats.iter().enumerate() {
            let paid = equity[at] - owed_after[at];
            all_paid += paid;
            let expected: i128 = held
                .iter()
                .filter(|p| p.seat == *seat)
                .map(|p| {
                    let index = self.rig.w.markets[p.market].book.funding_index;
                    i128::from(p.base) * i128::from(index - index_before[p.market])
                })
                .sum();
            prop_assert_eq!(paid, expected, "seat {} equity", seat);
        }
        prop_assert_eq!(all_paid, 0, "funding created or lost money");
        Ok(())
    }

    fn step(&mut self, op: &Op, seen: &Seen) -> Result<(), TestCaseError> {
        match *op {
            Op::Quote { market, bid, lots } => {
                let side = if bid { Side::Bid } else { Side::Ask };
                let mark = self.rig.w.markets[market].price.price;
                let house = self.house;
                self.counted(market, |rig| {
                    let _ = rig.place_shared(market, house, post_only(side, mark, lots));
                });
            }
            Op::Take {
                market,
                user,
                buys,
                lots,
            } => self.take(market, user, buys, lots),
            Op::HouseTakes {
                market,
                user,
                buys,
                lots,
            } => self.trade(market, self.house, self.users[user], buys, lots),
            Op::Between {
                market,
                buyer,
                seller,
                lots,
            } => {
                if buyer != seller {
                    self.trade(market, self.users[buyer], self.users[seller], true, lots);
                }
            }
            Op::Liquidate { market, user } => {
                let (liquidator, target) = (self.liquidator, self.users[user]);
                self.counted(market, |rig| {
                    let _ = rig.liquidate(market, liquidator, target);
                });
            }
            Op::Mark { market, price } => {
                self.settle_clock(market);
                self.rig.set_mark(market, price);
            }
            Op::Wait { seconds } => {
                self.rig.w.now += seconds;
                for market in 0..MARKETS_USED {
                    let mark = self.rig.w.markets[market].price.price;
                    self.settle_clock(market);
                    self.rig.set_mark(market, mark);
                }
            }
            Op::Step { seconds } => self.funding_step(seconds, seen)?,
        }
        Ok(())
    }

    fn house_markets(&self) -> u32 {
        self.rig
            .wide(self.house)
            .positions()
            .filter(|(_, slot)| slot.base != 0)
            .count() as u32
    }
}

fn run(seed: u8) {
    let config = Config {
        cases: 512,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]);
    let mut runner = TestRunner::new_with_rng(config, rng);
    let strategy = (
        10_000_000u64..200_000_000,
        prop::collection::vec((0..USERS, any::<bool>(), 1u64..40), MARKETS_USED),
        prop::collection::vec(op(), 1..50),
        HOUR..3 * HOUR,
    );
    let seen = Seen::default();
    let outcome = runner.run(&strategy, |(collateral, opening, ops, last)| {
        let mut run = Run::new(collateral, &opening);
        seen.most_house_markets
            .set(seen.most_house_markets.get().max(run.house_markets()));
        for op in &ops {
            run.step(op, &seen)?;
        }
        run.funding_step(last, &seen)
    });
    if let Err(error) = outcome {
        panic!("{error}");
    }
    eprintln!(
        "seed {seed}: market steps that moved the index {}, carried remainders {}, house paid \
         {}, house received {}, seats realised {}, most house markets {}",
        seen.steps_that_moved.get(),
        seen.remainders_carried.get(),
        seen.house_paid.get(),
        seen.house_received.get(),
        seen.realised.get(),
        seen.most_house_markets.get()
    );
    assert!(seen.most_house_markets.get() > SEAT_SLOTS as u32);
    assert!(seen.steps_that_moved.get() > 0);
    assert!(seen.remainders_carried.get() > 0);
    assert!(seen.house_paid.get() > 0);
    assert!(seen.house_received.get() > 0);
    assert!(seen.realised.get() > 0);
}

#[test]
fn what_longs_pay_is_what_shorts_and_the_house_receive_seed_41() {
    run(41);
}

#[test]
fn what_longs_pay_is_what_shorts_and_the_house_receive_seed_42() {
    run(42);
}

#[test]
fn what_longs_pay_is_what_shorts_and_the_house_receive_seed_43() {
    run(43);
}

#[test]
fn what_longs_pay_is_what_shorts_and_the_house_receive_seed_44() {
    run(44);
}
