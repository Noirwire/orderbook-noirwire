//! Random runs over eleven perp markets on which the house seat quotes shared-budget
//! orders (`docs/next-layout/02-money-margin-and-liquidation.md`, 6): the house has one
//! budget, its cross equity, for every market at once. After every fill of a shared order
//! the house's initial requirement across all the markets it holds stays within that
//! equity, and a fill that would break it is clipped to the largest size that keeps it, or
//! the order is released with no fill. It is never booked.
//!
//! The requirement is worked out here a second time, from the seat's slots, the marks and
//! the funding indices, and each fill of the house is replayed in the order the taker's
//! walk reached it.

mod common;
mod pooled_rig;

use common::rig::risks_of;
use common::*;
use noirwire_orderbook_engine::*;
use pooled_rig::Rig;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::cell::Cell;

const MARKETS_USED: usize = 11;
const USERS: usize = 3;
const PLENTY: u64 = 1 << 40;
const TICK: u64 = 10;
const LOWEST_MARK: u64 = 500;
const HIGHEST_MARK: u64 = 2_000;
const BPS: i128 = 10_000;

/// A perp of the run: the margin of each market differs, so where the budget goes matters.
fn market_params(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.im_bps = 1_000 + 200 * u16::from(id);
    params.mm_bps = 500;
    params.max_open_orders = 8;
    params
}

#[derive(Clone, Debug)]
enum Op {
    /// The house rests a shared quote `ticks` behind the mark.
    Quote {
        market: usize,
        bid: bool,
        ticks: u64,
        lots: u64,
    },
    /// The resting user rests a plain order `ticks` behind the mark, so a taker's walk
    /// meets other makers between the house's quotes.
    Rest {
        market: usize,
        bid: bool,
        ticks: u64,
        lots: u64,
    },
    /// A user takes with an order `reach` ticks through the mark.
    Take {
        market: usize,
        user: usize,
        buys: bool,
        reach: u64,
        lots: u64,
    },
    Mark {
        market: usize,
        up: bool,
        ticks: u64,
    },
    /// The funding index of a market moves, so the house owes or is owed funding it has not
    /// paid yet on the markets it holds.
    Funding {
        market: usize,
        step: i64,
    },
    Wait {
        seconds: i64,
    },
    Refresh {
        market: usize,
    },
    Withdraw {
        amount: u64,
    },
    Deposit {
        amount: u64,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let market = 0..MARKETS_USED;
    prop_oneof![
        8 => (market.clone(), any::<bool>(), 0u64..3, 1u64..150)
            .prop_map(|(market, bid, ticks, lots)| Op::Quote { market, bid, ticks, lots }),
        2 => (market.clone(), any::<bool>(), 0u64..3, 1u64..100)
            .prop_map(|(market, bid, ticks, lots)| Op::Rest { market, bid, ticks, lots }),
        6 => (market.clone(), 0..USERS, any::<bool>(), 0u64..5, 1u64..400).prop_map(
            |(market, user, buys, reach, lots)| Op::Take { market, user, buys, reach, lots }
        ),
        2 => (market.clone(), any::<bool>(), 1u64..16)
            .prop_map(|(market, up, ticks)| Op::Mark { market, up, ticks }),
        1 => (market.clone(), -4i64..5)
            .prop_map(|(market, step)| Op::Funding { market, step }),
        1 => (1i64..90).prop_map(|seconds| Op::Wait { seconds }),
        2 => market.prop_map(|market| Op::Refresh { market }),
        1 => (1u64..40_000).prop_map(|amount| Op::Withdraw { amount }),
        1 => (1u64..40_000).prop_map(|amount| Op::Deposit { amount }),
    ]
}

#[derive(Default)]
struct Seen {
    house_fills: Cell<u32>,
    clipped: Cell<u32>,
    released_for_budget: Cell<u32>,
    calls_with_two_house_fills: Cell<u32>,
    fills_on_an_underwater_house: Cell<u32>,
    most_markets_held: Cell<u32>,
    markets_filled: Cell<u64>,
}

fn bump(cell: &Cell<u32>) {
    cell.set(cell.get() + 1);
}

/// One market as the budget reads it.
#[derive(Clone, Copy)]
struct Priced {
    mark: i128,
    index: i128,
    im_bps: i128,
    fresh: bool,
}

/// One slot of the house: its position, its quote and funding checkpoint, and its locked
/// open lots, which a shared order never adds to.
#[derive(Clone, Copy, Debug)]
struct Leg {
    market: usize,
    base: i128,
    quote: i128,
    checkpoint: i128,
    bids: i128,
    asks: i128,
}

/// The house's cross account: collateral and every slot, inline and in the pool.
#[derive(Clone, Debug)]
struct Budget {
    collateral: i128,
    legs: Vec<Leg>,
}

impl Budget {
    fn of(wide: &Wide) -> Budget {
        let legs = wide
            .positions()
            .map(|(market, slot)| Leg {
                market,
                base: i128::from(slot.base),
                quote: i128::from(slot.quote),
                checkpoint: i128::from(slot.funding_checkpoint),
                bids: i128::from(slot.open_bid_lots),
                asks: i128::from(slot.open_ask_lots),
            })
            .collect();
        Budget {
            collateral: i128::from(wide.seat.collateral),
            legs,
        }
    }

