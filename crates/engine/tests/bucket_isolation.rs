//! Random runs over three isolated markets and two cross markets: a call changes no
//! isolated bucket it does not name, and an isolated loss never reaches another bucket or
//! the cross collateral.

mod common;
mod pooled_rig;

use common::*;
use noirwire_orderbook_engine::*;
use pooled_rig::Rig;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::cell::Cell;

const ISOLATED: usize = 3;
const MARKETS_USED: usize = 5;
const TRADERS: usize = 3;
const PLENTY: u64 = 1_000_000_000;

fn market_params(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.im_bps = 2_000;
    params.mm_bps = 500;
    params.taker_fee_bps = 10;
    params.funding_cap_bps = 0;
    params.band_bps = 1_500;
    params.liq_insurance_share_bps = 5_000;
    params
}

#[derive(Clone, Debug)]
enum Op {
    Trade {
        market: usize,
        trader: usize,
        buys: bool,
        lots: u64,
    },
    Close {
        market: usize,
        trader: usize,
    },
    Rest {
        market: usize,
        trader: usize,
        buys: bool,
        lots: u64,
    },
    Cancel {
        market: usize,
        trader: usize,
    },
    Move {
        market: usize,
        trader: usize,
        amount: i64,
    },
    Mode {
        market: usize,
        trader: usize,
        isolated: bool,
    },
    Withdraw {
        trader: usize,
        amount: u64,
    },
    Liquidate {
        market: usize,
        trader: usize,
    },
    Cover {
        market: usize,
        trader: usize,
    },
    Mark {
        market: usize,
        price: u64,
    },
    Funding {
        market: usize,
        delta: i64,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let market = 0..MARKETS_USED;
    let trader = 0..TRADERS;
    prop_oneof![
        6 => (market.clone(), trader.clone(), any::<bool>(), 1u64..20).prop_map(
            |(market, trader, buys, lots)| Op::Trade { market, trader, buys, lots }
        ),
        2 => (market.clone(), trader.clone())
            .prop_map(|(market, trader)| Op::Close { market, trader }),
        2 => (market.clone(), trader.clone(), any::<bool>(), 1u64..10).prop_map(
            |(market, trader, buys, lots)| Op::Rest { market, trader, buys, lots }
        ),
        1 => (market.clone(), trader.clone())
            .prop_map(|(market, trader)| Op::Cancel { market, trader }),
        3 => (0..ISOLATED, trader.clone(), -8_000i64..8_000)
            .prop_map(|(market, trader, amount)| Op::Move { market, trader, amount }),
        1 => (0..ISOLATED, trader.clone(), any::<bool>())
            .prop_map(|(market, trader, isolated)| Op::Mode { market, trader, isolated }),
        1 => (trader.clone(), 1u64..5_000)
            .prop_map(|(trader, amount)| Op::Withdraw { trader, amount }),
        3 => (market.clone(), trader.clone())
            .prop_map(|(market, trader)| Op::Liquidate { market, trader }),
        3 => (0..ISOLATED, trader.clone())
            .prop_map(|(market, trader)| Op::Cover { market, trader }),
        3 => (market.clone(), 40u64..180)
            .prop_map(|(market, ten)| Op::Mark { market, price: ten * 10 }),
        2 => (market, -20i64..20).prop_map(|(market, delta)| Op::Funding { market, delta }),
    ]
}

/// What one isolated bucket stores: its cash, its slot's generation, its slot (lots,
/// entry and funding index among them) and its bytes of the seat's sidecar row.
#[derive(Clone, Debug, PartialEq)]
struct Bucket {
    cash: i64,
    generation: u32,
    slot: Vec<u8>,
    held: PerpSlot,
    row: Vec<u8>,
}

fn bucket(rig: &Rig, seat: u32, market: usize) -> Option<Bucket> {
    let wide = rig.wide(seat);
    let at = wide.isolated_slot(market).unwrap()?;
    let row = seat as usize * SIDECAR_ROW_LEN + at * 24;
    Some(Bucket {
        cash: wide.bucket_cash(market).unwrap(),
        generation: wide.seat.generation(at),
        slot: bytemuck::bytes_of(&wide.seat.perp[at]).to_vec(),
        held: wide.seat.perp[at],
        row: rig.rows[row..row + 24].to_vec(),
    })
}

struct State {
    buckets: Vec<Vec<Option<Bucket>>>,
    collateral: Vec<i64>,
}

fn state(rig: &Rig) -> State {
    let seats = rig.w.seats.len() as u32;
    State {
        buckets: (0..seats)
            .map(|seat| {
                (0..MARKETS_USED)
                    .map(|market| {
                        rig.w.seats[seat as usize]
                            .is_open()
                            .then(|| bucket(rig, seat, market))
                            .flatten()
                    })
                    .collect()
            })
            .collect(),
        collateral: rig.w.seats.iter().map(|seat| seat.collateral).collect(),
    }
}

/// What one call names: the seat that signs it, the market it acts on, and the seats
/// whose money it may reach on that market.
struct Call {
    actor: u32,
    market: Option<usize>,
    others: Vec<u32>,
    /// The call settles the actor's funding on every position it holds.
    settles_actor: bool,
    /// The only call that may take money from the actor's collateral into a bucket or out
    /// of the exchange.
    spends_collateral: bool,
}

impl Call {
    fn names(&self, seat: u32, market: usize) -> bool {
        self.market == Some(market) && (seat == self.actor || self.others.contains(&seat))
    }
}

/// `before` with the funding of the market's index settled into its entry.
fn settled(before: &Bucket, index: i64) -> Bucket {
    let mut after = before.clone();
    let moved = index - after.held.funding_checkpoint;
    if after.held.base != 0 {
        after.held.quote -= after.held.base * moved;
        after.held.funding_checkpoint = index;
    }
    after.slot = bytemuck::bytes_of(&after.held).to_vec();
    after
}

#[derive(Default)]
struct Seen {
    isolated_liquidations: Cell<u32>,
    bucket_debts: Cell<u32>,
    isolated_closes: Cell<u32>,
    covers: Cell<u32>,
    most_buckets_held: Cell<u32>,
    settled_elsewhere: Cell<u32>,
}

fn bump(cell: &Cell<u32>) {
    cell.set(cell.get() + 1);
}

fn check(rig: &Rig, before: &State, call: &Call, seen: &Seen) -> Result<(), TestCaseError> {
    let after = state(rig);
    for seat in rig.open_seats() {
        let at = seat as usize;
        for market in 0..MARKETS_USED {
            let Some(was) = &before.buckets[at][market] else {
                continue;
            };
            if call.names(seat, market) {
                continue;
            }
            let now = after.buckets[at][market].as_ref();
            if now == Some(was) {
                continue;
            }
            let index = rig.w.markets[market].book.funding_index;
            prop_assert!(
                call.settles_actor && seat == call.actor,
                "seat {seat} market {market}: {was:?} became {now:?}"
            );
            prop_assert_eq!(
                now,
                Some(&settled(was, index)),
                "seat {} market {}: more than its own funding was settled",
                seat,
                market
            );
            bump(&seen.settled_elsewhere);
        }
        if seat == INSURANCE_SEAT || seat == FEE_SEAT {
            continue;
        }
        let (was, now) = (before.collateral[at], after.collateral[at]);
        if seat != call.actor && !call.others.contains(&seat) {
            prop_assert_eq!(was, now, "collateral of seat {} not named", seat);
        } else if call.market.is_some_and(|m| before.buckets[at][m].is_some())
            && !(seat == call.actor && call.spends_collateral)
        {
            // A market this seat holds in isolated margin charges the bucket, never
            // collateral; a cross market pays its losses and fees from collateral.
            prop_assert!(
                now >= was,
                "seat {seat}: collateral fell from {was} to {now} on an isolated market"
            );
        }
    }
    rig.check_money();
    Ok(())
}

struct Run {
    rig: Rig,
    traders: [u32; TRADERS],
    maker: u32,
    liquidator: u32,
}

impl Run {
    fn new(collateral: u64, insurance: u64, buckets: u64) -> Run {
        let markets: Vec<_> = (0..MARKETS_USED as u8).map(market_params).collect();
        let mut rig = Rig::new(10, 32, &markets);
        let maker = rig.funded(PLENTY);
        let liquidator = rig.funded(PLENTY);
        let traders = core::array::from_fn(|_| rig.funded(collateral));
        if insurance > 0 {
            rig.deposit(INSURANCE_SEAT, insurance);
        }
        for market in 0..MARKETS_USED {
            rig.set_mark(market, MARK);
        }
        for trader in traders {
            for market in 0..ISOLATED {
                rig.mode(trader, market, true).unwrap();
                rig.move_bucket(trader, market, buckets as i64).unwrap();
            }
        }
        Run {
            rig,
            traders,
            maker,
            liquidator,
        }
    }

