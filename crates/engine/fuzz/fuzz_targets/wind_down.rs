//! Decodes the input into three perp markets, one of them the market whose feed falls
//! silent, an insurance seat the input funds, a maker, a keeper, and six traders, two to
//! six of them with positions on every market, some held in isolated margin with cash in
//! their buckets, and perhaps resting orders, and perhaps one of them already in debt, its
//! positions on the live markets taken over at a crashed mark; then a list of steps: a
//! trade, a resting order, a new mark on a live market (once in a while on the silent one,
//! which wakes it), time passing with the silent market and every wound-down one
//! publishing nothing, a start of a wind-down by the admin or by anyone with the feed, the
//! wait and the price the input picks, the settlement of any seat on any market under any
//! room, in any order and as often as the input likes, a liquidation, and a move of
//! margin. At the end every seat is settled on every wound-down market
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.9).
//!
//! Checked after every step: money is conserved to the atom, each position on a wound-down
//! market valued at its settlement price, and the engine's own count of what a wind-down
//! keeps agrees; every market is as long as it is short, a wound-down one counting the
//! short lots it has not settled; each call moved money only as its row of the money-class
//! table allows; and a wound-down market's funding index and carry never move again, its
//! health is settling exactly while it holds a lot, and it stays paused.
//!
//! A start is refused, changing nothing, exactly when an independent reading of the feed,
//! the wait and the price says so, with the reason it gives: a market that is not a live
//! perp; a feed that has not been silent for the wait (twice it for anyone but the admin),
//! whose source never gave the market an observation, whose session is closed, with no
//! wait at all, or whose mark is still fresh; a price that is zero, past the largest,
//! outside the market's move band of its mark, or, from anyone but the admin, not the mark.
//! A start pauses the market, records the price and the open interest as the short lots to
//! settle, and is settling while it holds a lot.
//!
//! A settlement on a market that is not wound down is refused, changing nothing; one of a
//! seat that is not open or holds nothing there succeeds and changes nothing. Any other
//! closes exactly the seat's position and releases exactly its orders there; its debt, the
//! close's value below zero in the cross account (when the account is flat) or in the
//! bucket, is paid by the insurance seat up to its room (of a cross account only what this
//! close lost), then by the fee seat, each from what it holds, and the rest is recorded,
//! moving the debt epoch; the seat gains exactly what they paid, they lose it, and the open
//! interest and the short lots fall by the lots closed. Once every seat is settled the
//! market holds no lot and no order and is healthy again. Orders and liquidations on a
//! wound-down market are refused, changing nothing.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

const HOLDERS: usize = 6;
const STEPS: usize = 48;

struct Desk {
    w: World,
    maker: u32,
    keeper: u32,
    holders: Vec<u32>,
    /// The market whose feed falls silent.
    dead: usize,
    /// Each wound-down market's funding index and carry as its wind-down started.
    frozen: Vec<Option<(i64, i32)>>,
}

impl Desk {
    fn trader(&self, input: &mut Input) -> u32 {
        self.holders[usize::from(input.byte()) % HOLDERS]
    }

    /// Any seat of the ledger: a trader mostly, sometimes the maker, the keeper, a reserved
    /// seat or one never opened.
    fn any_seat(&self, input: &mut Input) -> u32 {
        match input.byte() % 8 {
            0 => input.within(0, self.w.seats.len() as u64 - 1) as u32,
            1 => self.maker,
            _ => self.trader(input),
        }
    }
}

fn wound(w: &World, market: usize) -> bool {
    w.markets[market].wind_down.price != 0
}

/// The positions a trader may start with on a market, as two bits of its byte pick them.
const STARTING_LOTS: [i64; 4] = [-9, 0, 4, 10];