    /// Collateral plus each position at its mark with the funding it has not paid yet.
    fn equity(&self, priced: &[Priced]) -> i128 {
        self.collateral
            + self
                .legs
                .iter()
                .map(|leg| {
                    let at = priced[leg.market];
                    leg.base * at.mark + leg.quote - leg.base * (at.index - leg.checkpoint)
                })
                .sum::<i128>()
    }

    /// The initial requirement of every market times 10,000: the worst-case size, the
    /// position with its locked open lots on either side, at the mark.
    fn required_times_bps(&self, priced: &[Priced]) -> i128 {
        self.legs
            .iter()
            .map(|leg| {
                let at = priced[leg.market];
                let worst = (leg.base + leg.bids).max(leg.asks - leg.base).max(0);
                worst * at.mark * at.im_bps
            })
            .sum()
    }

    fn within(&self, priced: &[Priced]) -> bool {
        self.equity(priced) * BPS >= self.required_times_bps(priced)
    }

    fn locked_lots(&self) -> i128 {
        self.legs.iter().map(|leg| leg.bids + leg.asks).sum()
    }

    fn markets_held(&self) -> u32 {
        self.legs.iter().filter(|leg| leg.base != 0).count() as u32
    }

    /// Every market the house holds a position on has a fresh mark.
    fn fresh(&self, priced: &[Priced]) -> bool {
        self.legs
            .iter()
            .all(|leg| leg.base == 0 || priced[leg.market].fresh)
    }

    /// The house after its order on `market` fills `lots` at `price`: the funding it owes on
    /// that market is paid into the quote first, then the lots move.
    fn after_fill(
        &self,
        priced: &[Priced],
        market: usize,
        buys: bool,
        price: u64,
        lots: u64,
    ) -> Budget {
        let mut next = self.clone();
        let at = priced[market];
        let leg = match next.legs.iter().position(|leg| leg.market == market) {
            Some(found) => &mut next.legs[found],
            None => {
                next.legs.push(Leg {
                    market,
                    base: 0,
                    quote: 0,
                    checkpoint: at.index,
                    bids: 0,
                    asks: 0,
                });
                next.legs.last_mut().unwrap()
            }
        };
        leg.quote -= leg.base * (at.index - leg.checkpoint);
        leg.checkpoint = at.index;
        let moved = if buys {
            i128::from(lots)
        } else {
            -i128::from(lots)
        };
        leg.base += moved;
        leg.quote -= moved * i128::from(price);
        next
    }