    fn resting_seats(&self, market: usize) -> Vec<u32> {
        let state = &self.rig.w.markets[market];
        state
            .live(Side::Bid)
            .iter()
            .chain(state.live(Side::Ask))
            .map(|order| order.seat)
            .collect()
    }

    /// One engine call that acts for `actor` on `market`, checked.
    fn order(
        &mut self,
        market: usize,
        actor: u32,
        seen: &Seen,
        send: impl FnOnce(&mut Rig),
    ) -> Result<(), TestCaseError> {
        let before = state(&self.rig);
        let call = Call {
            actor,
            market: Some(market),
            others: self.resting_seats(market),
            settles_actor: true,
            spends_collateral: false,
        };
        let had_position = self.rig.wide(actor).slot(market).unwrap().base != 0;
        send(&mut self.rig);
        if had_position
            && before.buckets[actor as usize][market].is_some()
            && self.rig.wide(actor).slot(market).unwrap().base == 0
        {
            bump(&seen.isolated_closes);
        }
        check(&self.rig, &before, &call, seen)
    }

    /// `trader` crosses an order the maker rests at the mark; the maker's remainder is
    /// cancelled, each a call of its own.
    fn cross(
        &mut self,
        market: usize,
        actor: u32,
        buys: bool,
        lots: u64,
        closing: bool,
        seen: &Seen,
    ) -> Result<(), TestCaseError> {
        let mark = self.rig.w.markets[market].price.price;
        let maker = self.maker;
        let (mine, theirs) = if buys {
            (Side::Bid, Side::Ask)
        } else {
            (Side::Ask, Side::Bid)
        };
        self.order(market, maker, seen, |rig| {
            let _ = rig.place(market, maker, limit(theirs, mark, lots));
        })?;
        let mut taking = ioc(mine, mark, lots);
        if closing {
            taking = reduce_only(taking);
        }
        self.order(market, actor, seen, |rig| {
            let _ = rig.place(market, actor, taking);
        })?;
        let left: Vec<u64> = self.rig.w.markets[market]
            .resting(theirs)
            .iter()
            .filter(|order| order.seat == maker)
            .map(|order| order.sequence)
            .collect();
        for sequence in left {
            self.cancel(market, maker, sequence, seen)?;
        }
        Ok(())
    }

