//! Decodes the input into five perp markets, one more than a seat's inline slots, with a
//! taker fee, its insurance share, a limit on each seat's resting orders and a position cap
//! the input picks, and funding at the cap while there is a fee; a seat that seeds
//! positions, a house seat that quotes under a shared budget, and six traders, some
//! holding a market in isolated margin; books of up to 39 resting orders a market spread
//! over those seats a few ticks either side of the mark; then a list of steps:
//! an order of any class (limit, post-only, immediate-or-cancel or market, reduce-only, or
//! reduce-only under a stop) placed as a next-layout call places it, a shared quote of the
//! house seat, a cancel by sequence, a cancel of all, a move of a mark, a move of the clock
//! by seconds or by up to eight hours of funding, and a margin mode change or a move into a
//! bucket
//! (`docs/next-layout/07-orders-seats-and-trader-calls.md`, section 3).
//!
//! Checked after every step: money is conserved to the atom across every seat, the fee and
//! insurance seats included; every market is as long as it is short and its open interest
//! is the sum of its longs; each side of every book is sorted by price then time and never
//! crosses the other; each seat's resting orders agree with its order count and open lots
//! and stay within the market's limit, and its position within the cap; and the house
//! seat's lots are its position. After every order: it fills at most the uniform bound and
//! its fills, its removals and the orders it passed or held back fit its step budget, each
//! at what it costs; under a stop an order it held back before a fill is still on the book;
//! a refused order changes nothing; one that ran takes exactly one sequence and accounts for
//! its whole size; a reduce-only order never grows or flips its seat, and under a stop no
//! fill grows any seat.
#![no_main]

mod world;

use bytemuck::Zeroable;
use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

const MARKETS_HERE: usize = 5;
const TRADERS: u32 = 6;
const STEPS: usize = 32;
/// The steps the program gives every order: 13, or 12 on a market with an extension.
const ORDER_STEPS: [u32; 2] = [13, 12];
/// The units of one fill of a metered call: its step and the walk of its maker's exits.
const FILL_UNITS: u32 = SKIPS_PER_STEP + SKIPS_PER_STEP / WALKS_PER_STEP;
/// Every order fills at most this many makers, whatever its class and its market.
const UNIFORM_FILLS: u32 = 8;

/// The fills `max_steps` steps pay for, one at the least.
const fn fills_within(max_steps: u32) -> u32 {
    let fills = max_steps * SKIPS_PER_STEP / FILL_UNITS;
    if fills == 0 {
        1
    } else {
        fills
    }
}

const _: () = assert!(fills_within(ORDER_STEPS[0]) == UNIFORM_FILLS);
const _: () = assert!(fills_within(ORDER_STEPS[1]) == UNIFORM_FILLS);

struct Venue {
    w: World,
    first: u32,
    house: u32,
}

/// The markets' settings the input picks, each kept only when the market stays valid; a
/// market with no taker fee charges no funding, which a fee pays for.
fn tune(params: &mut MarketParams, input: &mut Input) {
    let fee = input.byte();
    let limits = input.byte();
    let tuned = MarketParams {
        taker_fee_bps: u16::from(fee % 31),
        funding_cap_bps: if fee % 31 == 0 {
            0
        } else {
            params.funding_cap_bps
        },
        fee_insurance_share_bps: u16::from(fee / 31) * 1_250,
        max_open_orders: match limits % 4 {
            0 => MAX_OPEN_ORDERS as u16,
            open => 1u16 << (open - 1),
        },
        position_cap: if limits >= 128 {
            5 + 2 * u64::from(limits / 4 % 32)
        } else {
            params.position_cap
        },
        ..*params
    };
    if tuned.check_next_layout().is_ok() {
        *params = tuned;
    }
}

