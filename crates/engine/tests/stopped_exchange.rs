//! Reduce-only orders while the next layout stops new risk (the exchange paused, its
//! core switch closed, or the market reduce-only): a fill may only shrink its maker. Each
//! fill is capped at the size that brings that maker to flat, never through it, and a
//! resting order whose maker the fill would grow is skipped: it stays on the book as it
//! was, and matching goes on to the next order within the price limit and the step
//! limit, unless the order's budget ends on it among the first ten it held back, which
//! are then removed as a fired close removes them. While the exchange takes new risk the
//! same order fills in price and time order as before.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

const PLENTY: u64 = 100_000_000;

/// A long of 10 lots, a short of 10 lots, and a seat that holds nothing.
fn world() -> (World, usize, u32, u32, u32) {
    let (mut w, m) = perp_world(perp_params(0));
    let long = funded(&mut w, PLENTY);
    let short = funded(&mut w, PLENTY);
    let flat = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, short, MARK, 10);
    (w, m, long, short, flat)
}

/// A new seat short `lots`, sold to `buyer`.
fn short_by(w: &mut World, m: usize, buyer: u32, lots: u64) -> u32 {
    let seat = funded(w, PLENTY);
    buy_from(w, m, buyer, seat, MARK, lots);
    seat
}

fn base(w: &World, seat: u32, m: usize) -> i64 {
    w.seats[seat as usize].slot(m).unwrap().base
}

/// The resting bids of `seat`, best first.
fn bids_of(w: &World, m: usize, seat: u32) -> Vec<Order> {
    w.markets[m]
        .resting(Side::Bid)
        .into_iter()
        .filter(|order| order.seat == seat)
        .collect()
}

/// The fills of the last order: (maker, price, size).
fn fills(w: &World) -> Vec<(u32, u64, u64)> {
    w.fills
        .as_slice()
        .iter()
        .map(|fill| (fill.maker_seat, fill.price, fill.size))
        .collect()
}

fn sale(price: u64, size: u64) -> NewOrder {
    reduce_only(ioc(Side::Ask, price, size))
}

#[test]
fn under_a_stop_a_reduce_only_sale_skips_a_flat_makers_bid_on_top_and_fills_the_short_behind_it() {
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let flat_bid = bids_of(&w, m, flat);
    let flat_seat = w.seats[flat as usize];
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(sold.filled_notional, 10 * (MARK - 10));
    assert_eq!(fills(&w), vec![(short, MARK - 10, 10)]);
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        flat_bid,
        "the flat seat's bid stays on top, byte for byte, and is the only bid left"
    );
    assert_eq!(
        w.seats[flat as usize], flat_seat,
        "the flat seat is untouched"
    );
    assert_eq!([base(&w, long, m), base(&w, short, m)], [0, 0]);
}

#[test]
fn under_a_stop_a_reduce_only_buy_skips_a_flat_makers_offer_and_buys_from_the_long_behind_it() {
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Ask, MARK, 4)).unwrap();
    w.place(m, long, post_only(Side::Ask, MARK + 10, 10))
        .unwrap();
    let flat_offer = w.markets[m].resting(Side::Ask)[0];
    w.trading = Trading::Stopped;

    let bought = w
        .place(m, short, reduce_only(ioc(Side::Bid, MARK + 10, 10)))
        .unwrap();

    assert_eq!(sizes(&bought), (10, 0, 0));
    assert_eq!(fills(&w), vec![(long, MARK + 10, 10)]);
    assert_eq!(w.markets[m].resting(Side::Ask), vec![flat_offer]);
    assert_eq!([base(&w, short, m), base(&w, flat, m)], [0, 0]);
}

#[test]
fn under_a_stop_a_fill_is_capped_where_its_maker_is_flat_and_the_rest_of_its_bid_stays_resting() {
    let (mut w, m, long, _, _) = world();
    let four = short_by(&mut w, m, long, 4);
    w.place(m, four, post_only(Side::Bid, MARK, 10)).unwrap();
    let before = bids_of(&w, m, four)[0];
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (4, 0, 6));
    assert_eq!(fills(&w), vec![(four, MARK, 4)]);
    assert_eq!([base(&w, long, m), base(&w, four, m)], [10, 0]);
    assert_eq!(
        bids_of(&w, m, four),
        vec![Order {
            remaining: 6,
            ..before
        }],
        "the bid keeps its price, its sequence and the 6 lots its maker can no longer take"
    );
}

