//! The parties and the clock of one run: a house maker quoting every market from one
//! shared budget, traders who open, close and rest orders at their own leverage, and a
//! keeper who liquidates, unwinds what it took over and covers flat debtors. Each scenario
//! is a script of price moves and trader moods over this.

use crate::exchange::{base_of, Exchange};
use crate::launch::{HOUSE_BUDGET, KEEPER_DEPOSIT, MARKETS, SHOW_CAP, USDC};
use crate::rng::Rng;
use crate::{Report, Scenario};
use noirwire_orderbook_engine::{NewOrder, OrderType, Side, ORACLE_HEALTHY, STATUS_REDUCE_ONLY};

/// A multiple of the funding interval, so every hourly step lands on a tick.
const START: i64 = 1_750_003_200;
const TRADERS: usize = 48;
const BOUND: f64 = 0.025;
const HOUSE_HALF_SPREAD_BPS: u64 = 10;
const REQUOTE_BPS: u64 = 5;
const TAKER_REACH_BPS: u64 = 100;
const KEEPER_REACH_BPS: u64 = 390;
const RESTING_TICKS: u64 = 10;
const LIQUIDATION_TRIES: usize = 4;

#[derive(Clone, Copy)]
enum Mood {
    Mixed,
    Crowd(Side),
    Hold(Side),
}

/// A trader holds a view on each of its markets, which it changes now and then, and
/// either follows a crowd or, as a contrarian, takes the other side of it.
struct Trader {
    seat: u32,
    markets: Vec<usize>,
    views: Vec<Side>,
    contrarian: bool,
    leverage_pct: u64,
    resting: Option<Resting>,
}

#[derive(Clone, Copy)]
struct Resting {
    market: usize,
    seq: u64,
    until: u64,
}

pub(crate) struct Sim {
    ex: Exchange,
    rng: Rng,
    traders: Vec<Trader>,
    house: u32,
    keeper: u32,
    quoted: Vec<Option<u64>>,
    tick: u64,
    house_low: i128,
}

impl Sim {
    pub(crate) fn new(seed: u64) -> Sim {
        let mut ex = Exchange::launch(START);
        let mut rng = Rng::new(seed);
        let house = ex.open_seat(HOUSE_BUDGET);
        ex.name_house(house);
        let keeper = ex.open_seat(KEEPER_DEPOSIT);
        let traders = (0..TRADERS)
            .map(|_| {
                let seat = ex.open_seat(rng.between(4, 25) * USDC);
                let wanted = rng.between(1, 4) as usize;
                let mut markets: Vec<usize> = Vec::with_capacity(wanted);
                while markets.len() < wanted {
                    let market = rng.below(MARKETS.len() as u64) as usize;
                    if !markets.contains(&market) {
                        markets.push(market);
                    }
                }
                let views = markets.iter().map(|_| random_side(&mut rng)).collect();
                Trader {
                    seat,
                    markets,
                    views,
                    contrarian: rng.chance(15),
                    leverage_pct: rng.between(350, 490),
                    resting: None,
                }
            })
            .collect();
        Sim {
            ex,
            rng,
            traders,
            house,
            keeper,
            quoted: vec![None; MARKETS.len()],
            tick: 0,
            house_low: i128::from(HOUSE_BUDGET),
        }
    }