fn stage(input: &mut Input) -> Venue {
    let markets = (0..MARKETS_HERE as u8)
        .map(|id| {
            let mut params = perp(id, 0, 0);
            tune(&mut params, input);
            params
        })
        .collect();
    let seats = RESERVED_SEATS + TRADERS as usize + 2;
    let mut w = World::new(seats, markets);
    w.sidecar = Some(Sidecar::new(seats));
    let maker = w.funded(PLENTY);
    let house = w.funded(PLENTY);
    let first = w.funded(collateral(input));
    for _ in 1..TRADERS {
        let held = collateral(input);
        w.funded(held);
    }
    for _ in 0..input.within(0, 6) {
        let seat = first + u32::from(input.byte()) % TRADERS;
        let market = usize::from(input.byte()) % MARKETS_HERE;
        if input.flag() {
            let _ = set_mode(&mut w, seat, market, true);
            let _ = move_cash(&mut w, seat, market, input.within(1, 2_000) as i64);
        }
        let lots = input.within(1, 8);
        if input.flag() {
            w.trade(market, seat, maker, lots);
        } else {
            w.trade(market, maker, seat, lots);
        }
    }
    for market in 0..MARKETS_HERE {
        let depth = input.byte();
        for at in 0..u64::from(depth % 40) {
            let seat = match (at as u32 + u32::from(depth)) % (TRADERS + 1) {
                TRADERS => maker,
                trader => first + trader,
            };
            let gap = 10 * (1 + at / 2 % 6);
            let quote = match at % 2 {
                0 => order(
                    Side::Bid,
                    OrderType::Limit,
                    MARK - gap,
                    1 + (at + u64::from(depth)) % 5,
                ),
                _ => order(Side::Ask, OrderType::Limit, MARK + gap, 1 + (at * 3) % 5),
            };
            w.place(market, seat, &quote);
        }
    }
    w.check_conserved();
    Venue { w, first, house }
}

fn collateral(input: &mut Input) -> u64 {
    match input.byte() % 3 {
        0 => input.within(0, 500),
        1 => input.within(0, 20_000),
        _ => PLENTY,
    }
}

fn set_mode(w: &mut World, seat: u32, market: usize, isolated: bool) -> EngineResult<()> {
    let key = w.keys[seat as usize];
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let trader = Trader { seat, owner: &key };
    set_margin_mode(&mut ledger, store.as_mut(), trader, market as u8, isolated)
}

fn move_cash(w: &mut World, seat: u32, market: usize, amount: i64) -> EngineResult<i64> {
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.keys[seat as usize];
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let trader = Trader { seat, owner: &key };
    move_isolated(
        &mut ledger,
        store.as_mut(),
        &env,
        trader,
        market as u8,
        amount,
        true,
    )
}

/// How a step's order is placed: its steps, and whether the exchange takes new risk.
#[derive(Clone, Copy)]
struct Call {
    max_steps: u32,
    trading: Trading,
    shared: Option<SharedLimits>,
}

fn place(w: &mut World, market: usize, seat: u32, order: &NewOrder, call: Call) -> PlaceResult {
    let risks = w.risks();
    let env = Env {
        max_steps: call.max_steps,
        ..w.env(&risks)
    };
    let key = w.keys[seat as usize];
    let mut view = w.markets[market].view();
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut journal = Journal::new(&mut w.journal);
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let trader = Trader { seat, owner: &key };
    let placed = match call.shared {
        Some(limits) => place_shared_order(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &env,
            trader,
            order,
            limits,
            MinimumNotional::ClosingExempt,
            call.trading,
            &mut w.fills,
        ),
        None => place_order_within(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &env,
            trader,
            order,
            MinimumNotional::ClosingExempt,
            call.trading,
            SKIPS_PER_STEP,
            &mut w.fills,
        ),
    };
    PlaceResult {
        placed,
        fills: w.fills.as_slice().to_vec(),
    }
}

struct PlaceResult {
    placed: EngineResult<PlaceOutcome>,
    fills: Vec<Fill>,
}

fn live(market: &Market, side: Side) -> &[Order] {
    match side {
        Side::Bid => &market.bids[..market.book.bid_count as usize],
        Side::Ask => &market.asks[..market.book.ask_count as usize],
    }
}

/// The seat's lots on `market`, inline or in the pool.
fn base(w: &World, seat: u32, market: usize) -> i64 {
    w.wide(seat).slot(market).map_or(0, |slot| slot.base)
}