    /// The largest fill from 1 to `want` lots after which the house is still within its
    /// budget, 0 when there is none.
    fn largest_fill(
        &self,
        priced: &[Priced],
        market: usize,
        buys: bool,
        price: u64,
        want: u64,
    ) -> u64 {
        (1..=want)
            .rev()
            .find(|lots| {
                self.after_fill(priced, market, buys, price, *lots)
                    .within(priced)
            })
            .unwrap_or(0)
    }
}

struct Run<'a> {
    rig: Rig,
    house: u32,
    resting_user: u32,
    users: [u32; USERS],
    seen: &'a Seen,
}

impl<'a> Run<'a> {
    fn new(budget: u64, seen: &'a Seen) -> Run<'a> {
        let markets: Vec<_> = (0..MARKETS_USED as u8).map(market_params).collect();
        let mut rig = Rig::new(12, 16, &markets);
        let house = rig.funded(budget);
        let resting_user = rig.funded(PLENTY);
        let users = core::array::from_fn(|_| rig.funded(PLENTY));
        Run {
            rig,
            house,
            resting_user,
            users,
            seen,
        }
    }

    fn mark(&self, market: usize) -> u64 {
        self.rig.w.markets[market].price.price
    }

    fn priced(&self) -> Vec<Priced> {
        let now = self.rig.w.now;
        risks_of(&self.rig.w)
            .iter()
            .map(|risk| Priced {
                mark: i128::from(risk.mark),
                index: i128::from(risk.funding_index),
                im_bps: i128::from(risk.im_bps),
                fresh: risk.is_fresh(now),
            })
            .collect()
    }

    fn budget(&self) -> Budget {
        Budget::of(&self.rig.wide(self.house))
    }

    fn house_resting(&self) -> usize {
        self.rig
            .w
            .markets
            .iter()
            .flat_map(|m| m.live(Side::Bid).iter().chain(m.live(Side::Ask)))
            .filter(|order| order.seat == self.house)
            .count()
    }

    fn house_order_count(&self) -> usize {
        let wide = self.rig.wide(self.house);
        (0..MARKETS_USED)
            .map(|market| usize::from(wide.open_order_count(market).unwrap()))
            .sum()
    }

    fn behind_mark(&self, market: usize, bid: bool, ticks: u64) -> (Side, u64) {
        let mark = self.mark(market);
        if bid {
            (Side::Bid, mark - TICK * ticks)
        } else {
            (Side::Ask, mark + TICK * ticks)
        }
    }

    /// A user takes on `market`, and every fill and every release of a house quote the walk
    /// reached is checked against the budget as it stood at that point of the walk.
    fn take(
        &mut self,
        market: usize,
        user: usize,
        buys: bool,
        reach: u64,
        lots: u64,
    ) -> Result<(), TestCaseError> {
        let taker = self.users[user];
        let mark = self.mark(market);
        let (side, price) = if buys {
            (Side::Bid, mark + TICK * reach)
        } else {
            (Side::Ask, mark - TICK * reach)
        };
        let makers_side = side.opposite();
        let walked = self.rig.w.markets[market].resting(makers_side);
        let band = self.rig.w.markets[market].params.band_bps;
        let priced = self.priced();
        let mut budget = self.budget();
        let Ok(outcome) = self.rig.place(market, taker, ioc(side, price, lots)) else {
            return Ok(());
        };
        let fills = self.rig.w.fills.as_slice().to_vec();
        let after = &self.rig.w.markets[market];
        let still_resting = |sequence: u64| {
            after
                .live(makers_side)
                .iter()
                .any(|o| o.sequence == sequence)
        };
        let house_buys = makers_side == Side::Bid;
        let mut remaining = lots;
        let mut next_fill = 0;
        let mut house_fills = 0;
        for maker in &walked {
            if remaining == 0 {
                break;
            }
            let house_quote = maker.seat == self.house;
            let filled = fills
                .get(next_fill)
                .filter(|fill| fill.maker_sequence == maker.sequence);
            if let Some(fill) = filled {
                next_fill += 1;
                if house_quote {
                    prop_assert!(maker.is_shared());
                    prop_assert!(budget.fresh(&priced), "a shared fill on a stale mark");
                    let want = remaining.min(maker.remaining);
                    let largest =
                        budget.largest_fill(&priced, market, house_buys, maker.price, want);
                    prop_assert_eq!(
                        fill.size,
                        largest,
                        "the fill of a shared quote is not the budget's"
                    );
                    prop_assert!(
                        !still_resting(maker.sequence),
                        "a shared quote rests on after its fill"
                    );
                    if !budget.within(&priced) {
                        bump(&self.seen.fills_on_an_underwater_house);
                    }
                    budget = budget.after_fill(&priced, market, house_buys, maker.price, fill.size);
                    prop_assert!(
                        budget.within(&priced),
                        "a fill took the house past its budget"
                    );
                    if fill.size < want {
                        let one_more =
                            budget.after_fill(&priced, market, house_buys, maker.price, 1);
                        prop_assert!(
                            !one_more.within(&priced),
                            "a clip left budget for one more lot"
                        );
                        bump(&self.seen.clipped);
                    }
                    house_fills += 1;
                    bump(&self.seen.house_fills);
                    let filled_markets = self.seen.markets_filled.get() | 1 << market;
                    self.seen.markets_filled.set(filled_markets);
                }
                remaining -= fill.size;
                continue;
            }
            if !house_quote || still_resting(maker.sequence) {
                continue;
            }
            let outside_band = crossing_band_breached(makers_side, maker.price, mark, band);
            let want = remaining.min(maker.remaining);
            let nothing_fits =
                budget.largest_fill(&priced, market, house_buys, maker.price, want) == 0;
            prop_assert!(
                outside_band || !budget.fresh(&priced) || nothing_fits,
                "a shared quote the budget could fill was released with no fill"
            );
            if nothing_fits && !outside_band && budget.fresh(&priced) {
                bump(&self.seen.released_for_budget);
            }
        }
        prop_assert_eq!(next_fill, fills.len(), "a fill outside the walk");
        prop_assert_eq!(
            fills.iter().map(|fill| fill.size).sum::<u64>(),
            outcome.filled
        );
        if house_fills >= 2 {
            bump(&self.seen.calls_with_two_house_fills);
        }
        if house_fills > 0 {
            let actual = self.budget();
            prop_assert_eq!(actual.equity(&priced), budget.equity(&priced));
            for leg in &actual.legs {
                let replayed = budget
                    .legs
                    .iter()
                    .find(|l| l.market == leg.market)
                    .map_or(0, |l| l.base);
                prop_assert_eq!(leg.base, replayed, "market {}", leg.market);
            }
            prop_assert!(actual.within(&priced));
            let risks = risks_of(&self.rig.w);
            let wide = self.rig.wide(self.house);
            prop_assert!(wide.initial_margin(&risks).unwrap() <= wide.equity(&risks).unwrap());
        }
        Ok(())
    }

    fn step(&mut self, op: &Op) -> Result<(), TestCaseError> {
        match *op {
            Op::Quote {
                market,
                bid,
                ticks,
                lots,
            } => {
                let (side, price) = self.behind_mark(market, bid, ticks);
                let house = self.house;
                let _ = self
                    .rig
                    .place_shared(market, house, post_only(side, price, lots));
            }
            Op::Rest {
                market,
                bid,
                ticks,
                lots,
            } => {
                let (side, price) = self.behind_mark(market, bid, ticks);
                let seat = self.resting_user;
                let _ = self.rig.place(market, seat, limit(side, price, lots));
            }
            Op::Take {
                market,
                user,
                buys,
                reach,
                lots,
            } => self.take(market, user, buys, reach, lots)?,
            Op::Mark { market, up, ticks } => {
                let mark = self.mark(market);
                let moved = if up {
                    (mark + TICK * ticks).min(HIGHEST_MARK)
                } else {
                    (mark - TICK * ticks).max(LOWEST_MARK)
                };
                self.rig.set_mark(market, moved);
            }
            Op::Funding { market, step } => self.rig.w.markets[market].book.funding_index += step,
            Op::Wait { seconds } => self.rig.w.now += seconds,
            Op::Refresh { market } => {
                let mark = self.mark(market);
                self.rig.set_mark(market, mark);
            }
            Op::Withdraw { amount } => {
                let house = self.house;
                let _ = self.rig.withdraw(house, amount);
            }
            Op::Deposit { amount } => {
                let house = self.house;
                self.rig.deposit(house, amount);
            }
        }
        let budget = self.budget();
        prop_assert_eq!(budget.locked_lots(), 0, "a shared quote locked lots");
        prop_assert_eq!(self.house_order_count(), self.house_resting());
        let held = self.seen.most_markets_held.get().max(budget.markets_held());
        self.seen.most_markets_held.set(held);
        Ok(())
    }
}

/// RULES 3.3, the crossing band as matching meets a resting order: a bid more than
/// `band_bps` above the mark, or an ask more than `band_bps` below it.
fn crossing_band_breached(side: Side, price: u64, mark: u64, band_bps: u16) -> bool {
    let crossing = match side {
        Side::Bid => price > mark,
        Side::Ask => price < mark,
    };
    crossing && u128::from(price.abs_diff(mark)) * 10_000 > u128::from(mark) * u128::from(band_bps)
}

fn run(seed: u8) {
    let config = Config {
        cases: 512,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]);
    let mut runner = TestRunner::new_with_rng(config, rng);
    let strategy = (5_000u64..400_000, prop::collection::vec(op(), 20..160));
    let seen = Seen::default();
    let outcome = runner.run(&strategy, |(budget, ops)| {
        let mut run = Run::new(budget, &seen);
        for op in &ops {
            run.step(op)?;
        }
        Ok(())
    });
    if let Err(error) = outcome {
        panic!("{error}");
    }
    eprintln!(
        "seed {seed}: house fills {}, clipped {}, released for the budget {}, calls with two \
         house fills {}, fills on an underwater house {}, most markets held {}, markets filled \
         {:#x}",
        seen.house_fills.get(),
        seen.clipped.get(),
        seen.released_for_budget.get(),
        seen.calls_with_two_house_fills.get(),
        seen.fills_on_an_underwater_house.get(),
        seen.most_markets_held.get(),
        seen.markets_filled.get()
    );
    assert!(seen.house_fills.get() > 0);
    assert!(seen.clipped.get() > 0);
    assert!(seen.released_for_budget.get() > 0);
    assert!(seen.calls_with_two_house_fills.get() > 0);
    assert!(seen.most_markets_held.get() > SEAT_SLOTS as u32);
    assert_eq!(seen.markets_filled.get(), (1 << MARKETS_USED) - 1);
}