/// The world, read from few bytes so that short inputs reach the steps: one byte for the
/// silent market, the count of traders that start with positions and the insurance seat's
/// funding, one each for the penalty and the insurance seat's share of it; then two bytes a
/// trader, one for its collateral and whether it holds a market in isolated margin and
/// rests an order, one for its position on each market; and one for the mark the silent
/// market last publishes, mostly far from where the positions opened, so that settling
/// at it leaves debts.
fn stage(input: &mut Input) -> Desk {
    let first = input.byte();
    let dead = usize::from(first) % USED;
    let positioned = 2 + usize::from(first / 4) % (HOLDERS - 1);
    let penalty = u16::from(input.byte()) % 191;
    let share = u16::from(input.byte()) % 101 * 100;
    let markets = (0..USED as u8).map(|id| perp(id, penalty, share)).collect();
    let seats = RESERVED_SEATS + HOLDERS + 2;
    let mut w = World::new(seats, markets);
    w.sidecar = Some(Sidecar::new(seats));
    let maker = w.funded(PLENTY);
    let keeper = w.funded(PLENTY);
    let insurance = match first / 64 {
        0 => PLENTY,
        1 => 0,
        2 => 500,
        _ => 5_000,
    };
    w.deposit(INSURANCE_SEAT, insurance);
    let holders: Vec<u32> = (0..HOLDERS).map(|_| w.funded(1_000)).collect();
    for &seat in &holders[..positioned] {
        let shape = input.byte();
        let extra = 80 * u64::from(shape);
        w.deposit(seat, extra);
        if shape % 5 == 4 {
            let market = usize::from(shape / 5) % USED;
            let _ = w.set_margin_mode(seat, market, true);
            let _ = w.move_isolated(seat, market, ((1_000 + extra) / 3) as i64);
        }
        let picks = input.byte();
        for market in 0..USED {
            let lots = STARTING_LOTS[usize::from(picks >> (2 * market)) % 4];
            let size = lots.unsigned_abs();
            if lots > 0 {
                w.trade(market, seat, maker, size);
            } else if lots < 0 {
                w.trade(market, maker, seat, size);
            }
        }
        if shape % 7 == 6 {
            resting(&mut w, input, usize::from(shape) % USED, seat);
        }
    }
    let indebted = input.byte();
    if indebted % 2 == 1 {
        let seat = holders[usize::from(indebted / 2) % positioned];
        take_over_live(&mut w, dead, keeper, seat);
    }
    let moved = 10 * (200 - u64::from(input.byte()) % 151);
    w.set_mark(dead, moved);
    w.check_conserved();
    Desk {
        w,
        maker,
        keeper,
        holders,
        dead,
        frozen: vec![None; USED],
    }
}

/// Every position of `seat` on a market other than `dead` taken over by `keeper` once its
/// mark crashed against it, so the seat may carry into the wind-down a debt that earlier
/// closes made.
fn take_over_live(w: &mut World, dead: usize, keeper: u32, seat: u32) {
    for market in (0..USED).filter(|&market| market != dead) {
        let lots = |w: &World| w.wide(seat).slot(market).map_or(0, |slot| slot.base);
        if lots(w) == 0 {
            continue;
        }
        w.set_mark(market, if lots(w) > 0 { 500 } else { 2_000 });
        for _ in 0..4 {
            let taken = w.liquidate(market, keeper, seat, &LossRules::default());
            if taken.is_err() || lots(w) == 0 {
                break;
            }
        }
    }
}

/// A resting order of `seat` a few ticks off the mark of `market`, read from one byte.
fn resting(w: &mut World, input: &mut Input, market: usize, seat: u32) -> Option<u64> {
    let shape = input.byte();
    let mark = w.markets[market].price.price;
    let gap = 10 * (1 + u64::from(shape % 8));
    let (side, price) = if shape & 8 == 0 {
        (Side::Bid, mark.saturating_sub(gap).max(10))
    } else {
        (Side::Ask, mark + gap)
    };
    let size = 1 + u64::from(shape >> 4) % 3;
    w.place(market, seat, &order(side, OrderType::Limit, price, size))
}

