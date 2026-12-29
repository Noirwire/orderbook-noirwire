use bytemuck::Zeroable;

use crate::error::{EngineError, EngineResult};
use crate::math::{base_atoms, credit, debit};
use crate::overflow::Wide;
use crate::shared_fill::end_shared_order;
use crate::state::{MarketKind, MarketParams, Order, Side};

/// RULES 4: whether a taker with this limit price trades against a resting price.
pub(crate) fn crosses(taker_side: Side, limit: u64, resting: u64) -> bool {
    match taker_side {
        Side::Bid => resting <= limit,
        Side::Ask => resting >= limit,
    }
}

/// RULES 3.8: whether a new order's price is strictly better than a resting price on
/// its own side, so that it may evict that order from a full side.
fn improves_on(side: Side, price: u64, resting: u64) -> bool {
    match side {
        Side::Bid => price > resting,
        Side::Ask => price < resting,
    }
}

/// RULES 3.8: the index of the order a new order evicts from a full side. The first
/// dead order, worst first, wherever it sits: one that `is_dead` names, which is an
/// expired order or one whose owner may no longer make on the market; else the worst
/// order, at index 0, when the new price is strictly better than its price.
pub(crate) fn eviction_index(
    live: &[Order],
    side: Side,
    price: u64,
    mut is_dead: impl FnMut(&Order) -> EngineResult<bool>,
) -> EngineResult<Option<usize>> {
    for (position, order) in live.iter().enumerate() {
        if is_dead(order)? {
            return Ok(Some(position));
        }
    }
    Ok(live
        .first()
        .filter(|worst| improves_on(side, price, worst.price))
        .map(|_| 0))
}

/// RULES 4: where a new order goes so the side stays sorted worst first. The new order
/// has the highest sequence, so it sits below every older order at the same price.
pub(crate) fn insert_index(live: &[Order], side: Side, price: u64) -> usize {
    match side {
        Side::Bid => live.partition_point(|order| order.price < price),
        Side::Ask => live.partition_point(|order| order.price > price),
    }
}

pub(crate) fn insert_at(orders: &mut [Order], len: usize, index: usize, order: Order) {
    let window = len
        .checked_add(1)
        .and_then(|end| orders.get_mut(index..end));
    if let Some(window) = window {
        if !window.is_empty() {
            window.rotate_right(1);
        }
        if let Some(first) = window.first_mut() {
            *first = order;
        }
    }
}

/// RULES 3.8: drops the order at `removed` from a full side and puts `order` at `index`
/// of the orders that remain, moving only the orders between the two.
pub(crate) fn replace_at(orders: &mut [Order], removed: usize, index: usize, order: Order) {
    if removed < index {
        let window = index
            .checked_add(1)
            .and_then(|end| orders.get_mut(removed..end));
        if let Some(window) = window {
            window.rotate_left(1);
            if let Some(last) = window.last_mut() {
                *last = order;
            }
        }
    } else {
        let window = removed
            .checked_add(1)
            .and_then(|end| orders.get_mut(index..end));
        if let Some(window) = window {
            window.rotate_right(1);
            if let Some(first) = window.first_mut() {
                *first = order;
            }
        }
    }
}

pub(crate) fn remove_at(orders: &mut [Order], len: usize, index: usize) {
    if let Some(window) = orders.get_mut(index..len) {
        if !window.is_empty() {
            window.rotate_left(1);
        }
        if let Some(last) = window.last_mut() {
            *last = Order::zeroed();
        }
    }
}

pub(crate) fn truncate(orders: &mut [Order], len: usize, keep: usize) {
    if let Some(tail) = orders.get_mut(keep..len) {
        tail.fill(Order::zeroed());
    }
}

/// Removes every order of `seat` at or above `from`, keeping the rest in order.
/// Nothing below `from` moves, and each run of kept orders between two removed
/// ones moves down in one copy, so against a full side the work is one scan and
/// at most one copy per removed order.
pub(crate) fn remove_seat_orders(orders: &mut [Order], len: usize, seat: u32, from: usize) {
    let Some(live) = orders.get_mut(..len) else {
        return;
    };
    let start = from.min(live.len());
    let mut kept = start;
    let mut run = start;
    for read in start..live.len() {
        if live.get(read).is_some_and(|order| order.seat == seat) {
            kept = move_run(live, run..read, kept);
            run = read.saturating_add(1);
        }
    }
    kept = move_run(live, run..live.len(), kept);
    if let Some(tail) = live.get_mut(kept..) {
        tail.fill(Order::zeroed());
    }
}

/// Moves the orders in `run` down to start at `to` and returns where the next run goes.
fn move_run(live: &mut [Order], run: core::ops::Range<usize>, to: usize) -> usize {
    let moved = run.len();
    if moved > 0 && run.start != to {
        live.copy_within(run, to);
    }
    to.saturating_add(moved)
}