    pub(crate) fn play(&mut self, scenario: Scenario) {
        match scenario {
            Scenario::Calm => {
                self.warm_up(Mood::Mixed);
                for _ in 0..672 {
                    self.step(3_600, Mood::Mixed, |market, mark, rng| {
                        walked(mark, calm(market, 3_600, rng))
                    });
                }
            }
            Scenario::TrendCrash => {
                self.warm_up(Mood::Mixed);
                let hit = self.most_held_long();
                let seconds = self.rng.between(60, 180);
                for _ in 0..seconds {
                    self.step(1, Mood::Mixed, move |market, mark, rng| {
                        if market == hit {
                            walked(mark, -BOUND)
                        } else {
                            walked(mark, calm(market, 1, rng))
                        }
                    });
                }
                self.settle_down();
            }
            Scenario::Gap => {
                self.warm_up(Mood::Mixed);
                let hit = self.most_held_long();
                let depth_pct = self.rng.between(25, 50);
                let before = self.ex.mark(hit);
                let low = before - before * depth_pct / 100;
                for _ in 0..2 {
                    self.step(1, Mood::Mixed, move |market, mark, rng| {
                        if market == hit {
                            low
                        } else {
                            walked(mark, calm(market, 1, rng))
                        }
                    });
                }
                for _ in 0..118 {
                    self.step(1, Mood::Mixed, move |market, mark, rng| {
                        if market == hit {
                            toward(mark, before)
                        } else {
                            walked(mark, calm(market, 1, rng))
                        }
                    });
                }
                for _ in 0..30 {
                    self.step(60, Mood::Mixed, |market, mark, rng| {
                        walked(mark, calm(market, 60, rng))
                    });
                }
            }
            Scenario::CorrelatedCrash => {
                self.warm_up(Mood::Mixed);
                let rates: Vec<f64> = (0..MARKETS.len())
                    .map(|_| BOUND * (0.5 + 0.5 * self.rng.unit()))
                    .collect();
                let seconds = self.rng.between(60, 120);
                for _ in 0..seconds {
                    let rates = rates.clone();
                    self.step(1, Mood::Mixed, move |market, mark, _| {
                        walked(mark, -rates[market])
                    });
                }
                self.settle_down();
            }
            Scenario::OneSidedCrowd => {
                self.warm_up(Mood::Crowd(Side::Bid));
                let seconds = self.rng.between(8, 16);
                for _ in 0..seconds {
                    self.step(1, Mood::Crowd(Side::Ask), |_, mark, _| walked(mark, -BOUND));
                }
                self.settle_down();
            }
            Scenario::FundingSqueeze => {
                self.warm_up(Mood::Crowd(Side::Bid));
                for _ in 0..72 {
                    self.step(3_600, Mood::Hold(Side::Bid), |_, mark, rng| {
                        walked(mark, -0.003 + 0.003 * rng.normal())
                    });
                }
                for _ in 0..10 {
                    self.step(60, Mood::Mixed, |market, mark, rng| {
                        walked(mark, calm(market, 60, rng))
                    });
                }
            }
            Scenario::HouseBudgetDrain => {
                self.warm_up(Mood::Mixed);
                for _ in 0..90 {
                    self.step(60, Mood::Crowd(Side::Bid), |market, mark, rng| {
                        walked(mark, 0.006 + calm(market, 60, rng))
                    });
                }
                for _ in 0..20 {
                    self.step(60, Mood::Mixed, |market, mark, rng| {
                        walked(mark, calm(market, 60, rng))
                    });
                }
            }
        }
    }

    pub(crate) fn report(mut self) -> Report {
        self.watch_house();
        let (left_below_maintenance, unliquidated_debt) = self.left_open();
        let tally = self.ex.tally.clone();
        Report {
            left_below_maintenance,
            unliquidated_debt,
            fills: tally.fills,
            liquidations: tally.liquidations,
            short_liquidations: tally.short_liquidations,
            house_takes: tally.house_takes,
            insurance_drawdown: tally.insurance_drawdown,
            insurance_end: self.ex.insurance(),
            house_low: i64::try_from(self.house_low).unwrap_or(i64::MIN),
            bad_debt: tally.not_paid_by_insurance,
            recorded_shortfall: self.ex.recorded_shortfall(),
            peak_funding_micro_bp: tally.peak_funding_micro_bp,
            invariant_failures: tally.failures,
            first_failure: tally.first_failure,
        }
    }

