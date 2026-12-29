//! Fills on a perp whose mark is stale, as the next layout matches them
//! (`docs/next-layout/07-orders-seats-and-trader-calls.md`, R8): only reduce-only orders
//! reach the book then, and each of their fills may only shrink its maker, so no seat
//! takes on a position at a mark nobody has published lately.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

const LOTS: u64 = 10;
/// The steps the program gives an order on a market without an extension.
const ORDER_STEPS: u32 = 13;
const INSURANCE: u64 = 1_000_000;

/// The seat's `order` as `place_order_v4` places it: `ORDER_STEPS` steps, its skips
/// metered at `SKIPS_PER_STEP` a step (`place_order_within`).
fn place_metered(w: &mut World, m: usize, seat: u32, order: NewOrder) -> PlaceOutcome {
    let key = w.key(seat);
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: w.quote_ok,
        max_steps: ORDER_STEPS,
        markets: &risks,
        hash: sha,
    };
    let mut view = w.markets[m].as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let placed = place_order_within(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader { seat, owner: &key },
        &order,
        MinimumNotional::ClosingExempt,
        Trading::Open,
        SKIPS_PER_STEP,
        &mut w.fills,
    )
    .unwrap();
    w.check_invariants();
    placed
}

/// Two seats one trader holds the keys of, on a fresh mark: `long`, long `LOTS` at `MARK`
/// from `keeper`, and `flat`, which holds nothing and rests a bid of `LOTS` at `MARK` with
/// little more collateral than that bid needs.
struct TwoSeats {
    w: World,
    m: usize,
    long: u32,
    flat: u32,
    keeper: u32,
}

fn two_seats() -> TwoSeats {
    let mut w = World::new(10, 8);
    let m = w.add_market(free_perp());
    w.deposit(INSURANCE_SEAT, Asset::Collateral, INSURANCE)
        .unwrap();
    let keeper = funded(&mut w, 10_000_000);
    let long = funded(&mut w, 3_000);
    buy_from(&mut w, m, long, keeper, MARK, LOTS);
    let flat = funded(&mut w, 1_100);
    let bid = w.place(m, flat, limit(Side::Bid, MARK, LOTS)).unwrap();
    assert_eq!(bid.rested, LOTS);
    TwoSeats {
        w,
        m,
        long,
        flat,
        keeper,
    }
}

/// The feed of market `m` goes quiet past its `max_price_age`.
fn go_quiet(w: &mut World, m: usize) {
    w.now += w.markets[m].params.max_price_age + 1;
    assert!(!w.risks()[m].is_fresh(w.now), "the mark is stale");
}

#[test]
fn a_reduce_only_order_on_a_stale_mark_never_grows_its_maker() {
    let TwoSeats {
        mut w,
        m,
        long,
        flat,
        keeper,
    } = two_seats();
    go_quiet(&mut w, m);
    let book = w.markets[m].resting(Side::Bid);

    let sale = place_metered(&mut w, m, long, reduce_only(ioc(Side::Ask, MARK, LOTS)));

    let grown = w.slot(flat, m).base;
    w.set_price(m, MARK * 8 / 10);
    let paid = w
        .liquidate(m, keeper, flat, u64::MAX)
        .map_or(0, |taken| taken.insurance_paid);
    assert_eq!(
        (grown, paid, w.collateral(INSURANCE_SEAT)),
        (0, 0, INSURANCE as i64),
        "the flat seat takes nothing at the stale mark, so the next mark finds no loss on it for insurance to pay"
    );
    assert_eq!(sale.filled, 0);
    assert_eq!(
        w.markets[m].resting(Side::Bid),
        book,
        "the bid it skipped rests as it was"
    );
    assert_eq!(
        w.slot(long, m).base,
        LOTS as i64,
        "the loss stays with the long seat"
    );
    assert!(w.equity(long) > 0, "which its own collateral covers");
}

#[test]
fn a_reduce_only_order_on_a_stale_mark_still_fills_a_maker_it_shrinks_up_to_flat() {
    let TwoSeats {
        mut w,
        m,
        long,
        keeper,
        ..
    } = two_seats();
    let short = funded(&mut w, 1_000_000);
    buy_from(&mut w, m, keeper, short, MARK + 10, 4);
    w.place(m, short, limit(Side::Bid, MARK - 10, LOTS))
        .unwrap();
    go_quiet(&mut w, m);

    let sale = place_metered(
        &mut w,
        m,
        long,
        reduce_only(ioc(Side::Ask, MARK - 10, LOTS)),
    );

    assert_eq!(
        (sale.filled, w.slot(short, m).base),
        (4, 0),
        "past the flat seat's bid, the short maker buys back to flat and no further"
    );
    let left: Vec<(u32, u64)> = w.markets[m]
        .resting(Side::Bid)
        .iter()
        .map(|bid| (bid.seat, bid.remaining))
        .collect();
    assert!(
        left.contains(&(short, LOTS - 4)),
        "the rest of its bid stays resting"
    );
    assert_eq!(w.slot(long, m).base, (LOTS - 4) as i64);
}