/// Whether the order of `seq` still rests for `seat` at `price` among `live`, the live
/// orders of side `side`: it is there and has not expired at `now`. A side is sorted worst
/// first and, within a price, newest first (`insert_index`), and no operation reprices an
/// order, so its price and sequence find it by binary search.
pub(crate) fn parent_rests(
    live: &[Order],
    side: Side,
    price: u64,
    seq: u64,
    seat: u32,
    now: i64,
) -> bool {
    let at = live.partition_point(|order| {
        improves_on(side, price, order.price) || (order.price == price && order.sequence > seq)
    });
    live.get(at).is_some_and(|order| {
        order.price == price
            && order.sequence == seq
            && order.seat == seat
            && !order.is_expired(now)
    })
}

pub(crate) fn find_by_sequence(live: &[Order], sequence: u64) -> Option<(usize, Order)> {
    live.iter()
        .position(|order| order.sequence == sequence)
        .and_then(|position| live.get(position).map(|order| (position, *order)))
}

/// RULES 5: on cancel or end of an order, whatever it still has locked returns to
/// `available`. For a perp order the open lots stop counting toward initial margin.
pub(crate) fn release_order(
    seat: &mut Wide,
    params: &MarketParams,
    side: Side,
    order: &Order,
) -> EngineResult<()> {
    let market = usize::from(params.market_id);
    if order.is_shared() {
        return end_shared_order(seat, market);
    }
    match (params.kind()?, side) {
        (MarketKind::Spot, Side::Bid) => {
            let quote = seat.seat.token_mut(params.quote_token)?;
            let amount = u128::from(order.locked);
            debit(&mut quote.locked, amount, EngineError::InvariantBroken)?;
            credit(&mut quote.available, amount)?;
        }
        (MarketKind::Spot, Side::Ask) => {
            let base = seat.seat.token_mut(params.base_token)?;
            let amount = base_atoms(order.remaining, params.base_lot)?;
            debit(&mut base.locked, amount, EngineError::InvariantBroken)?;
            credit(&mut base.available, amount)?;
        }
        (MarketKind::Perp, Side::Bid) => {
            let slot = seat.slot_mut(market)?;
            slot.open_bid_lots = slot
                .open_bid_lots
                .checked_sub(order.remaining)
                .ok_or(EngineError::InvariantBroken)?;
        }
        (MarketKind::Perp, Side::Ask) => {
            let slot = seat.slot_mut(market)?;
            slot.open_ask_lots = slot
                .open_ask_lots
                .checked_sub(order.remaining)
                .ok_or(EngineError::InvariantBroken)?;
        }
    }
    close_order_slot(seat, market)
}

pub(crate) fn close_order_slot(seat: &mut Wide, market: usize) -> EngineResult<()> {
    let open = seat.open_order_count_mut(market)?;
    *open = open.checked_sub(1).ok_or(EngineError::InvariantBroken)?;
    Ok(())
}

/// Releases up to `budget` orders of `seat`, best first, and reports the lowest index
/// released so the book can drop exactly those orders once the call is certain to succeed.
pub(crate) fn release_seat_orders(
    seat: &mut Wide,
    params: &MarketParams,
    side: Side,
    live: &[Order],
    seat_index: u32,
    budget: usize,
) -> EngineResult<SeatRelease> {
    let mut release = SeatRelease {
        from: live.len(),
        released: 0,
    };
    for (position, order) in live.iter().enumerate().rev() {
        if release.released >= budget {
            break;
        }
        if order.seat == seat_index {
            release_order(seat, params, side, order)?;
            release.from = position;
            release.released = release
                .released
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?;
        }
    }
    Ok(release)
}

#[derive(Clone, Copy)]
pub(crate) struct SeatRelease {
    pub(crate) from: usize,
    pub(crate) released: usize,
}

/// The answer `parent_rests` must give, read from every order of the side.
#[cfg(any(test, kani))]
fn scan_rests(live: &[Order], price: u64, seq: u64, seat: u32, now: i64) -> bool {
    live.iter().any(|order| {
        order.price == price
            && order.sequence == seq
            && order.seat == seat
            && !order.is_expired(now)
    })
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]
mod tests {
    extern crate std;

    use std::format;

    use proptest::prelude::*;

    use super::*;
    use crate::orders::Passed;

    const CAPACITY: usize = 8;
    const SEATS: u32 = 3;