/// What `start_wind_down` must answer for `market` at `price` from `starter`, read
/// independently of it.
fn expected_start(
    market: &Market,
    feed: &DeadFeed,
    price: u64,
    starter: Starter,
) -> EngineResult<()> {
    let params = &market.params;
    if params.kind != KIND_PERP || market.wind_down.price != 0 {
        return Err(EngineError::WindDownState);
    }
    let mark = market.price;
    let age = feed.now - mark.publish_time;
    let fresh = (0..=params.max_price_age).contains(&age);
    let observed = match feed.observed_publish_time {
        Some(_) if feed.source_publish_time == 0 => None,
        Some(observed) => Some(observed),
        None => Some(i64::MIN),
    };
    let factor = match starter {
        Starter::Admin => 1,
        Starter::Anyone => 2,
    };
    let silent = observed.is_some_and(|observed| {
        let times = [
            mark.publish_time,
            feed.source_publish_time,
            observed,
            feed.incident_since,
            feed.session_changed_at,
        ];
        let newest = times.into_iter().max().unwrap_or(i64::MIN);
        i128::from(feed.now) - i128::from(newest) >= i128::from(feed.dead_after) * factor
    });
    let waited = feed.session != SESSION_CLOSED && feed.dead_after > 0 && silent;
    if !waited || fresh {
        return Err(EngineError::WindDownEarly);
    }
    let distance = u128::from(price.abs_diff(mark.price)) * 10_000;
    let band = u128::from(mark.price) * u128::from(params.max_move_bps);
    let within = price != 0 && price <= MAX_PRICE && mark.price != 0 && distance <= band;
    let named = starter == Starter::Admin || price == mark.price;
    if !(within && named) {
        return Err(EngineError::WindDownPrice);
    }
    Ok(())
}

/// The feed a start reads, from two bytes, zero bytes giving a feed whose source last
/// published the mark and that changed nothing else since: the wait and who starts, then
/// at most one thing newer or missing (a source that gave nothing, a newer observation of
/// the source or of the oracle account, none read, an incident, a closed session or a
/// recent change of session) at a time the third byte picks.
fn feed_of(input: &mut Input, now: i64, marked: i64) -> (DeadFeed, Starter) {
    let wait = input.byte();
    let starter = if wait < 128 {
        Starter::Admin
    } else {
        Starter::Anyone
    };
    let dead_after = match wait % 8 {
        7 => 0,
        6 => 1 + u32::from(wait / 8 % 16),
        _ => 60 + 60 * u32::from(wait / 8 % 16),
    };
    let mut feed = DeadFeed {
        now,
        dead_after,
        source_publish_time: marked,
        observed_publish_time: Some(marked),
        incident_since: 0,
        session: SESSION_OPEN,
        session_changed_at: 0,
    };
    let odd = input.byte();
    let when = now - 30 * i64::from(input.byte());
    match odd % 8 {
        1 => feed.source_publish_time = 0,
        2 => feed.source_publish_time = when.max(marked),
        3 => feed.observed_publish_time = None,
        4 => feed.observed_publish_time = Some(when.max(marked)),
        5 => feed.incident_since = when,
        6 => feed.session = SESSION_CLOSED,
        7 => feed.session_changed_at = when,
        _ => {}
    }
    (feed, starter)
}

/// A settlement price for a market marked at `mark`, from one byte: the mark, a price in
/// its move band up to both edges, one just past an edge, or any price.
fn price_of(input: &mut Input, mark: u64, max_move_bps: u16) -> u64 {
    let pick = input.byte();
    let reach = mark * u64::from(max_move_bps) / 10_000;
    let step = u64::from(pick / 4);
    match pick % 4 {
        0 => mark,
        1 => (mark + step * 2 * reach / 63).saturating_sub(reach),
        2 if pick & 4 == 0 => mark + reach + 1,
        2 => mark.saturating_sub(reach + 1),
        _ => 50 * step,
    }
}

fn start_step(d: &mut Desk, input: &mut Input, market: usize) {
    let now = d.w.now;
    let mark = d.w.markets[market].price;
    let (feed, starter) = feed_of(input, now, mark.publish_time);
    let max_move_bps = d.w.markets[market].params.max_move_bps;
    let price = price_of(input, mark.price, max_move_bps);
    let open_interest = d.w.markets[market].book.open_interest;
    let expected = expected_start(&d.w.markets[market], &feed, price, starter);
    let started = d.w.start_wind_down(market, &feed, price, starter);
    assert!(
        started == expected,
        "a start at {price} for {starter:?} with {feed:?} answered {started:?}, not {expected:?}"
    );
    if started.is_err() {
        return;
    }
    let held = &d.w.markets[market];
    assert!(
        held.params.status == STATUS_PAUSED,
        "a started market is not paused"
    );
    let health = if open_interest > 0 {
        ORACLE_SETTLING
    } else {
        ORACLE_HEALTHY
    };
    assert!(
        held.params.oracle_health == health,
        "a start left health {}",
        held.params.oracle_health
    );
    let recorded = WindDown {
        price,
        short_lots: open_interest,
    };
    assert!(
        held.wind_down == recorded,
        "a start recorded {:?}",
        held.wind_down
    );
    d.frozen[market] = Some((held.book.funding_index, held.book.funding_carry));
}