#[test]
fn under_a_stop_a_sale_smaller_than_the_bid_stops_its_maker_at_flat_and_never_flips_it() {
    let (mut w, m, long, _, _) = world();
    let four = short_by(&mut w, m, long, 4);
    w.place(m, four, post_only(Side::Bid, MARK, 10)).unwrap();
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK, 8)).unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (4, 0, 4));
    assert_eq!(
        [base(&w, long, m), base(&w, four, m)],
        [10, 0],
        "the maker short 4 buys 4 and is flat, not long 4"
    );
    assert_eq!(bids_of(&w, m, four)[0].remaining, 6);
}

#[test]
fn under_a_stop_matching_goes_on_past_a_bid_filled_to_its_makers_flat() {
    let (mut w, m, long, short, _) = world();
    let four = short_by(&mut w, m, long, 4);
    w.place(m, four, post_only(Side::Bid, MARK, 10)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(sold.filled_notional, 4 * MARK + 6 * (MARK - 10));
    assert_eq!(fills(&w), vec![(four, MARK, 4), (short, MARK - 10, 6)]);
    assert_eq!(
        [base(&w, long, m), base(&w, four, m), base(&w, short, m)],
        [4, 0, -4]
    );
    let left: Vec<(u32, u64, u64)> = w.markets[m]
        .resting(Side::Bid)
        .iter()
        .map(|order| (order.seat, order.price, order.remaining))
        .collect();
    assert_eq!(left, vec![(four, MARK, 6), (short, MARK - 10, 4)]);
}

#[test]
fn under_a_stop_a_maker_filled_to_flat_has_its_next_bid_skipped_whole() {
    let (mut w, m, long, short, _) = world();
    let four = short_by(&mut w, m, long, 4);
    w.place(m, four, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, four, post_only(Side::Bid, MARK - 10, 3))
        .unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 20, 10))
        .unwrap();
    let second = bids_of(&w, m, four)[1];
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK - 20, 10)).unwrap();

    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(fills(&w), vec![(four, MARK, 4), (short, MARK - 20, 6)]);
    assert_eq!(base(&w, four, m), 0);
    assert_eq!(bids_of(&w, m, four), vec![second]);
}

#[test]
fn under_a_stop_a_skipped_bid_never_takes_the_sale_past_its_price_limit() {
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 20, 10))
        .unwrap();
    let bids = w.markets[m].resting(Side::Bid);
    let seats = w.seats.clone();
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (0, 0, 10));
    assert_eq!(w.markets[m].resting(Side::Bid), bids);
    for seat in [long, short, flat] {
        assert_eq!(w.seats[seat as usize], seats[seat as usize], "seat {seat}");
    }
}

/// A long and a short of 10 lots, `walled` bids of one lot at the mark from seats that hold
/// nothing, and the short's bid of 10 lots behind them.
fn walled(walled: usize) -> (World, usize, u32, u32) {
    let mut params = perp_params(0);
    params.max_open_orders = MAX_OPEN_ORDERS as u16;
    let mut w = World::new(16, walled + 2);
    let m = w.add_market(params);
    let long = funded(&mut w, PLENTY);
    let short = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, short, MARK, 10);
    for flat_bids in (0..walled).collect::<Vec<_>>().chunks(MAX_OPEN_ORDERS) {
        let flat = funded(&mut w, PLENTY);
        for _ in flat_bids {
            w.place(m, flat, post_only(Side::Bid, MARK, 1)).unwrap();
        }
    }
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    w.trading = Trading::Stopped;
    (w, m, long, short)
}

/// `w.place`, but where every `per_step` skips also spend one step (`place_order_within`).
fn place_within(
    w: &mut World,
    m: usize,
    seat: u32,
    order: NewOrder,
    per_step: u32,
) -> EngineResult<PlaceOutcome> {
    let key = w.key(seat);
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: w.quote_ok,
        max_steps: w.max_steps,
        markets: &risks,
        hash: sha,
    };
    let mut view = w.markets[m].as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    place_order_within(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader { seat, owner: &key },
        &order,
        w.minimum,
        w.trading,
        per_step,
        &mut w.fills,
    )
}

