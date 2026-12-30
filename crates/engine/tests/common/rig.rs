//! The pool pages, overflow store, risks and call settings that the rigs with sidecar rows
//! and pool pages build their engine calls from.

use super::{sha, World};
use noirwire_orderbook_engine::*;

/// A page of `slots` slots with no kind limit and no reserve.
pub fn page(slots: u32) -> Vec<u64> {
    let bytes = Pool::byte_len(slots as usize).unwrap();
    let mut storage = vec![0u64; bytes / 8];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage)).unwrap();
    pool.grow(slots).unwrap();
    pool.set_limits(u32::MAX, u32::MAX);
    storage
}

/// The store over the rows and the pages, page 1 first, with the group waits known and
/// none of them waiting.
pub fn store<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
) -> OverflowStore<'a> {
    store_with(rows, pages, undo, Some(GroupWaits::known(0)))
}

/// The store over the rows and the pages, page 1 first, with `waits` set when given.
pub fn store_with<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
    waits: Option<GroupWaits>,
) -> OverflowStore<'a> {
    let mut supplied = pages
        .iter_mut()
        .map(|page| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()));
    let pages: [Option<&mut [u8]>; HOME_PAGES] = core::array::from_fn(|_| supplied.next());
    let mut store = OverflowStore::new(rows, pages, undo).unwrap();
    if let Some(waits) = waits {
        store.set_group_waits(waits);
    }
    store
}

/// Every market's risk at its market id.
pub fn risks_of(w: &World) -> Vec<MarketRisk> {
    let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
    for market in &w.markets {
        risks[usize::from(market.params.market_id)] =
            MarketRisk::new(&market.params, &market.price, &market.book);
    }
    risks
}

/// A call at `now` on an exchange that is not paused, with the quote guard passing.
pub fn env_of(now: i64, risks: &[MarketRisk]) -> Env<'_> {
    Env {
        now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: risks,
        hash: sha,
    }
}

/// Seat `seat` with its overflow positions, read from copies of the rows and the pages, so
/// the read leaves the rig as it was.
pub fn wide_in(w: &World, rows: &[u8], pages: &[Vec<u64>], undo: &[BodyUndo], seat: u32) -> Wide {
    let mut rows = rows.to_vec();
    let mut pages = pages.to_vec();
    let mut undo = undo.to_vec();
    let store = store_with(&mut rows, &mut pages, &mut undo, None);
    let stored = w.seats[seat as usize];
    Wide {
        overflow: store.load(seat, &stored).unwrap(),
        ..Wide::inline(stored)
    }
}