/// The run's eleven markets with a house holding `budget` and one user who takes.
fn house_and_taker(budget: u64) -> (Rig, u32, u32) {
    let markets: Vec<_> = (0..MARKETS_USED as u8).map(market_params).collect();
    let mut rig = Rig::new(12, 16, &markets);
    let house = rig.funded(budget);
    let taker = rig.funded(PLENTY);
    (rig, house, taker)
}

/// The house quotes a shared bid of `lots` at the mark on `market` and `taker` sells into
/// it; what the house bought.
fn sold_to_house(rig: &mut Rig, market: usize, house: u32, taker: u32, lots: u64) -> u64 {
    rig.place_shared(market, house, post_only(Side::Bid, MARK, lots))
        .unwrap();
    rig.place(market, taker, ioc(Side::Ask, MARK, lots))
        .unwrap()
        .filled
}

fn house_quotes_on(rig: &Rig, house: u32, market: usize) -> usize {
    let state = &rig.w.markets[market];
    state
        .live(Side::Bid)
        .iter()
        .chain(state.live(Side::Ask))
        .filter(|order| order.seat == house)
        .count()
}

/// A house of 30,000 holding one lot on each of markets 1 to 4, so its next markets go to
/// the pool: 600 of initial requirement.
fn house_on_four_markets() -> (Rig, u32, u32) {
    let (mut rig, house, taker) = house_and_taker(30_000);
    for market in 1..=4 {
        assert_eq!(sold_to_house(&mut rig, market, house, taker, 1), 1);
    }
    (rig, house, taker)
}