/// The resting orders of `seat` on `market`.
fn orders_of(w: &World, market: usize, seat: u32) -> u32 {
    let held = &w.markets[market];
    let bids = &held.bids[..held.book.bid_count as usize];
    let asks = &held.asks[..held.book.ask_count as usize];
    bids.iter().chain(asks).filter(|o| o.seat == seat).count() as u32
}

/// What a settlement of a seat whose close leaves `left` in the money that holds the
/// position must pay: when `left` is below zero, the insurance seat up to `insurable`, then
/// the fee seat, each from what it holds above zero, and what neither pays is uncovered.
fn expected_cover(w: &World, left: i128, insurable: impl Fn(u64) -> u64) -> (u64, u64, u64) {
    if left >= 0 {
        return (0, 0, 0);
    }
    let owed = left.unsigned_abs() as u64;
    let funds = |seat: u32| u64::try_from(w.seats[seat as usize].collateral).unwrap_or(0);
    let insurance = owed.min(insurable(owed)).min(funds(INSURANCE_SEAT));
    let fee_seat = (owed - insurance).min(funds(FEE_SEAT));
    (insurance, fee_seat, owed - insurance - fee_seat)
}

/// What a settlement of `seat` on the wound-down `market` must do, read from the world
/// before it: nothing for a seat that is not open, or holds neither a position nor an
/// order there.
fn expected_settlement(
    w: &World,
    market: usize,
    seat: u32,
    room: Option<u64>,
) -> WindDownSettlement {
    let open = w.seats.get(seat as usize).is_some_and(Seat::is_open);
    if !open {
        return WindDownSettlement::default();
    }
    let wide = w.wide(seat);
    let slot = *wide.slot(market).unwrap();
    let orders = orders_of(w, market, seat);
    if !wide.holds_slot(market).unwrap() || (slot.base == 0 && orders == 0) {
        return WindDownSettlement::default();
    }
    let held = &w.markets[market];
    let base = i128::from(slot.base);
    let owed = i128::from(held.book.funding_index) - i128::from(slot.funding_checkpoint);
    let value = if slot.base == 0 {
        0
    } else {
        i128::from(slot.quote) - base * owed + base * i128::from(held.wind_down.price)
    };
    let bucket = matches!(wide.isolated_slot(market), Ok(Some(_)));
    let (insurance_paid, fee_seat_paid, uncovered) = if bucket {
        let cash = i128::from(wide.bucket_cash(market).unwrap());
        expected_cover(w, cash + value, |owed| room.unwrap_or(owed))
    } else {
        let isolated = |at: usize| matches!(wide.isolated_slot(at), Ok(Some(_)));
        let flat = wide
            .positions()
            .all(|(at, other)| at == market || other.base == 0 || isolated(at));
        let before = i128::from(wide.seat.collateral);
        let left = if flat { before + value } else { 0 };
        let own = u64::try_from(-value).unwrap_or(0);
        expected_cover(w, left, |owed| room.map_or(owed, |room| room.min(own)))
    };
    WindDownSettlement {
        base: slot.base,
        orders_cancelled: orders,
        insurance_paid,
        fee_seat_paid,
        uncovered,
    }
}

fn settle_step(d: &mut Desk, input: &mut Input, market: usize) {
    let seat = d.any_seat(input);
    let room = input.room();
    settle(&mut d.w, market, seat, room);
}