    fn cancel(
        &mut self,
        market: usize,
        seat: u32,
        sequence: u64,
        seen: &Seen,
    ) -> Result<(), TestCaseError> {
        let before = state(&self.rig);
        let call = Call {
            actor: seat,
            market: Some(market),
            others: Vec::new(),
            settles_actor: false,
            spends_collateral: false,
        };
        let _ = self.rig.cancel(market, seat, sequence);
        check(&self.rig, &before, &call, seen)
    }

    fn step(&mut self, op: &Op, seen: &Seen) -> Result<(), TestCaseError> {
        match *op {
            Op::Trade {
                market,
                trader,
                buys,
                lots,
            } => self.cross(market, self.traders[trader], buys, lots, false, seen),
            Op::Close { market, trader } => {
                let seat = self.traders[trader];
                let base = self.rig.wide(seat).slot(market).unwrap().base;
                if base == 0 {
                    return Ok(());
                }
                self.cross(market, seat, base < 0, base.unsigned_abs(), true, seen)
            }
            Op::Rest {
                market,
                trader,
                buys,
                lots,
            } => {
                let seat = self.traders[trader];
                let mark = self.rig.w.markets[market].price.price;
                let order = if buys {
                    post_only(Side::Bid, mark - 20, lots)
                } else {
                    post_only(Side::Ask, mark + 20, lots)
                };
                self.order(market, seat, seen, |rig| {
                    let _ = rig.place(market, seat, order);
                })
            }
            Op::Cancel { market, trader } => {
                let seat = self.traders[trader];
                let state = &self.rig.w.markets[market];
                let own = state
                    .live(Side::Bid)
                    .iter()
                    .chain(state.live(Side::Ask))
                    .find(|order| order.seat == seat)
                    .map(|order| order.sequence);
                match own {
                    Some(sequence) => self.cancel(market, seat, sequence, seen),
                    None => Ok(()),
                }
            }
            Op::Move {
                market,
                trader,
                amount,
            } => {
                let seat = self.traders[trader];
                let before = state(&self.rig);
                let call = Call {
                    actor: seat,
                    market: Some(market),
                    others: Vec::new(),
                    settles_actor: false,
                    spends_collateral: amount > 0,
                };
                let _ = self.rig.move_bucket(seat, market, amount);
                check(&self.rig, &before, &call, seen)
            }
            Op::Mode {
                market,
                trader,
                isolated,
            } => {
                let seat = self.traders[trader];
                let before = state(&self.rig);
                let call = Call {
                    actor: seat,
                    market: Some(market),
                    others: Vec::new(),
                    settles_actor: false,
                    // Back to cross, the bucket's cash joins collateral: only upwards.
                    spends_collateral: false,
                };
                let _ = self.rig.mode(seat, market, isolated);
                check(&self.rig, &before, &call, seen)
            }
            Op::Withdraw { trader, amount } => {
                let seat = self.traders[trader];
                let before = state(&self.rig);
                let call = Call {
                    actor: seat,
                    market: None,
                    others: Vec::new(),
                    settles_actor: true,
                    spends_collateral: true,
                };
                let _ = self.rig.withdraw(seat, amount);
                check(&self.rig, &before, &call, seen)
            }
            Op::Liquidate { market, trader } => {
                let seat = self.traders[trader];
                let liquidator = self.liquidator;
                // The mark gaps against whatever the trader holds, then the liquidation.
                let held = self.rig.wide(seat).slot(market).unwrap().base;
                let mark = self.rig.w.markets[market].price.price;
                let gapped = match held.signum() {
                    1 => mark * 6 / 10,
                    -1 => mark * 14 / 10,
                    _ => mark,
                };
                self.rig
                    .set_mark(market, (gapped / 10 * 10).clamp(400, 2_000));
                let before = state(&self.rig);
                let isolated = before.buckets[seat as usize][market].is_some();
                let call = Call {
                    actor: liquidator,
                    market: Some(market),
                    others: vec![seat],
                    settles_actor: true,
                    spends_collateral: true,
                };
                let outcome = self.rig.liquidate(market, liquidator, seat);
                let done = outcome.is_ok_and(|o| o.status == LiquidationStatus::Liquidated);
                if done && isolated {
                    bump(&seen.isolated_liquidations);
                    let at = seat as usize;
                    prop_assert!(
                        self.rig.w.seats[at].collateral >= before.collateral[at],
                        "an isolated liquidation took cross collateral"
                    );
                    if self.rig.wide(seat).bucket_cash(market).unwrap() < 0 {
                        bump(&seen.bucket_debts);
                    }
                }
                check(&self.rig, &before, &call, seen)
            }
            Op::Cover { market, trader } => {
                // The bucket in debt, when there is one, else the one drawn.
                let (market, trader) = (0..TRADERS)
                    .flat_map(|t| (0..ISOLATED).map(move |m| (m, t)))
                    .find(|(m, t)| self.rig.wide(self.traders[*t]).bucket_cash(*m).unwrap() < 0)
                    .unwrap_or((market, trader));
                let seat = self.traders[trader];
                self.rig.deposit(INSURANCE_SEAT, 2_000);
                let before = state(&self.rig);
                let call = Call {
                    actor: seat,
                    market: Some(market),
                    others: Vec::new(),
                    settles_actor: false,
                    spends_collateral: false,
                };
                // A cover pays every debt bucket of the seat out of the one market's record.
                let in_debt: Vec<usize> = (0..ISOLATED)
                    .filter(|m| self.rig.wide(seat).bucket_cash(*m).unwrap() < 0)
                    .collect();
                let paid = self.rig.cover(market, seat).unwrap_or(0);
                if paid > 0 {
                    bump(&seen.covers);
                }
                let mut reach = before;
                for other in in_debt.into_iter().filter(|m| *m != market && paid > 0) {
                    reach.buckets[seat as usize][other] = None;
                }
                check(&self.rig, &reach, &call, seen)
            }
            Op::Mark { market, price } => {
                self.rig.set_mark(market, price);
                Ok(())
            }
            Op::Funding { market, delta } => {
                self.rig.w.markets[market].book.funding_index += delta;
                Ok(())
            }
        }
    }