fn new_order(input: &mut Input, w: &World, seat: u32, market: usize, stopped: bool) -> NewOrder {
    let order_type = match input.byte() % 4 {
        0 => OrderType::Limit,
        1 => OrderType::PostOnly,
        2 => OrderType::ImmediateOrCancel,
        _ => OrderType::Market,
    };
    let held = base(w, seat, market);
    let side = match input.byte() % 3 {
        0 if held != 0 => {
            if held > 0 {
                Side::Ask
            } else {
                Side::Bid
            }
        }
        1 => Side::Ask,
        _ => Side::Bid,
    };
    let mark = w.markets[market].price.price;
    let pick = input.byte();
    let price = match pick % 16 {
        15 => 10 * input.within(1, 400),
        _ => (mark + 10 * u64::from(pick / 16 % 8)).saturating_sub(10 * u64::from(pick % 8)),
    };
    let size = match input.byte() % 4 {
        0 => held.unsigned_abs().max(1),
        1 => input.within(1, 3),
        2 => input.within(1, 30),
        _ => input.within(1, 400),
    };
    let expiry = if input.byte() % 4 == 3 {
        w.now + input.within(1, 30) as i64
    } else {
        0
    };
    NewOrder {
        side,
        order_type,
        price,
        size,
        secret: [input.byte(); 16],
        reduce_only: stopped || input.byte() % 4 == 3,
        expiry,
    }
}

/// What became of a resting order a call met.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Met {
    /// It filled, in part or in whole.
    Filled,
    /// It left the book with no fill: removed for a step, or held back to the end.
    Gone,
    /// It stayed with no fill: passed, its maker one a fill could only grow.
    Passed,
}

/// The resting orders a call met on the side it takes from, in the order it met them,
/// best first, each with what became of it, up to the last one that filled or left: the
/// call passed every order before that one.
fn met(before: &[Order], after: &[Order], fills: &[Fill]) -> Vec<(Order, Met)> {
    let fate = |order: &Order| {
        if fills
            .iter()
            .any(|fill| fill.maker_sequence == order.sequence)
        {
            Met::Filled
        } else if after.iter().any(|kept| kept.sequence == order.sequence) {
            Met::Passed
        } else {
            Met::Gone
        }
    };
    let mut walked: Vec<(Order, Met)> = before
        .iter()
        .rev()
        .map(|order| (*order, fate(order)))
        .collect();
    let reached = walked
        .iter()
        .rposition(|(_, met)| *met != Met::Passed)
        .map_or(0, |last| last + 1);
    walked.truncate(reached);
    walked
}

/// The least the call can have spent of its step budget on what it met, in units of
/// `SKIPS_PER_STEP` to a step: a fill a step and a half, at most the whole budget; a
/// removal a step; a passed order one unit, or a quarter of a step when it was held back.
/// Only an order under a stop holds back, the first `FIRED_ORDER_REMOVALS` it passes at
/// most, and removes them only when its budget ends after its last fill. Where what is
/// seen allows either reading, the cheaper is taken: an order left past the last fill of a
/// cut call may have been held back, and a passed order counts as held back only when no
/// reading leaves `FIRED_ORDER_REMOVALS` held back before it and it rests under no shared
/// budget.
fn least_spent(call: Call, truncated: bool, met: &[(Order, Met)]) -> u32 {
    let budget = call.max_steps.max(1) * SKIPS_PER_STEP;
    let fill_cost = FILL_UNITS.min(budget);
    let hold_cost = SKIPS_PER_STEP / HOLDS_PER_STEP;
    let stopped = call.trading == Trading::Stopped;
    let last_fill = met.iter().rposition(|(_, met)| *met == Met::Filled);
    let mut could_hold = 0usize;
    let mut spent = 0u32;
    for (at, (order, met)) in met.iter().enumerate() {
        spent += match met {
            Met::Filled => fill_cost,
            Met::Passed => {
                let held = stopped && !order.is_shared() && could_hold < FIRED_ORDER_REMOVALS;
                could_hold += usize::from(stopped);
                if held {
                    hold_cost
                } else {
                    1
                }
            }
            Met::Gone => {
                let held = stopped && truncated && last_fill.map_or(true, |last| at > last);
                if held {
                    could_hold += 1;
                    hold_cost
                } else {
                    SKIPS_PER_STEP
                }
            }
        };
    }
    spent
}