    /// The seats still holding a position below maintenance at the end, the house and the
    /// keeper among them, and what those below zero owe beyond their collateral.
    fn left_open(&mut self) -> (u64, u64) {
        let risks = self.ex.risks();
        let seats: Vec<u32> = [self.house, self.keeper]
            .into_iter()
            .chain(self.traders.iter().map(|trader| trader.seat))
            .collect();
        let mut below = 0;
        let mut owed = 0u128;
        for seat in seats {
            let Some(wide) = self.ex.wide(seat) else {
                continue;
            };
            if wide.is_flat() {
                continue;
            }
            if let (Ok(equity), Ok(maintenance)) =
                (wide.equity(&risks), wide.maintenance_margin(&risks))
            {
                if equity < maintenance {
                    below += 1;
                }
                if equity < 0 {
                    owed += equity.unsigned_abs();
                }
            }
        }
        (below, u64::try_from(owed).unwrap_or(u64::MAX))
    }

    /// An hour of quiet trading in `mood`, which ends on a funding step.
    fn warm_up(&mut self, mood: Mood) {
        for _ in 0..60 {
            self.step(60, mood, |market, mark, rng| {
                walked(mark, calm(market, 60, rng))
            });
        }
    }

    /// The market whose traders hold the most long notional.
    fn most_held_long(&mut self) -> usize {
        let seats: Vec<u32> = self.traders.iter().map(|trader| trader.seat).collect();
        let mut long = vec![0u128; MARKETS.len()];
        for seat in seats {
            for (market, held) in long.iter_mut().enumerate() {
                let base = self.ex.position(seat, market);
                *held += u128::from(base.max(0).unsigned_abs()) * u128::from(self.ex.mark(market));
            }
        }
        (0..MARKETS.len())
            .max_by_key(|market| long[*market])
            .unwrap_or(0)
    }

    fn settle_down(&mut self) {
        for _ in 0..120 {
            self.step(1, Mood::Mixed, |market, mark, rng| {
                walked(mark, calm(market, 1, rng))
            });
        }
        for _ in 0..20 {
            self.step(60, Mood::Mixed, |market, mark, rng| {
                walked(mark, calm(market, 60, rng))
            });
        }
    }

    /// One tick: every feed prints, every funding clock settles, the traders act with the
    /// house requoting what moved or filled before each of them, and the keeper works.
    fn step(
        &mut self,
        seconds: i64,
        mood: Mood,
        mut moves: impl FnMut(usize, u64, &mut Rng) -> u64,
    ) {
        self.ex.now += seconds;
        self.tick += 1;
        for market in 0..MARKETS.len() {
            let target = moves(market, self.ex.mark(market), &mut self.rng);
            let _ = self.ex.print(market, target.max(1));
        }
        for market in 0..MARKETS.len() {
            self.ex.settle_funding(market);
        }
        self.ex.check_now();
        self.watch_house();
        self.expire_resting();
        let acting = match mood {
            Mood::Hold(_) => 10,
            _ => 35,
        };
        for trader in 0..self.traders.len() {
            if self.rng.chance(acting) {
                self.requote();
                self.act(trader, mood);
            }
        }
        self.keep();
        self.requote();
        self.watch_house();
    }

    fn requote(&mut self) {
        for market in 0..MARKETS.len() {
            if self.needs_quote(market) {
                self.quote(market);
            }
        }
    }

    fn watch_house(&mut self) {
        let risks = self.ex.risks();
        if let Some(equity) = self.ex.wide(self.house).and_then(|w| w.equity(&risks).ok()) {
            self.house_low = self.house_low.min(equity);
        }
    }

    fn needs_quote(&self, market: usize) -> bool {
        match self.quoted[market] {
            None => true,
            Some(quoted) => {
                let mark = self.ex.mark(market);
                u128::from(mark.abs_diff(quoted)) * 10_000
                    > u128::from(quoted) * u128::from(REQUOTE_BPS)
            }
        }
    }