    fn buckets_held(&self) -> u32 {
        self.traders
            .iter()
            .map(|seat| {
                (0..ISOLATED)
                    .filter(|m| {
                        let wide = self.rig.wide(*seat);
                        wide.isolated_slot(*m).unwrap().is_some()
                            && wide.slot(*m).unwrap().base != 0
                    })
                    .count() as u32
            })
            .max()
            .unwrap_or(0)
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
        3_000u64..40_000,
        0u64..300,
        500u64..3_000,
        prop::collection::vec(op(), 1..60),
    );
    let seen = Seen::default();
    let outcome = runner.run(&strategy, |(collateral, insurance, buckets, ops)| {
        let buckets = buckets.min(collateral / 3);
        let mut run = Run::new(collateral, insurance, buckets);
        for op in &ops {
            run.step(op, &seen)?;
            let held = run.buckets_held();
            seen.most_buckets_held
                .set(seen.most_buckets_held.get().max(held));
        }
        Ok(())
    });
    if let Err(error) = outcome {
        panic!("{error}");
    }
    eprintln!(
        "seed {seed}: isolated liquidations {}, bucket debts {}, isolated closes {}, \
         covers {}, settled elsewhere {}",
        seen.isolated_liquidations.get(),
        seen.bucket_debts.get(),
        seen.isolated_closes.get(),
        seen.covers.get(),
        seen.settled_elsewhere.get()
    );
    assert_eq!(seen.most_buckets_held.get(), ISOLATED as u32);
    assert!(seen.isolated_liquidations.get() > 0);
    assert!(seen.bucket_debts.get() > 0);
    assert!(seen.isolated_closes.get() > 0);
    assert!(seen.covers.get() > 0);
}

#[test]
fn a_call_leaves_every_bucket_it_does_not_name_as_it_was_seed_41() {
    run(41);
}

#[test]
fn a_call_leaves_every_bucket_it_does_not_name_as_it_was_seed_42() {
    run(42);
}

#[test]
fn a_call_leaves_every_bucket_it_does_not_name_as_it_was_seed_43() {
    run(43);
}

#[test]
fn a_call_leaves_every_bucket_it_does_not_name_as_it_was_seed_44() {
    run(44);
}