const SKIPS_A_STEP: u32 = SKIPS_PER_STEP;
/// What a fill costs of a metered call, in skips: its step and the walk of its maker's
/// exits, a step and a half whether or not any ride on the order.
const SKIPS_A_FILL: u32 = SKIPS_A_STEP + SKIPS_A_STEP / WALKS_PER_STEP;
/// What a bid held back to be removed costs a metered call, in skips: a quarter of a step.
const SKIPS_A_HOLD: u32 = SKIPS_A_STEP / HOLDS_PER_STEP;
/// The steps a walk below shares with the fill behind it.
const WALK_STEPS: u32 = 5;
/// The bids `WALK_STEPS` steps pass and still leave a fill: the first
/// `FIRED_ORDER_REMOVALS` held back at a quarter of a step each, the others at a twelfth.
const WALLS_BEFORE_THE_FILL: usize = FIRED_ORDER_REMOVALS
    + (WALK_STEPS * SKIPS_A_STEP - SKIPS_A_FILL - FIRED_ORDER_REMOVALS as u32 * SKIPS_A_HOLD)
        as usize;

/// The makers of `removed`, bids an order took off the book as a cancel would: each keeps
/// the money it had in `before`, and its open bid lots are those of its bids still resting.
fn removed_as_cancelled(w: &World, m: usize, before: &[Seat], removed: &[Order]) {
    let mut makers: Vec<u32> = removed.iter().map(|bid| bid.seat).collect();
    makers.sort_unstable();
    makers.dedup();
    for maker in makers {
        let seat = &w.seats[maker as usize];
        let kept = &before[maker as usize];
        assert_eq!(
            (seat.collateral, seat.spot),
            (kept.collateral, kept.spot),
            "maker {maker}: its money as it was"
        );
        let resting: u64 = bids_of(w, m, maker).iter().map(|bid| bid.remaining).sum();
        assert_eq!(
            seat.slot(m).unwrap().open_bid_lots,
            resting,
            "maker {maker}: the removed bids' lots are back"
        );
    }
}

#[test]
fn a_walk_that_shares_the_step_limit_leaves_the_fill_behind_it_the_steps_it_has_left() {
    assert_eq!(WALLS_BEFORE_THE_FILL, 22);
    let walls = WALLS_BEFORE_THE_FILL;
    let (mut w, m, long, short) = walled(walls);
    w.max_steps = WALK_STEPS;

    let sold = place_within(&mut w, m, long, sale(MARK - 10, 10), SKIPS_A_STEP).unwrap();

    assert_eq!(
        sold.status,
        PlaceStatus::Filled,
        "ten bids held back at a quarter of a step, twelve walked at a twelfth, a step and a half filled"
    );
    assert_eq!(fills(&w), vec![(short, MARK - 10, 10)]);
    assert_eq!(
        w.markets[m].resting(Side::Bid).len(),
        walls,
        "an order that fills behind the bids it held back leaves them"
    );
}

#[test]
fn a_walk_that_shares_the_step_limit_stops_at_it_with_nothing_filled_and_removes_the_first_bids_it_held_back(
) {
    let walls = WALLS_BEFORE_THE_FILL + 1;
    let (mut w, m, long, short) = walled(walls);
    w.max_steps = WALK_STEPS;
    let bids = w.markets[m].resting(Side::Bid);
    let seats = w.seats.clone();

    let stopped = place_within(&mut w, m, long, sale(MARK - 10, 10), SKIPS_A_STEP).unwrap();

    assert_eq!(stopped.status, PlaceStatus::RemainderCancelledStepLimit);
    assert!(stopped.truncated);
    assert_eq!(sizes(&stopped), (0, 0, 10));
    assert!(w.fills.as_slice().is_empty());
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        bids[FIRED_ORDER_REMOVALS..],
        "the first ten it held back go, best first, as a fired close's would, and the rest stay as they were"
    );
    removed_as_cancelled(&w, m, &seats, &bids[..FIRED_ORDER_REMOVALS]);
    for seat in [long, short] {
        assert_eq!(w.seats[seat as usize], seats[seat as usize], "seat {seat}");
    }

    let free = place_within(&mut w, m, long, sale(MARK - 10, 10), 0).unwrap();
    assert_eq!(
        free.status,
        PlaceStatus::Filled,
        "skips free of the step limit walk the rest of the wall and fill"
    );
}