    /// The house's one shared order a side, at the mark less and plus its half spread,
    /// each of what the show cap and the room to its position cap allow.
    fn quote(&mut self, market: usize) {
        let mark = self.ex.mark(market);
        self.quoted[market] = Some(mark);
        let _ = self.ex.cancel_all(market, self.house);
        let params = self.ex.markets[market].params;
        let held = self.ex.position(self.house, market);
        let cap = i128::from(params.position_cap);
        let half = mark * HOUSE_HALF_SPREAD_BPS / 10_000;
        let bid = round_down(mark - half, params.tick);
        let ask = round_up(mark + half, params.tick);
        let rooms = [
            (Side::Bid, bid, cap - i128::from(held)),
            (Side::Ask, ask, cap + i128::from(held)),
        ];
        for (side, price, room) in rooms {
            if price == 0 {
                continue;
            }
            let shown = SHOW_CAP / price;
            let size = u64::try_from(room.clamp(0, i128::from(shown))).unwrap_or(0);
            if size == 0 || u128::from(size) * u128::from(price) < u128::from(params.min_notional) {
                continue;
            }
            let _ = self.ex.place_shared(
                market,
                self.house,
                order(side, OrderType::PostOnly, price, size),
            );
        }
    }

    fn act(&mut self, trader: usize, mood: Mood) {
        let choices = self.traders[trader].markets.len() as u64;
        let pick = self.rng.below(choices) as usize;
        let market = self.traders[trader].markets[pick];
        let roll = self.rng.below(100);
        let (open, close) = match mood {
            Mood::Mixed => (50, 15),
            Mood::Crowd(_) => (75, 5),
            Mood::Hold(_) => (60, 10),
        };
        let side = match mood {
            Mood::Mixed => {
                if self.rng.chance(5) {
                    let view = &mut self.traders[trader].views[pick];
                    *view = view.opposite();
                }
                self.traders[trader].views[pick]
            }
            Mood::Crowd(side) | Mood::Hold(side) if self.traders[trader].contrarian => {
                side.opposite()
            }
            Mood::Crowd(side) | Mood::Hold(side) => side,
        };
        if roll < open {
            self.open(trader, market, side, OrderType::ImmediateOrCancel);
        } else if roll < open + close {
            self.close(trader, market);
        } else if self.traders[trader].resting.is_none() {
            self.open(trader, market, side, OrderType::PostOnly);
        }
    }

    /// A trader adds up to its leverage on `market`: a taker order reaching a little past
    /// the mark, or a maker order resting a little inside it.
    fn open(&mut self, trader: usize, market: usize, side: Side, kind: OrderType) {
        let seat = self.traders[trader].seat;
        let risks = self.ex.risks();
        let Some(wide) = self.ex.wide(seat) else {
            return;
        };
        let (Ok(equity), Ok(initial)) = (wide.equity(&risks), wide.initial_margin(&risks)) else {
            return;
        };
        let held_notional: i128 = wide
            .positions()
            .map(|(id, slot)| i128::from(slot.base.unsigned_abs()) * i128::from(self.ex.mark(id)))
            .sum();
        let leverage = i128::from(self.traders[trader].leverage_pct);
        let wanted = equity * leverage / 100 - held_notional;
        let allowed = (equity - initial) * 5 * 98 / 100;
        let fraction = i128::from(self.rng.between(50, 100));
        let notional = wanted.min(allowed) * fraction / 100;
        let params = self.ex.markets[market].params;
        let mark = self.ex.mark(market);
        let held = base_of(&wide, market);
        let cap = i128::from(params.position_cap);
        let room = match side {
            Side::Bid => cap - i128::from(held),
            Side::Ask => cap + i128::from(held),
        };
        let lots = (notional / i128::from(mark)).min(room);
        let Ok(size) = u64::try_from(lots) else {
            return;
        };
        if size == 0 || u128::from(size) * u128::from(mark) < u128::from(params.min_notional) {
            return;
        }
        let price = match kind {
            OrderType::PostOnly => {
                let inside = self.rng.between(2, 30);
                reach(mark, side.opposite(), inside, params.tick)
            }
            _ => reach(mark, side, TAKER_REACH_BPS, params.tick),
        };
        if let Ok(outcome) = self.ex.place(market, seat, order(side, kind, price, size)) {
            self.note_fills(market);
            if let Some(seq) = outcome.resting_order_seq {
                self.traders[trader].resting = Some(Resting {
                    market,
                    seq,
                    until: self.tick + RESTING_TICKS,
                });
            }
        }
    }