/// Settles `seat` on `market` under `room` and checks the call against what it must do.
/// Returns whether the seat was refused for its own numbers.
fn settle(w: &mut World, market: usize, seat: u32, room: Option<u64>) -> bool {
    let expected = expected_settlement(w, market, seat, room);
    let before = w.footprint();
    let (book, epoch) = (w.markets[market].book, w.header.debt_epoch);
    let (recorded, short_lots) = (
        w.markets[market].params.uncovered_shortfall,
        w.markets[market].wind_down.short_lots,
    );
    let settled = w.settle_wound_down(market, seat, room);
    if !wound(w, market) {
        assert!(
            settled == Err(EngineError::WindDownState),
            "a market that is not wound down settled: {settled:?}"
        );
        return false;
    }
    let done = match settled {
        Ok(Ok(done)) => done,
        Ok(Err(error)) => {
            let own = matches!(
                error,
                EngineError::BalanceCapExceeded | EngineError::MathOverflow
            );
            assert!(own, "a seat was refused for {error:?}");
            return true;
        }
        Err(error) => panic!("a settlement of seat {seat} was refused: {error:?}"),
    };
    assert!(
        done == expected,
        "seat {seat} settled {done:?}, not {expected:?}"
    );
    if let Some(room) = room {
        assert!(
            done.insurance_paid <= room,
            "the insurance seat paid past its room"
        );
    }
    let after = w.footprint();
    let gained = after.of(seat) - before.of(seat);
    let paid = i128::from(done.insurance_paid) + i128::from(done.fee_seat_paid);
    assert!(
        gained == paid,
        "seat {seat} gained {gained}, was paid {paid}"
    );
    let slot = w.wide(seat).slot(market).map_or(0, |slot| slot.base);
    assert!(slot == 0, "a settled seat still holds {slot} lots");
    assert!(
        orders_of(w, market, seat) == 0,
        "a settled seat still rests an order"
    );
    let held = &w.markets[market];
    let (long, short) = if done.base > 0 {
        (done.base.unsigned_abs(), 0)
    } else {
        (0, done.base.unsigned_abs())
    };
    assert!(
        held.book.open_interest == book.open_interest - long,
        "open interest"
    );
    assert!(
        held.wind_down.short_lots == short_lots - short,
        "short lots"
    );
    assert!(
        held.params.uncovered_shortfall == recorded + done.uncovered,
        "the record"
    );
    let moved = w.header.debt_epoch != epoch;
    assert!(
        moved == (done.uncovered > 0),
        "the debt epoch moved {moved}"
    );
    false
}

/// Every wound-down market is paused, its funding stands where its start left it, it is
/// settling exactly while it holds a lot, and once no seat holds one it rests no order
/// either when `swept`; with at most one market wound down, the engine's count of what a
/// wind-down keeps is the money deposited.
fn check_wound(d: &Desk, swept: bool) {
    let mut wound_markets = Vec::new();
    for (at, market) in d.w.markets.iter().enumerate() {
        let Some(frozen) = d.frozen[at] else {
            continue;
        };
        wound_markets.push(at);
        assert!(
            market.params.status == STATUS_PAUSED,
            "a wound-down market reopened"
        );
        let funding = (market.book.funding_index, market.book.funding_carry);
        assert!(
            funding == frozen,
            "a wound-down market charged funding: {funding:?}"
        );
        let holding = market.book.open_interest > 0 || market.wind_down.short_lots > 0;
        let health = if holding {
            ORACLE_SETTLING
        } else {
            ORACLE_HEALTHY
        };
        assert!(
            market.params.oracle_health == health,
            "health {}",
            market.params.oracle_health
        );
        if swept {
            assert!(
                !holding,
                "every seat settled and the market still holds a lot"
            );
            let resting = market.book.bid_count + market.book.ask_count;
            assert!(resting == 0, "every seat settled and {resting} orders rest");
        }
    }
    if wound_markets.len() <= 1 {
        let market = wound_markets.first().copied().unwrap_or(d.dead);
        let mut sidecar = d.w.sidecar.clone();
        let store = sidecar.as_mut().map(Sidecar::store);
        let risks = d.w.risks();
        let wind_down = &d.w.markets[market].wind_down;
        let kept = wound_down_value(&d.w.seats, store.as_ref(), &risks, market, wind_down).unwrap();
        assert!(
            kept == d.w.deposited,
            "a wind-down keeps {kept}, deposited {}",
            d.w.deposited
        );
    }
}