/// Market 9 asks 28% initial margin, 280 a lot at the mark of 1,000. Alone, the house's
/// 29,400 left covers the whole quote of 100 lots. After 100 lots on market 0 (10%, 10,000)
/// only 19,400 is left, so the same quote fills 69 lots, 19,320, and its rest is cancelled:
/// a 70th lot would take the requirement to 30,200 against an equity of 30,000.
#[test]
fn a_quote_on_a_pooled_market_fills_only_what_the_house_s_other_markets_left_of_its_budget() {
    let (mut alone, house, taker) = house_on_four_markets();
    assert_eq!(sold_to_house(&mut alone, 9, house, taker, 100), 100);

    let (mut rig, house, taker) = house_on_four_markets();
    assert_eq!(sold_to_house(&mut rig, 0, house, taker, 100), 100);
    assert_eq!(sold_to_house(&mut rig, 9, house, taker, 100), 69);
    assert_eq!(
        house_quotes_on(&rig, house, 9),
        0,
        "the clipped quote's rest is cancelled"
    );
    let wide = rig.wide(house);
    assert!(wide.holds_slot(9).unwrap() && wide.seat.slot_index(9).is_none());
    let risks = risks_of(&rig.w);
    assert_eq!(wide.equity(&risks), Ok(30_000));
    assert_eq!(wide.initial_margin(&risks), Ok(29_920));
}