    fn close(&mut self, trader: usize, market: usize) {
        let seat = self.traders[trader].seat;
        let held = self.ex.position(seat, market);
        if held == 0 {
            return;
        }
        let params = self.ex.markets[market].params;
        let mark = self.ex.mark(market);
        let whole = held.unsigned_abs();
        let part = whole * self.rng.between(50, 100) / 100;
        let small = u128::from(part) * u128::from(mark) < u128::from(params.min_notional);
        let size = if small || part == 0 { whole } else { part };
        let side = if held > 0 { Side::Ask } else { Side::Bid };
        let price = reach(mark, side, TAKER_REACH_BPS, params.tick);
        let mut closing = order(side, OrderType::ImmediateOrCancel, price, size);
        closing.reduce_only = true;
        if self.ex.place(market, seat, closing).is_ok() {
            self.note_fills(market);
        }
    }

    fn expire_resting(&mut self) {
        for trader in 0..self.traders.len() {
            let Some(resting) = self.traders[trader].resting else {
                continue;
            };
            if resting.until <= self.tick {
                let seat = self.traders[trader].seat;
                let _ = self.ex.cancel(resting.market, seat, resting.seq);
                self.traders[trader].resting = None;
            }
        }
    }

    /// A shared order ends at its first fill, so a house fill calls for a new quote.
    fn note_fills(&mut self, market: usize) {
        let house = self.house;
        if self
            .ex
            .last_fills()
            .iter()
            .any(|fill| fill.maker_seat == house || fill.taker_seat == house)
        {
            self.quoted[market] = None;
        }
    }

    /// The keeper: every seat below maintenance is liquidated leg by leg, what the keeper
    /// took over is sold back into the book, flat debtors are covered, and a market whose
    /// feed is healthy again is resumed when nothing is recorded.
    fn keep(&mut self) {
        let targets: Vec<u32> = std::iter::once(self.house)
            .chain(self.traders.iter().map(|trader| trader.seat))
            .collect();
        for target in targets {
            if !self.below_maintenance(target) {
                continue;
            }
            let legs: Vec<usize> = match self.ex.wide(target) {
                Some(wide) => wide
                    .positions()
                    .filter(|(_, slot)| slot.base != 0)
                    .map(|(market, _)| market)
                    .collect(),
                None => continue,
            };
            for market in legs {
                for _ in 0..LIQUIDATION_TRIES {
                    match self.ex.liquidate(market, self.keeper, target) {
                        Ok((outcome, loss)) if outcome.liquidated > 0 || loss.house_lots > 0 => {
                            if loss.house_lots > 0 || target == self.house {
                                self.quoted[market] = None;
                            }
                        }
                        _ => break,
                    }
                }
            }
        }
        self.unwind();
        self.cover();
        for market in 0..MARKETS.len() {
            let params = self.ex.markets[market].params;
            if params.status == STATUS_REDUCE_ONLY && params.oracle_health == ORACLE_HEALTHY {
                let _ = self.ex.resume(market);
            }
        }
    }

    fn below_maintenance(&mut self, seat: u32) -> bool {
        let risks = self.ex.risks();
        let Some(wide) = self.ex.wide(seat) else {
            return false;
        };
        if wide.is_flat() {
            return false;
        }
        match (wide.equity(&risks), wide.maintenance_margin(&risks)) {
            (Ok(equity), Ok(maintenance)) => equity < maintenance,
            _ => true,
        }
    }