#[test]
fn under_a_stop_bids_walked_past_spend_the_walk_budget_and_not_the_step_limit() {
    let (mut w, m, long, short) = walled(2);
    let bids = w.markets[m].resting(Side::Bid);
    w.max_steps = 1;

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert!(!sold.truncated);
    assert_eq!(fills(&w), vec![(short, MARK - 10, 10)]);
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        bids[..2].to_vec(),
        "both flat bids stay on top in their time order"
    );
}

#[test]
fn under_a_stop_an_order_walks_past_the_whole_budget_and_fills_behind_it() {
    let (mut w, m, long, short) = walled(MAX_SKIPS);
    w.trading = Trading::Open;
    let four = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, four, MARK + 10, 4);
    w.place(m, four, post_only(Side::Bid, MARK, 10)).unwrap();
    w.trading = Trading::Stopped;
    let flat_bids = w.markets[m].resting(Side::Bid)[..MAX_SKIPS].to_vec();

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(fills(&w), vec![(four, MARK, 4), (short, MARK - 10, 6)]);
    let left = w.markets[m].resting(Side::Bid);
    assert_eq!(left[..MAX_SKIPS], flat_bids[..]);
    let behind: Vec<(u32, u64, u64)> = left[MAX_SKIPS..]
        .iter()
        .map(|order| (order.seat, order.price, order.remaining))
        .collect();
    assert_eq!(
        behind,
        vec![(four, MARK, 6), (short, MARK - 10, 4)],
        "the bid filled to its maker's flat behind the whole budget keeps the rest"
    );
}

#[test]
fn under_a_stop_the_order_that_would_skip_once_more_than_the_budget_ends_with_its_own_status_and_removes_the_first_it_held_back(
) {
    let (mut w, m, long, short) = walled(MAX_SKIPS + 1);
    let bids = w.markets[m].resting(Side::Bid);
    let seats = w.seats.clone();

    let stopped = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(stopped.status, PlaceStatus::RemainderCancelledWalkLimit);
    assert_eq!(stopped.status.code(), 9);
    assert!(stopped.truncated);
    assert_eq!(sizes(&stopped), (0, 0, 10));
    assert!(w.fills.as_slice().is_empty());
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        bids[FIRED_ORDER_REMOVALS..],
        "the first ten it held back go, as a fired close's would, and the rest stay as they were"
    );
    removed_as_cancelled(&w, m, &seats, &bids[..FIRED_ORDER_REMOVALS]);
    for seat in [long, short] {
        assert_eq!(w.seats[seat as usize], seats[seat as usize], "seat {seat}");
    }
}

#[test]
fn under_a_stop_bids_left_at_flat_by_earlier_exits_do_not_wall_the_next_exit() {
    let (mut w, m, long, _, _) = world();
    let first = short_by(&mut w, m, long, 1);
    let second = short_by(&mut w, m, long, 1);
    let deep = short_by(&mut w, m, long, 5);
    w.place(m, first, post_only(Side::Bid, MARK, 5)).unwrap();
    w.place(m, second, post_only(Side::Bid, MARK, 5)).unwrap();
    w.place(m, deep, post_only(Side::Bid, MARK - 10, 5))
        .unwrap();
    w.trading = Trading::Stopped;
    w.max_steps = 2;

    let mut exits = Vec::new();
    for _ in 0..3 {
        let sold = w.place(m, long, sale(MARK - 10, 1)).unwrap();
        exits.push((sold.status, fills(&w)));
    }

    assert_eq!(
        exits,
        vec![
            (PlaceStatus::Filled, vec![(first, MARK, 1)]),
            (PlaceStatus::Filled, vec![(second, MARK, 1)]),
            (PlaceStatus::Filled, vec![(deep, MARK - 10, 1)]),
        ],
        "the two bids left at flat makers are walked past and the third sale fills the short behind them"
    );
    assert_eq!(
        [base(&w, first, m), base(&w, second, m), base(&w, deep, m)],
        [0, 0, -4]
    );
    let left: Vec<(u32, u64, u64)> = w.markets[m]
        .resting(Side::Bid)
        .iter()
        .map(|order| (order.seat, order.price, order.remaining))
        .collect();
    assert_eq!(
        left,
        vec![(first, MARK, 4), (second, MARK, 4), (deep, MARK - 10, 4)]
    );
}