/// The order's fills, removals and passed orders stay within its step budget, and its
/// fills within the uniform bound.
fn check_budget(call: Call, truncated: bool, met: &[(Order, Met)], fills: u32) {
    let budget = call.max_steps.max(1) * SKIPS_PER_STEP;
    let spent = least_spent(call, truncated, met);
    assert!(
        spent <= budget,
        "{fills} fills and what the order passed spent {spent} of {budget} units"
    );
    assert!(fills <= fills_within(call.max_steps), "{fills} fills");
    if ORDER_STEPS.contains(&call.max_steps) {
        assert!(fills <= UNIFORM_FILLS, "an order filled {fills} makers");
    }
}

/// Under a stop, an order whose maker a fill could only grow, met before the order's last
/// fill, is still on the book: it was passed, or held back and left by the fill behind it.
/// Only a removal that takes a step may take it off: an order of the taker's own seat, an
/// expired one, a barred maker's, or one past the band, which only an order on the far
/// side of the mark can be. The maker's lots are counted as the fills before it left them.
fn check_held_back(
    w: &World,
    market: usize,
    taker: u32,
    bases: &[i64],
    fills: &[Fill],
    met: &[(Order, Met)],
) {
    let Some(last_fill) = met.iter().rposition(|(_, met)| *met == Met::Filled) else {
        return;
    };
    let params = &w.markets[market].params;
    let mark = w.markets[market].price.price;
    let mut lots = bases.to_vec();
    for (order, met) in &met[..last_fill] {
        let seat = order.seat as usize;
        let ask = order.flags & ORDER_FLAG_ASK != 0;
        let wall = if ask {
            lots[seat] <= 0
        } else {
            lots[seat] >= 0
        };
        match met {
            Met::Filled => {
                let filled: i64 = fills
                    .iter()
                    .filter(|fill| fill.maker_sequence == order.sequence)
                    .map(|fill| fill.size as i64)
                    .sum();
                lots[seat] += if ask { -filled } else { filled };
            }
            Met::Gone if wall && !order.is_shared() => {
                let far_side = if ask {
                    order.price < mark
                } else {
                    order.price > mark
                };
                let stepped = order.seat == taker
                    || order.is_expired(w.now)
                    || !w.seats[seat].may_make(params)
                    || far_side;
                assert!(
                    stepped,
                    "a held-back order of seat {seat} left the book under a fill behind it"
                );
            }
            _ => {}
        }
    }
}

fn order_step(venue: &mut Venue, input: &mut Input, shared: bool) {
    let market = usize::from(input.byte()) % MARKETS_HERE;
    let seat = if shared {
        venue.house
    } else {
        venue.first + u32::from(input.byte()) % TRADERS
    };
    let stopped = !shared && input.byte() % 4 == 3;
    let max_steps = if input.byte() % 8 == 7 {
        input.within(1, 15) as u32
    } else {
        ORDER_STEPS[usize::from(input.byte()) % ORDER_STEPS.len()]
    };
    let call = Call {
        max_steps,
        trading: if stopped {
            Trading::Stopped
        } else {
            Trading::Open
        },
        shared: shared.then(|| SharedLimits {
            show_cap: if input.flag() {
                u64::MAX
            } else {
                input.within(0, 30_000)
            },
        }),
    };
    let w = &mut venue.w;
    let mut order = new_order(input, w, seat, market, stopped);
    if shared {
        order.order_type = OrderType::PostOnly;
        order.reduce_only = false;
    }
    let bytes = w.bytes();
    let maker_side = match order.side {
        Side::Bid => Side::Ask,
        Side::Ask => Side::Bid,
    };
    let makers = live(&w.markets[market], maker_side).to_vec();
    let next_seq = w.markets[market].book.next_order_seq;
    let bases = positions(w, market);
    let PlaceResult { placed, fills } = place(w, market, seat, &order, call);
    let outcome = match placed {
        Ok(outcome) if outcome.status != PlaceStatus::RefusedPostOnlyWouldMatch => outcome,
        Ok(_) => {
            assert!(
                bytes == w.bytes(),
                "a post-only order that would match changed state"
            );
            assert!(
                fills.is_empty(),
                "a post-only order that would match filled"
            );
            return;
        }
        Err(_) => {
            assert!(bytes == w.bytes(), "a refused order changed state");
            return;
        }
    };
    let ran = outcome.filled + outcome.rested + outcome.cancelled == order.size;
    assert!(ran, "an order did not account for its size: {outcome:?}");
    let filled: u64 = fills.iter().map(|fill| fill.size).sum();
    assert!(
        filled == outcome.filled,
        "the fills and the outcome disagree"
    );
    let took = w.markets[market].book.next_order_seq == next_seq + 1;
    assert!(took, "an order that ran did not take exactly one sequence");
    let met = met(&makers, live(&w.markets[market], maker_side), &fills);
    check_budget(call, outcome.truncated, &met, fills.len() as u32);
    if stopped {
        check_held_back(w, market, seat, &bases, &fills, &met);
    }
    for (at, (was, now)) in bases.iter().zip(positions(w, market)).enumerate() {
        let grew = now.unsigned_abs() > was.unsigned_abs() || now.signum() * was.signum() < 0;
        let shrinking = (order.reduce_only && at as u32 == seat) || stopped;
        assert!(
            !(shrinking && grew),
            "seat {at} grew from {was} to {now} lots"
        );
    }
}