    fn unwind(&mut self) {
        for market in 0..MARKETS.len() {
            let held = self.ex.position(self.keeper, market);
            if held == 0 {
                continue;
            }
            let params = self.ex.markets[market].params;
            let side = if held > 0 { Side::Ask } else { Side::Bid };
            let price = reach(self.ex.mark(market), side, KEEPER_REACH_BPS, params.tick);
            let mut closing = order(
                side,
                OrderType::ImmediateOrCancel,
                price,
                held.unsigned_abs(),
            );
            closing.reduce_only = true;
            if self.ex.place(market, self.keeper, closing).is_ok() {
                self.note_fills(market);
            }
        }
    }

    fn cover(&mut self) {
        let debtors: Vec<u32> = std::iter::once(self.house)
            .chain(std::iter::once(self.keeper))
            .chain(self.traders.iter().map(|trader| trader.seat))
            .collect();
        for seat in debtors {
            let Some(wide) = self.ex.wide(seat) else {
                continue;
            };
            if !wide.is_flat() || wide.seat.collateral >= 0 {
                continue;
            }
            for market in 0..MARKETS.len() {
                if self.ex.markets[market].params.uncovered_shortfall > 0 {
                    let _ = self.ex.cover(market, seat);
                }
            }
        }
    }
}

fn random_side(rng: &mut Rng) -> Side {
    if rng.chance(50) {
        Side::Bid
    } else {
        Side::Ask
    }
}

fn order(side: Side, order_type: OrderType, price: u64, size: u64) -> NewOrder {
    NewOrder {
        side,
        order_type,
        price,
        size,
        secret: [0; 16],
        reduce_only: false,
        expiry: 0,
    }
}

/// A price `bps` past the mark on the side a `side` order crosses toward: above it for a
/// bid, below it for an ask, on the tick that stays inside.
fn reach(mark: u64, side: Side, bps: u64, tick: u64) -> u64 {
    let distance = mark * bps / 10_000;
    match side {
        Side::Bid => round_down(mark + distance, tick),
        Side::Ask => round_up(mark.saturating_sub(distance), tick).max(tick),
    }
}

fn round_down(price: u64, tick: u64) -> u64 {
    price / tick * tick
}

fn round_up(price: u64, tick: u64) -> u64 {
    price.div_ceil(tick) * tick
}

/// The mark moved by `fraction`, never past the price bound, rounded toward the mark.
fn walked(mark: u64, fraction: f64) -> u64 {
    let ppm = (fraction * 1e6).round().clamp(-BOUND * 1e6, BOUND * 1e6) as i64;
    let step = (u128::from(mark) * u128::from(ppm.unsigned_abs()) / 1_000_000) as u64;
    if ppm < 0 {
        mark - step
    } else {
        mark + step
    }
}

/// One step at the bound toward `target`, stopping on it.
fn toward(mark: u64, target: u64) -> u64 {
    if target > mark {
        walked(mark, BOUND).min(target)
    } else {
        walked(mark, -BOUND).max(target)
    }
}

/// Each launch market's standard deviation of a day's move in ordinary trading, in the
/// order of `MARKETS`: SOL, BTC, ETH, HYPE, NVDA, TSLA, AAPL, GME, SPYx, XAU, XAG.
const DAILY_VOLATILITY: [f64; 11] = [
    0.050, 0.030, 0.040, 0.070, 0.030, 0.040, 0.018, 0.060, 0.011, 0.012, 0.020,
];

/// A quiet market's move over `seconds`, at its daily volatility.
fn calm(market: usize, seconds: i64, rng: &mut Rng) -> f64 {
    DAILY_VOLATILITY[market] * (seconds as f64 / 86_400.0).sqrt() * rng.normal()
}