#[test]
fn under_a_stop_the_sellers_own_bid_is_still_cancelled_as_a_self_trade_first() {
    let (mut w, m, long, short, _) = world();
    w.place(m, long, post_only(Side::Bid, MARK, 2)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let mut open = w.clone();
    w.trading = Trading::Stopped;

    let stopped = w.place(m, long, sale(MARK - 10, 10)).unwrap();
    let opened = open.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(stopped, opened);
    assert_eq!(fills(&w), vec![(short, MARK - 10, 10)]);
    assert!(
        bids_of(&w, m, long).is_empty(),
        "the seller's own bid is gone"
    );
    assert_eq!(w.bytes(), open.bytes());
}

#[test]
fn under_a_stop_a_bid_that_takes_its_short_maker_exactly_flat_fills() {
    let (mut w, m, long, short, _) = world();
    w.place(m, short, post_only(Side::Bid, MARK, 10)).unwrap();
    w.trading = Trading::Stopped;

    let sold = w.place(m, long, sale(MARK, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::Filled);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!([base(&w, long, m), base(&w, short, m)], [0, 0]);
}

#[test]
fn with_the_stop_off_the_same_book_fills_in_price_and_time_order_as_an_ordinary_sale_does() {
    let (mut w, m, long, short, flat) = world();
    let four = short_by(&mut w, m, long, 4);
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, four, post_only(Side::Bid, MARK, 10)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let mut stopped = w.clone();
    stopped.trading = Trading::Stopped;
    let mut ordinary = w.clone();
    assert_eq!(w.trading, Trading::Open);

    let reduced = w.place(m, long, sale(MARK - 10, 14)).unwrap();
    let sold = ordinary
        .place(m, long, ioc(Side::Ask, MARK - 10, 14))
        .unwrap();

    assert_eq!(fills(&w), vec![(flat, MARK, 4), (four, MARK, 10)]);
    assert_eq!(
        [base(&w, flat, m), base(&w, four, m), base(&w, long, m)],
        [4, 6, 0],
        "outside a stop the flat seat buys and the short 4 ends long 6"
    );
    assert_eq!(reduced, sold);
    assert_eq!(w.bytes(), ordinary.bytes());

    let under_stop = stopped.place(m, long, sale(MARK - 10, 14)).unwrap();
    assert_eq!(sizes(&under_stop), (14, 0, 0));
    assert_eq!(
        fills(&stopped),
        vec![(four, MARK, 4), (short, MARK - 10, 10)]
    );
}

#[test]
fn while_the_exchange_takes_new_risk_the_same_sale_fills_the_bid_that_grows_its_maker() {
    let (mut w, m, long, _, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    assert_eq!(w.trading, Trading::Open);

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(sold.status, PlaceStatus::RemainderCancelled);
    assert_eq!(sizes(&sold), (4, 0, 6));
    assert_eq!([base(&w, long, m), base(&w, flat, m)], [6, 4]);
}

#[test]
fn a_reduce_only_market_stops_the_next_layouts_matching_whatever_the_exchange_does() {
    let mut active = perp_params(0);
    active.status = STATUS_ACTIVE;
    let mut restricted = active;
    restricted.status = STATUS_REDUCE_ONLY;

    assert_eq!(Trading::Open.on_market(&active), Trading::Open);
    assert_eq!(Trading::Stopped.on_market(&active), Trading::Stopped);
    assert_eq!(Trading::Open.on_market(&restricted), Trading::Stopped);
    assert_eq!(Trading::Stopped.on_market(&restricted), Trading::Stopped);
}

#[test]
fn on_a_reduce_only_market_a_stale_flat_bid_is_skipped_and_its_maker_never_grows() {
    let (mut w, m, long, short, flat) = world();
    w.place(m, flat, post_only(Side::Bid, MARK, 4)).unwrap();
    w.place(m, short, post_only(Side::Bid, MARK - 10, 10))
        .unwrap();
    let flat_bid = bids_of(&w, m, flat);
    w.markets[m].params.status = STATUS_REDUCE_ONLY;
    w.trading = Trading::Open.on_market(&w.markets[m].params);

    let sold = w.place(m, long, sale(MARK - 10, 10)).unwrap();

    assert_eq!(fills(&w), vec![(short, MARK - 10, 10)]);
    assert_eq!(sizes(&sold), (10, 0, 0));
    assert_eq!(base(&w, flat, m), 0, "the flat maker never grows");
    assert_eq!(w.markets[m].resting(Side::Bid), flat_bid);
}