/// The seat at `at` with its positions in the pool, read through `store`.
fn widen(store: Option<&OverflowStore>, at: usize, stored: &Seat) -> Wide {
    let overflow = match store {
        Some(store) if stored.is_open() => store.load(at as u32, stored).unwrap(),
        _ => NO_OVERFLOW,
    };
    Wide {
        seat: *stored,
        overflow,
    }
}

/// Every seat's lots on `market`, inline or in the pool, by seat index.
fn positions(w: &World, market: usize) -> Vec<i64> {
    let mut sidecar = w.sidecar.clone();
    let store = sidecar.as_mut().map(Sidecar::store);
    let seats = w.seats.iter().enumerate();
    seats
        .map(|(at, stored)| {
            widen(store.as_ref(), at, stored)
                .slot(market)
                .map_or(0, |slot| slot.base)
        })
        .collect()
}

fn step(venue: &mut Venue, input: &mut Input) {
    let market = usize::from(input.byte()) % MARKETS_HERE;
    let seat = venue.first + u32::from(input.byte()) % TRADERS;
    match input.byte() % 10 {
        0..=3 => order_step(venue, input, false),
        4 => order_step(venue, input, true),
        5 => {
            let w = &mut venue.w;
            let seat = if input.flag() { venue.house } else { seat };
            let orders: Vec<u64> = [Side::Bid, Side::Ask]
                .iter()
                .flat_map(|side| live(&w.markets[market], *side).iter())
                .map(|order| order.sequence)
                .collect();
            let sequence = match orders.len() {
                0 => input.within(0, 40),
                count => orders[usize::from(input.byte()) % count],
            };
            let bytes = w.bytes();
            let key = w.keys[seat as usize];
            let mut view = w.markets[market].view();
            let mut ledger = LedgerMut {
                header: &mut w.header,
                seats: &mut w.seats,
            };
            let mut store = w.sidecar.as_mut().map(Sidecar::store);
            let trader = Trader { seat, owner: &key };
            if cancel_order(&mut ledger, &mut view, store.as_mut(), trader, sequence).is_err() {
                assert!(bytes == w.bytes(), "a refused cancel changed state");
            }
        }
        6 => {
            let w = &mut venue.w;
            let key = w.keys[seat as usize];
            let mut view = w.markets[market].view();
            let mut ledger = LedgerMut {
                header: &mut w.header,
                seats: &mut w.seats,
            };
            let mut store = w.sidecar.as_mut().map(Sidecar::store);
            let trader = Trader { seat, owner: &key };
            let most = input.within(0, 40) as u32;
            let cancelled = cancel_all(&mut ledger, &mut view, store.as_mut(), trader, most);
            assert!(cancelled.is_ok_and(|count| count <= most), "cancel all");
        }
        7 => {
            let mark = 10 * input.within(80, 120);
            venue.w.set_mark(market, mark);
        }
        8 => {
            let seconds = if input.flag() {
                input.within(1, 30)
            } else {
                input.within(1, 8 * 3_600)
            };
            venue.w.pass_time(seconds);
        }
        _ => {
            let w = &mut venue.w;
            let bytes = w.bytes();
            let refused = if input.flag() {
                set_mode(w, seat, market, input.flag()).is_err()
            } else {
                let amount = input.within(1, 2_000) as i64 * if input.flag() { 1 } else { -1 };
                move_cash(w, seat, market, amount).is_err()
            };
            if refused {
                assert!(bytes == w.bytes(), "a refused margin call changed state");
            }
        }
    }
}

