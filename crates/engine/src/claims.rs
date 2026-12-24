//! docs/next-layout/07-orders-seats-and-trader-calls.md 3.4.1: which orders may claim a
//! market slot, and so need the `new_claims` gate before anything else is checked.

use crate::error::EngineResult;
use crate::overflow::{wide_of, OverflowStore};
use crate::seats::seat_if_open;
use crate::state::{MarketParams, Seat, KIND_PERP};

/// Whether an order of seat `seat_index` on `market` may claim a slot: it is a perp order,
/// it is not reduce-only, and the seat holds no slot of the market, inline or in the pool.
/// Such an order is the one the matching would give a slot to, filled or resting. A seat
/// that holds the market's slot already, whatever the slot holds, claims nothing, and a
/// reduce-only order never claims. With the pool, `overflow`, a slot in the pool counts;
/// without it a seat that holds a pool position is `ChainIncomplete`, so leaving the pool
/// out never makes a claim look like none. A seat that is not open is `SeatNotOpen`.
pub fn order_may_claim(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    seat_index: u32,
    market: &MarketParams,
    reduce_only: bool,
) -> EngineResult<bool> {
    if market.kind != KIND_PERP || reduce_only {
        return Ok(false);
    }
    holds_no_slot(seats, overflow, seat_index, market.market_id)
}

/// Whether open seat `seat_index` holds no slot of `market`, inline or in the pool: what
/// makes an order or an isolation of the market claim one. Without the pool a seat that
/// holds a pool position is `ChainIncomplete`; a seat that is not open is `SeatNotOpen`.
pub(crate) fn holds_no_slot(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    seat_index: u32,
    market: u8,
) -> EngineResult<bool> {
    let seat = seat_if_open(seats, seat_index)?;
    let held = wide_of(seat_index, seat, overflow)?.holds_slot(usize::from(market))?;
    Ok(!held)
}