    #[derive(Clone, Debug)]
    enum Step {
        Place { price: u64, expiry: i64, seat: u32 },
        Cancel(usize),
        CancelSeat(u32),
        Fill(usize),
        Match { met: u32, passed: u16 },
        Wait(i64),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            6 => (1u64..6, prop_oneof![Just(0i64), 1i64..40], 0..SEATS)
                .prop_map(|(price, expiry, seat)| Step::Place { price, expiry, seat }),
            1 => (0..CAPACITY).prop_map(Step::Cancel),
            1 => (0..SEATS).prop_map(Step::CancelSeat),
            1 => (0..CAPACITY).prop_map(Step::Fill),
            2 => (1u32..6, any::<u16>()).prop_map(|(met, passed)| Step::Match { met, passed }),
            1 => (1i64..8).prop_map(Step::Wait),
        ]
    }

    struct Held {
        side: Side,
        orders: [Order; CAPACITY],
        len: usize,
        now: i64,
        next_seq: u64,
    }

    impl Held {
        fn live(&self) -> &[Order] {
            &self.orders[..self.len]
        }

        fn run(&mut self, step: &Step) {
            match *step {
                Step::Place {
                    price,
                    expiry,
                    seat,
                } => self.place(price, expiry, seat),
                Step::Cancel(at) if at < self.len => {
                    remove_at(&mut self.orders, self.len, at);
                    self.len -= 1;
                }
                Step::CancelSeat(seat) => {
                    let kept = self.live().iter().filter(|order| order.seat != seat);
                    let kept = kept.count();
                    remove_seat_orders(&mut self.orders, self.len, seat, 0);
                    self.len = kept;
                }
                Step::Fill(at) if at < self.len => {
                    self.orders[at].remaining = (self.orders[at].remaining / 2).max(1);
                }
                Step::Match { met, passed } => self.matched(met as usize, passed),
                Step::Wait(seconds) => self.now += seconds,
                Step::Cancel(_) | Step::Fill(_) => {}
            }
        }

        fn place(&mut self, price: u64, expiry: i64, seat: u32) {
            let order = Order {
                price,
                remaining: 8,
                sequence: self.next_seq,
                expiry: if expiry == 0 { 0 } else { self.now + expiry },
                seat,
                ..Order::zeroed()
            };
            self.next_seq += 1;
            let index = insert_index(self.live(), self.side, price);
            if self.len < CAPACITY {
                insert_at(&mut self.orders, self.len, index, order);
                self.len += 1;
                return;
            }
            let now = self.now;
            let evicted = eviction_index(self.live(), self.side, price, |resting| {
                Ok(resting.is_expired(now))
            })
            .unwrap();
            if let Some(removed) = evicted {
                let index = if removed < index { index - 1 } else { index };
                replace_at(&mut self.orders, removed, index, order);
            }
        }

        /// A match that meets the best `met` orders, leaves those whose bit is set in
        /// `passed` and removes the others.
        fn matched(&mut self, met: usize, passed: u16) {
            let met = met.min(self.len);
            let unreached = self.len - met;
            let mut kept = Passed::default();
            let mut count = 0;
            for depth in 0..met {
                if passed & (1 << depth) != 0 {
                    kept.keep(depth as u32).unwrap();
                    count += 1;
                }
            }
            kept.restore(&mut self.orders, self.len, unreached, &[])
                .unwrap();
            truncate(&mut self.orders, self.len, unreached + count);
            self.len = unreached + count;
        }
    }

    proptest! {
        #[test]
        fn the_parent_search_answers_as_a_scan_of_the_side_does(
            bid in any::<bool>(),
            steps in prop::collection::vec(step(), 1..80),
            queries in prop::collection::vec((0u64..7, 0u64..80, 0..SEATS), 8),
        ) {
            let mut held = Held {
                side: if bid { Side::Bid } else { Side::Ask },
                orders: [Order::zeroed(); CAPACITY],
                len: 0,
                now: 100,
                next_seq: 1,
            };
            for step in &steps {
                held.run(step);
                let (live, side, now) = (held.live(), held.side, held.now);
                for order in live {
                    prop_assert_eq!(
                        parent_rests(live, side, order.price, order.sequence, order.seat, now),
                        !order.is_expired(now)
                    );
                }
                for &(price, seq, seat) in &queries {
                    prop_assert_eq!(
                        parent_rests(live, side, price, seq, seat, now),
                        scan_rests(live, price, seq, seat, now)
                    );
                }
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const ORDERS: usize = 4;

    /// Any order, on any side sorted as `insert_index` keeps it: worst first and, within a
    /// price, newest first.
    #[kani::proof]
    #[kani::unwind(6)]
    fn the_parent_search_finds_an_order_exactly_when_a_scan_does() {
        let side = if kani::any() { Side::Bid } else { Side::Ask };
        let len: usize = kani::any();
        kani::assume(len <= ORDERS);
        let mut orders = [Order::zeroed(); ORDERS];
        for order in orders.iter_mut() {
            order.price = kani::any();
            order.sequence = kani::any();
            order.seat = kani::any();
            order.expiry = kani::any();
        }
        for at in 1..len {
            let (worse, better) = (orders[at - 1], orders[at]);
            kani::assume(
                improves_on(side, better.price, worse.price)
                    || (better.price == worse.price && worse.sequence > better.sequence),
            );
        }
        let (price, seq, seat, now) = (kani::any(), kani::any(), kani::any(), kani::any());
        let live = &orders[..len];
        let rests = parent_rests(live, side, price, seq, seat, now);
        assert_eq!(rests, scan_rests(live, price, seq, seat, now));
        kani::cover!(rests);
        kani::cover!(!rests);
    }
}