/// The house holds 50 lots on market 10 (30% margin) bought at 1,000 with 16,000: 15,000
/// of requirement. The mark falls to 960, so its equity is 14,000 against 14,400. A taker
/// selling into its bid on market 0 would add to the requirement, so that quote is released
/// with no fill. A taker buying 20 lots of its ask at 1,000 lowers the requirement to 8,640
/// and gains 800, so that fill goes through and the house is back within its budget.
#[test]
fn an_underwater_house_fills_no_quote_that_adds_risk_and_fills_one_that_brings_it_back() {
    let (mut rig, house, taker) = house_and_taker(16_000);
    assert_eq!(sold_to_house(&mut rig, 10, house, taker, 50), 50);
    rig.place_shared(10, house, post_only(Side::Ask, MARK, 50))
        .unwrap();
    rig.place_shared(0, house, post_only(Side::Bid, MARK, 10))
        .unwrap();
    rig.set_mark(10, 960);
    let risks = risks_of(&rig.w);
    let wide = rig.wide(house);
    assert_eq!(wide.equity(&risks), Ok(14_000));
    assert_eq!(wide.initial_margin(&risks), Ok(14_400));

    let sold = rig.place(0, taker, ioc(Side::Ask, MARK, 10)).unwrap();
    assert_eq!(sold.filled, 0);
    assert_eq!(house_quotes_on(&rig, house, 0), 0);
    assert_eq!(rig.wide(house).slot(0).unwrap().base, 0);

    let bought = rig.place(10, taker, ioc(Side::Bid, MARK, 20)).unwrap();
    assert_eq!(bought.filled, 20);
    let risks = risks_of(&rig.w);
    let wide = rig.wide(house);
    assert_eq!(wide.slot(10).unwrap().base, 30);
    assert_eq!(wide.equity(&risks), Ok(14_800));
    assert_eq!(wide.initial_margin(&risks), Ok(8_640));
}

#[test]
fn the_house_never_fills_past_its_one_budget_across_eleven_markets_seed_41() {
    run(41);
}

#[test]
fn the_house_never_fills_past_its_one_budget_across_eleven_markets_seed_42() {
    run(42);
}

#[test]
fn the_house_never_fills_past_its_one_budget_across_eleven_markets_seed_43() {
    run(43);
}

#[test]
fn the_house_never_fills_past_its_one_budget_across_eleven_markets_seed_44() {
    run(44);
}