/// Each side of every book is sorted worst first by price, older first at one price
/// nearest the end, holds live orders of open seats on the tick and nothing past its
/// count, and the best bid is below the best ask; every sequence is unique and taken.
fn check_books(w: &World) {
    for market in &w.markets {
        let params = &market.params;
        let mut sequences = Vec::new();
        for (side, all) in [(Side::Bid, &market.bids), (Side::Ask, &market.asks)] {
            let resting = live(market, side);
            let cleared = all[resting.len()..].iter().all(|o| *o == Order::zeroed());
            assert!(cleared, "a book holds an order past its count");
            for pair in resting.windows(2) {
                let (worse, better) = (&pair[0], &pair[1]);
                let ordered = match side {
                    Side::Bid => worse.price <= better.price,
                    Side::Ask => worse.price >= better.price,
                };
                assert!(ordered, "a book side is not sorted by price");
                if worse.price == better.price {
                    assert!(worse.sequence > better.sequence, "time priority");
                }
            }
            for order in resting {
                assert!(
                    w.seats[order.seat as usize].is_open(),
                    "an order of a free seat"
                );
                assert!(order.remaining > 0 && order.price > 0);
                assert!(order.price % params.tick == 0, "an order off the tick");
                assert!(order.sequence < market.book.next_order_seq);
                assert!((order.flags & ORDER_FLAG_ASK != 0) == (side == Side::Ask));
                sequences.push(order.sequence);
            }
        }
        let count = sequences.len();
        sequences.sort_unstable();
        sequences.dedup();
        assert!(sequences.len() == count, "two orders share a sequence");
        let best_bid = live(market, Side::Bid).last().map(|o| o.price);
        let best_ask = live(market, Side::Ask).last().map(|o| o.price);
        if let (Some(bid), Some(ask)) = (best_bid, best_ask) {
            assert!(bid < ask, "the book rests a crossing order");
        }
    }
}

/// Each seat's resting orders on each market are as many as its order count, within the
/// market's limit, and those not under a shared budget add up to its open lots; its
/// position is within the cap; the house seat's lots are its position.
fn check_seats(w: &World, house: HouseSeat) {
    let mut sidecar = w.sidecar.clone();
    let store = sidecar.as_mut().map(Sidecar::store);
    for (at, stored) in w.seats.iter().enumerate() {
        if !stored.is_open() {
            continue;
        }
        let seat = at as u32;
        let wide = widen(store.as_ref(), at, stored);
        for market in &w.markets {
            let params = &market.params;
            let id = usize::from(params.market_id);
            let mut count = 0u16;
            let mut lots = [0u64; 2];
            for (side, slot) in [(Side::Bid, 0), (Side::Ask, 1)] {
                for order in live(market, side).iter().filter(|o| o.seat == seat) {
                    count += 1;
                    if !order.is_shared() {
                        lots[slot] += order.remaining;
                    }
                }
            }
            let counted = u16::from(wide.open_order_count(id).unwrap());
            assert!(
                count == counted,
                "seat {at} rests {count} orders, counts {counted}"
            );
            assert!(
                count <= params.max_open_orders,
                "seat {at} rests {count} orders"
            );
            let slot = wide.slot(id).unwrap();
            let open = [slot.open_bid_lots, slot.open_ask_lots];
            assert!(
                lots == open,
                "seat {at} rests {lots:?} lots, counts {open:?}"
            );
            assert!(
                slot.base.unsigned_abs() <= params.position_cap,
                "seat {at} past the cap"
            );
            if Some(seat) == house.seat() {
                let lots = house_lots(&w.seats, store.as_ref(), house, params.market_id);
                assert!(
                    lots == Ok(slot.base),
                    "the house seat's lots are not its position"
                );
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut venue = stage(&mut input);
    let house = HouseSeat::of(venue.house, &venue.w.keys[venue.house as usize]).unwrap();
    for _ in 0..STEPS {
        if input.0.is_empty() {
            break;
        }
        step(&mut venue, &mut input);
        venue.w.check_conserved();
        check_books(&venue.w);
        check_seats(&venue.w, house);
    }
});