fn trade_step(d: &mut Desk, input: &mut Input, market: usize) {
    let seat = d.trader(input);
    let other = if input.flag() {
        d.maker
    } else {
        d.trader(input)
    };
    let size = input.within(1, 8);
    if wound(&d.w, market) {
        let bytes = d.w.bytes();
        let side = if input.flag() { Side::Bid } else { Side::Ask };
        let mark = d.w.markets[market].price.price;
        let taken =
            d.w.place(market, seat, &order(side, OrderType::Limit, mark, size));
        assert!(taken.is_none(), "a wound-down market took an order");
        assert!(bytes == d.w.bytes(), "a refused order changed state");
    } else if input.flag() {
        d.w.trade(market, seat, other, size);
    } else {
        d.w.trade(market, other, seat, size);
    }
}

fn liquidate_step(d: &mut Desk, input: &mut Input, market: usize) {
    let target = d.trader(input);
    let rules = LossRules {
        insurance_room: input.room(),
        ..LossRules::default()
    };
    let bytes = d.w.bytes();
    let liquidated = d.w.liquidate(market, d.keeper, target, &rules);
    if wound(&d.w, market) {
        assert!(liquidated.is_err(), "a wound-down market liquidated");
        assert!(bytes == d.w.bytes(), "a refused liquidation changed state");
    }
}

fn margin_step(d: &mut Desk, input: &mut Input, market: usize) {
    let seat = d.trader(input);
    let bytes = d.w.bytes();
    let refused = if input.flag() {
        d.w.set_margin_mode(seat, market, input.flag()).is_err()
    } else {
        let amount = input.within(1, 2_000) as i64 * if input.flag() { 1 } else { -1 };
        d.w.move_isolated(seat, market, amount).is_err()
    };
    if refused {
        assert!(bytes == d.w.bytes(), "a refused margin call changed state");
    }
}

fn step(d: &mut Desk, input: &mut Input) {
    let pick = input.byte();
    let market = match pick / 12 % 4 {
        3 => usize::from(pick / 48) % USED,
        _ => d.dead,
    };
    match pick % 12 {
        0 | 1 => trade_step(d, input, market),
        2 => {
            let seat = d.trader(input);
            if wound(&d.w, market) {
                let bytes = d.w.bytes();
                assert!(resting(&mut d.w, input, market, seat).is_none());
                assert!(bytes == d.w.bytes(), "a wound-down market took an order");
            } else {
                resting(&mut d.w, input, market, seat);
            }
        }
        3 => {
            let wakes = market != d.dead || input.byte() % 4 == 0;
            if !wound(&d.w, market) && wakes {
                let mark = 10 * input.within(50, 200);
                d.w.set_mark(market, mark);
            }
        }
        4 | 5 => {
            let seconds = 30 * (1 + u64::from(input.byte()));
            d.w.pass_time_with(seconds, Some(market));
        }
        6 | 7 => start_step(d, input, market),
        8 | 9 => settle_step(d, input, market),
        10 => liquidate_step(d, input, market),
        _ => margin_step(d, input, market),
    }
}

/// Every seat settled on every wound-down market, in seat order, an odd seat under a room
/// that never binds (so the insurance seat pays only what the close lost) and an even one
/// under none; then every wound-down market whose seats were all settled holds nothing.
fn sweep(d: &mut Desk) {
    for market in 0..USED {
        if !wound(&d.w, market) {
            continue;
        }
        let mut refused = false;
        for seat in 0..d.w.seats.len() as u32 {
            let room = (seat % 2 == 1).then_some(u64::MAX);
            refused |= settle(&mut d.w, market, seat, room);
        }
        assert!(!refused, "a seat could not be settled on its own numbers");
    }
    d.w.check_conserved();
    check_wound(d, true);
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut d = stage(&mut input);
    for _ in 0..STEPS {
        if input.0.is_empty() {
            break;
        }
        step(&mut d, &mut input);
        d.w.check_conserved();
        check_wound(&d, false);
    }
    sweep(&mut d);
});
