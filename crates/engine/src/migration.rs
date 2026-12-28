//! The move of an exchange from the current layout to the next
//! (docs/next-layout/06-cutover-gates-and-instruction-index.md, 9.6).
//!
//! The next layout keeps the ledger, every market, book and price where they are and
//! reads them as the current layout wrote them. So every seat's collateral, balances,
//! positions and resting orders, the fee and insurance seats, and each market's funding
//! index and open interest are carried by being left as they are, byte for byte: no step
//! of the move writes any of them. What the move writes is new, and this module holds the
//! rules it is checked by.
//!
//! - Every take profit and stop loss of the current layout is dropped while the exchange
//!   is frozen, `clear_triggers` a few seats at a time, as a cancel drops each one. The
//!   next layout reads none of them, and no call can set one while frozen.
//! - The census reads every seat once while the exchange is frozen, in calls of any size.
//!   It refuses a seat the next layout would read differently and sums what custody owes
//!   the seats in the mark-free form (file 02, 2.2, I1'), with the collateral, the fee and
//!   insurance seats and each market's long and short lots, which must equal the market's
//!   open interest. The census is kept where only the program reads it, like the ledger
//!   it sums; the record shows how far it has read and whether it ended.
//! - The record of the move keeps what each step found since the freeze, and
//!   `Migration::require_switch` refuses the switch to the next layout unless every
//!   account it reads is there at the size the ledger needs, the meter holds exactly what
//!   the census found, custody covers it and the exchange is still paused.

use bytemuck::{Pod, Zeroable};

use crate::error::{EngineError, EngineResult};
use crate::exits::EXITS_PER_POSITION;
use crate::math::{add, mul, sub};
use crate::meter::Meter;
use crate::overflow::HOME_PAGES;
use crate::state::{PerpSlot, Seat, FEE_SEAT, INSURANCE_SEAT, MARKETS};
use crate::triggers::{Kind, TriggerBook, TriggerResult, SWEEP_MAX_HEAP_CHANGES};

/// The most seats one count call reads. Derived, not measured: a seat costs its four
/// positions in 128-bit arithmetic and two trigger lookups a perp market, a few hundred
/// compute units, so 1,024 a call stays well inside one transaction.
pub const COUNT_SEATS_PER_CALL: u16 = 1_024;

/// The seats one clearing call reads on one perp market's trigger book. A seat holds at
/// most a take profit and a stop loss, each taken out of one heap, so a call makes at
/// most as many heap changes as one sweep call of the current layout does.
pub const CLEAR_SEATS_PER_CALL: u32 = 32;

const _: () = assert!(CLEAR_SEATS_PER_CALL * 2 == SWEEP_MAX_HEAP_CHANGES);

/// `Migration::steps`: the root record exists, with the masks of every market.
pub const STEP_ROOT4: u8 = 1;
/// The next layout's statistics exist and hold the current layout's, column for column.
pub const STEP_STATS4: u8 = 1 << 1;
/// The deposit cursor exists, as a new cursor.
pub const STEP_CURSOR: u8 = 1 << 2;
/// The sidecar is ready with a row for every seat, and the pool is on.
pub const STEP_SIDECAR: u8 = 1 << 3;
/// The meter exists and holds what the census found.
pub const STEP_METER: u8 = 1 << 4;
/// Every bit of `Migration::steps`.
pub const STEPS_ALL: u8 = STEP_ROOT4 | STEP_STATS4 | STEP_CURSOR | STEP_SIDECAR | STEP_METER;
/// `Migration::risk_pages` once all seven pages exist.
pub const RISK_PAGES_ALL: u8 = 0x7F;
/// `Migration::pool_pages` once pages 1 to 8 hold their reserves.
pub const POOL_PAGES_ALL: u16 = 0x01FE;

const _: () = assert!(HOME_PAGES == 8);

/// The funding index of each market of the current layout whose seats may hold a
/// position, by market id: `Some` for a perp market, `None` for any other id.
pub type FundingIndices = [Option<i64>; MARKETS];

/// The open interest of each perp market of the current layout, by market id, `None` for
/// any other id.
pub type OpenInterest = [Option<u64>; MARKETS];

/// What the census has read: every seat from 0 up to `cursor`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Census {
    /// I1' over the seats read, an i128, little endian.
    owed: [u8; 16],
    /// The collateral of the seats read, an i128, little endian.
    collateral: [u8; 16],
    /// The fee seat's collateral, once it is read.
    pub fees: i64,
    /// The insurance seat's collateral, once it is read.
    pub insurance: i64,
    /// Lots held long, per market.
    pub long: [u64; MARKETS],
    /// Lots held short, per market.
    pub short: [u64; MARKETS],
    /// The next seat the census reads.
    pub cursor: u32,
    /// The seats it reads: every seat of the ledger at the freeze.
    pub seats: u32,
    /// Seats read that are open.
    pub open_seats: u32,
    /// Positions read: market slots whose size is not zero.
    pub positions: u32,
    /// Resting orders the seats read count on their slots.
    pub orders: u32,
    /// One once the census has read the last seat and its lots agree with every book.
    pub finished: u32,
}

/// The length of `Census`.
pub const CENSUS_LEN: usize = 200;

const _: () = assert!(core::mem::size_of::<Census>() == CENSUS_LEN);

/// Refuses with `MigrationSeatUnconvertible` a seat whose bytes the next layout reads and
/// the current layout never writes: an overflow count (byte 122) or an isolated slot
/// (byte 123). The current layout keeps both zero, so this refuses only a seat that is
/// not what the current layout wrote.
pub fn require_convertible(seat: &Seat) -> EngineResult<()> {
    if seat.overflow_count != 0 || seat.isolated != 0 {
        return Err(EngineError::MigrationSeatUnconvertible);
    }
    Ok(())
}

const KINDS: [Kind; 2] = [Kind::TakeProfit, Kind::StopLoss];

/// Whether `seat` holds a take profit or a stop loss in `book`, live or dead.
fn holds_trigger(book: &TriggerBook<'_>, seat: u32) -> bool {
    KINDS.iter().any(|kind| book.record(seat, *kind).is_some())
}

/// Refuses with `MigrationTriggersLive` when `seat` holds a take profit or a stop loss in
/// `book`. The next layout reads no record of the current one, so a record left set at
/// the switch would stop protecting its position without its owner being told.
pub fn require_no_trigger(book: &TriggerBook<'_>, seat: u32) -> EngineResult<()> {
    if holds_trigger(book, seat) {
        return Err(EngineError::MigrationTriggersLive);
    }
    Ok(())
}

/// Drops every take profit and stop loss the seats from `from` up to `to` hold in `book`,
/// live or dead, as a cancel drops each one: out of its heap, the record zeroed and its
/// version moved on. A record holds no money and no seat is read or written, so nothing
/// a seat holds changes. A seat past the book's slots holds none. Returns the records
/// dropped; a second call over the same seats drops none.
pub fn clear_triggers(book: &mut TriggerBook<'_>, from: u32, to: u32) -> TriggerResult<u32> {
    let mut dropped = 0u32;
    for seat in from..to {
        let held = KINDS
            .iter()
            .filter(|kind| book.record(seat, **kind).is_some())
            .count();
        if held > 0 {
            book.clear_seat(seat)?;
            dropped = dropped.saturating_add(u32::try_from(held).unwrap_or(u32::MAX));
        }
    }
    Ok(dropped)
}

/// The seats of a ledger of `seats` whose home is pool page `page`, 1 to 8: seat `s`'s
/// home is `1 + s % 8`. Each may take one slot from the page's reserve at a time (file 01,
/// 9.6), so a reserve of this many never runs out. `MigrationReserveShort` for a page
/// outside 1 to 8.
pub fn homed_seats(page: u32, seats: u32) -> EngineResult<u32> {
    let pages = u32::try_from(HOME_PAGES).map_err(|_| EngineError::MathOverflow)?;
    let at = page
        .checked_sub(1)
        .filter(|at| *at < pages)
        .ok_or(EngineError::MigrationReserveShort)?;
    let whole = seats.checked_div(pages).ok_or(EngineError::MathOverflow)?;
    let rest = seats.checked_rem(pages).ok_or(EngineError::MathOverflow)?;
    whole
        .checked_add(u32::from(at < rest))
        .ok_or(EngineError::MathOverflow)
}

/// The heap entries a perp market needs for a ledger of `seats`: a take profit and a stop
/// loss a seat, so no seat's pair is ever refused for room.
pub fn heap_entries_needed(seats: u32) -> u64 {
    u64::from(seats).saturating_mul(u64::from(EXITS_PER_POSITION))
}

impl Census {
    /// A census of a ledger of `seats`, with nothing read.
    pub fn new(seats: u32) -> Census {
        Census {
            seats,
            ..Zeroable::zeroed()
        }
    }

    /// I1' over the seats read so far.
    pub fn owed(&self) -> i128 {
        i128::from_le_bytes(self.owed)
    }

    /// The collateral of the seats read so far, the fee and insurance seats included.
    pub fn collateral(&self) -> i128 {
        i128::from_le_bytes(self.collateral)
    }

    pub fn is_finished(&self) -> bool {
        self.finished != 0
    }

    /// Reads `seat`, the one at `cursor`, with every market of the current layout
    /// (`markets`, a bit per market id, as the root record step found them), the funding
    /// index of each perp market and the exchange's collateral token: adds its collateral,
    /// its balance of that token, available and locked, and for each position
    /// `quote - base * (F - checkpoint)` to what is owed, and its lots to its market's
    /// side. A slot a spot order left tagged holds nothing a perp slot holds, and only its
    /// resting orders are counted; its locks are in the seat's token balances. A seat the
    /// next layout would read differently, a tag that names no market of `markets` (even
    /// on a slot holding nothing), or a slot of a market that is not a perp holding
    /// anything a perp slot holds, is `MigrationSeatUnconvertible`; a census that has read
    /// its last seat is `MigrationStepOrder`. A refused read changes nothing.
    pub fn read(
        &mut self,
        seat: &Seat,
        markets: u8,
        funding: &FundingIndices,
        collateral_token: usize,
    ) -> EngineResult<()> {
        if self.is_finished() || self.cursor >= self.seats {
            return Err(EngineError::MigrationStepOrder);
        }
        require_convertible(seat)?;
        let mut next = *self;
        let balance = seat
            .spot
            .get(collateral_token)
            .ok_or(EngineError::InvalidMarketParams)?;
        let mut owed = add(i128::from(seat.collateral), i128::from(balance.available))?;
        owed = add(owed, i128::from(balance.locked))?;
        let slots = seat
            .perp
            .iter()
            .zip(seat.slot_markets.iter().zip(seat.slot_orders.iter()));
        for (slot, (tag, orders)) in slots {
            let Some(market) = tag.checked_sub(1).map(usize::from) else {
                continue;
            };
            let index = match funding.get(market) {
                Some(Some(index)) => *index,
                Some(None) if *slot == PerpSlot::zeroed() && names(markets, market) => {
                    next.orders = next
                        .orders
                        .checked_add(u32::from(*orders))
                        .ok_or(EngineError::MathOverflow)?;
                    continue;
                }
                _ => return Err(EngineError::MigrationSeatUnconvertible),
            };
            let moved = sub(i128::from(index), i128::from(slot.funding_checkpoint))?;
            let pending = mul(i128::from(slot.base), moved)?;
            owed = add(owed, sub(i128::from(slot.quote), pending)?)?;
            let side = if slot.base > 0 {
                next.long.get_mut(market)
            } else {
                next.short.get_mut(market)
            }
            .ok_or(EngineError::MigrationSeatUnconvertible)?;
            *side = side
                .checked_add(slot.base.unsigned_abs())
                .ok_or(EngineError::MathOverflow)?;
            if slot.base != 0 {
                next.positions = next
                    .positions
                    .checked_add(1)
                    .ok_or(EngineError::MathOverflow)?;
            }
            next.orders = next
                .orders
                .checked_add(u32::from(*orders))
                .ok_or(EngineError::MathOverflow)?;
        }
        next.owed = add(self.owed(), owed)?.to_le_bytes();
        next.collateral = add(self.collateral(), i128::from(seat.collateral))?.to_le_bytes();
        match self.cursor {
            FEE_SEAT => next.fees = seat.collateral,
            INSURANCE_SEAT => next.insurance = seat.collateral,
            _ => {}
        }
        if seat.is_open() {
            next.open_seats = next
                .open_seats
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?;
        }
        next.cursor = self
            .cursor
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
        *self = next;
        Ok(())
    }

    /// Ends the census once every seat is read: in every market the long lots must equal
    /// the short lots and the market's open interest (none for an id that is not a perp),
    /// else `MigrationSumMismatch`, which a negative or oversized total owed is too.
    /// Returns what custody owes the seats. Before the last seat, or a second time, it is
    /// `MigrationStepOrder`. A refused end changes nothing.
    pub fn finish(&mut self, open_interest: &OpenInterest) -> EngineResult<u64> {
        if self.is_finished() || self.cursor != self.seats {
            return Err(EngineError::MigrationStepOrder);
        }
        let sides = self.long.iter().zip(self.short.iter());
        for ((long, short), held) in sides.zip(open_interest.iter()) {
            if long != short || *long != held.unwrap_or(0) {
                return Err(EngineError::MigrationSumMismatch);
            }
        }
        let booked = u64::try_from(self.owed()).map_err(|_| EngineError::MigrationSumMismatch)?;
        self.finished = 1;
        Ok(booked)
    }
}

/// The record of the move, after its account header: what each step found since the
/// last freeze. Only the steps of the move write it, and only while the exchange is
/// frozen, when nothing else can change what they found. Anyone may read it, so it holds
/// nothing the sealed ledger hides: how far the census has read and whether it ended, not
/// what it summed; `booked` is what the meter publishes once it is written.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Migration {
    /// How many times the exchange has been frozen for the move.
    pub freezes: u32,
    /// The ledger's seats at the freeze.
    pub seats: u32,
    /// The current layout's perp markets at the freeze, as the exchange lists them.
    pub perps: u8,
    /// `STEP_*` bits of the steps done since the freeze.
    pub steps: u8,
    /// Bit `p` set: risk page `p` exists.
    pub risk_pages: u8,
    /// Bit `m` set: perp market `m`'s heap holds two entries a seat.
    pub heaps: u8,
    /// Bit `m` set: perp market `m` has its extension.
    pub exts: u8,
    /// Every market of the current layout, by id, as the root record step found them.
    pub markets: u8,
    /// Bit `p` set: pool page `p` holds its reserve.
    pub pool_pages: u16,
    /// The sidecar's rows once it is ready.
    pub sidecar_rows: u32,
    /// The next seat the census reads.
    pub counted: u32,
    /// What custody owes the seats, as the census found it.
    pub booked: u64,
    /// Each perp market's heap capacity, as the heap step last wrote it: zero until the
    /// heap step runs for the market after the freeze.
    pub heap_capacity: [u32; MARKETS],
    /// Pool page `p`'s capacity at index `p - 1`.
    pub page_capacity: [u32; HOME_PAGES],
    /// Pool page `p`'s reserve at index `p - 1`.
    pub page_reserve: [u32; HOME_PAGES],
    /// The next seat whose take profit and stop loss the clearing step drops, per market.
    pub cleared_to: [u32; MARKETS],
    /// Bit `m` set: perp market `m`'s trigger book holds no record of any seat.
    pub cleared: u8,
    /// One once the census has read the last seat and its lots agree with every book.
    pub finished: u8,
    pub reserved: [u8; 6],
}

/// The length of `Migration`.
pub const MIGRATION_LEN: usize = 168;

const _: () = assert!(core::mem::size_of::<Migration>() == MIGRATION_LEN);

/// What the switch reads besides the record: the exchange, the root record, the meter and
/// custody, as they are at the switch.
#[derive(Clone, Copy, Debug)]
pub struct Switch<'a> {
    pub paused: bool,
    /// The ledger's seats now.
    pub seats: u32,
    /// The current layout's perp markets now, as the exchange lists them.
    pub perps: u8,
    pub created_mask: u64,
    pub perp_mask: u64,
    pub market_ext_mask: u64,
    pub gates: u32,
    /// Whether the pool is on: every page ready and the sidecar complete.
    pub pool_on: bool,
    /// Each market's heap capacity as the root record publishes it.
    pub published_heaps: [u32; MARKETS],
    pub meter: &'a Meter,
    /// The collateral token's custody balance.
    pub custody: u64,
}

/// A layout's public statistics: the order and fill counts and its volume and open
/// interest columns, one a market id.
#[derive(Clone, Copy, Debug)]
pub struct Counters<'a> {
    pub orders: u64,
    pub fills: u64,
    pub volume: &'a [u64],
    pub open_interest: &'a [u64],
}

/// Refuses with `MigrationSumMismatch` unless `next` holds `current`'s counts and each of
/// its columns at the same market id, every column past them zero.
pub fn require_stats_carried(current: &Counters<'_>, next: &Counters<'_>) -> EngineResult<()> {
    let carried = |old: &[u64], new: &[u64]| {
        new.len() >= old.len()
            && new
                .iter()
                .zip(old.iter().chain(core::iter::repeat(&0)))
                .all(|(new, old)| new == old)
    };
    let same = current.orders == next.orders
        && current.fills == next.fills
        && carried(current.volume, next.volume)
        && carried(current.open_interest, next.open_interest);
    if !same {
        return Err(EngineError::MigrationSumMismatch);
    }
    Ok(())
}

/// The meter the move writes for `booked` and `cap`: `booked`, its baseline and its high
/// water mark all at `booked`, no flow counted and no sweep pending (file 02, 7.4).
/// `MigrationCapBelowBooked` when `cap` is below `booked`.
pub fn meter_at_switch(booked: u64, cap: u64) -> EngineResult<Meter> {
    if cap < booked {
        return Err(EngineError::MigrationCapBelowBooked);
    }
    Ok(Meter {
        booked,
        cap,
        high_water: booked,
        baseline: booked,
        ..Zeroable::zeroed()
    })
}

fn bit_of(market: u8) -> EngineResult<u8> {
    1u8.checked_shl(u32::from(market))
        .filter(|_| usize::from(market) < MARKETS)
        .ok_or(EngineError::MigrationMarketMismatch)
}

/// Whether `markets`, a bit per market id, holds a market at `market`.
fn names(markets: u8, market: usize) -> bool {
    u8::try_from(market)
        .ok()
        .and_then(|market| bit_of(market).ok())
        .is_some_and(|bit| markets & bit != 0)
}

impl Migration {
    /// The record of a new freeze of a ledger of `seats` with the perp markets `perps`:
    /// every step's record cleared, no trigger book cleared and the census at its first
    /// seat.
    pub fn freeze(&self, seats: u32, perps: u8) -> EngineResult<Migration> {
        Ok(Migration {
            freezes: self
                .freezes
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?,
            seats,
            perps,
            ..Zeroable::zeroed()
        })
    }

    /// The seats the next clearing call reads on perp market `market` of the freeze
    /// (`MigrationMarketMismatch` otherwise): from where the last one stopped, at most
    /// `CLEAR_SEATS_PER_CALL`, never past the frozen ledger. `None` once the market is
    /// cleared, so a call sent again changes nothing.
    pub fn clear_window(&self, market: u8) -> EngineResult<Option<(u32, u32)>> {
        let bit = self.require_perp(market)?;
        if self.cleared & bit != 0 {
            return Ok(None);
        }
        let from = self
            .cleared_to
            .get(usize::from(market))
            .copied()
            .ok_or(EngineError::MigrationMarketMismatch)?;
        let to = from.saturating_add(CLEAR_SEATS_PER_CALL).min(self.seats);
        Ok(Some((from, to)))
    }

    /// Records that perp market `market`'s seats below `to` hold no take profit or stop
    /// loss, and the market cleared once that is every seat of the frozen ledger.
    pub fn record_cleared(&mut self, market: u8, to: u32) -> EngineResult<()> {
        let bit = self.require_perp(market)?;
        *self
            .cleared_to
            .get_mut(usize::from(market))
            .ok_or(EngineError::MigrationMarketMismatch)? = to;
        if to >= self.seats {
            self.cleared |= bit;
        }
        Ok(())
    }

    /// Refuses the census with `MigrationStepOrder` until every perp market of the freeze
    /// is cleared.
    pub fn require_cleared(&self) -> EngineResult<()> {
        if self.cleared != self.perps {
            return Err(EngineError::MigrationStepOrder);
        }
        Ok(())
    }

    /// Records how far `census` has read and whether it has ended.
    pub fn record_count(&mut self, census: &Census) {
        self.counted = census.cursor;
        self.finished = u8::from(census.is_finished());
    }

    pub fn is_counted(&self) -> bool {
        self.finished != 0 && self.counted == self.seats
    }

    /// Refuses with `MigrationStepOrder` unless every step of `steps` is done.
    pub fn require_steps(&self, steps: u8) -> EngineResult<()> {
        if self.steps & steps != steps {
            return Err(EngineError::MigrationStepOrder);
        }
        Ok(())
    }

    /// Refuses with `MigrationMarketMismatch` a market that is not a perp of the freeze.
    pub fn require_perp(&self, market: u8) -> EngineResult<u8> {
        let bit = bit_of(market)?;
        if self.perps & bit == 0 {
            return Err(EngineError::MigrationMarketMismatch);
        }
        Ok(bit)
    }

    /// Records that perp market `market`'s heap now holds `capacity` entries, and whether
    /// that is two a seat of the frozen ledger.
    pub fn record_heap(&mut self, market: u8, capacity: u32) -> EngineResult<()> {
        let bit = self.require_perp(market)?;
        *self
            .heap_capacity
            .get_mut(usize::from(market))
            .ok_or(EngineError::MigrationMarketMismatch)? = capacity;
        if u64::from(capacity) >= heap_entries_needed(self.seats) {
            self.heaps |= bit;
        } else {
            self.heaps &= !bit;
        }
        Ok(())
    }

    /// The heap capacity recorded for each perp market of the freeze: zero until the heap
    /// step runs for it.
    fn perp_heaps(&self) -> impl Iterator<Item = u32> + '_ {
        (0u8..)
            .zip(self.heap_capacity.iter())
            .filter(|(market, _)| self.require_perp(*market).is_ok())
            .map(|(_, capacity)| *capacity)
    }

    /// Records pool page `page`'s capacity and reserve. The reserve must be one slot for
    /// each seat of the frozen ledger the page is home to, and the capacity at least that,
    /// else `MigrationReserveShort` and nothing is recorded.
    pub fn record_page(&mut self, page: u32, capacity: u32, reserve: u32) -> EngineResult<()> {
        if reserve != homed_seats(page, self.seats)? || capacity < reserve {
            return Err(EngineError::MigrationReserveShort);
        }
        let at = usize::try_from(page)
            .ok()
            .and_then(|page| page.checked_sub(1))
            .ok_or(EngineError::MigrationReserveShort)?;
        *self
            .page_capacity
            .get_mut(at)
            .ok_or(EngineError::MigrationReserveShort)? = capacity;
        *self
            .page_reserve
            .get_mut(at)
            .ok_or(EngineError::MigrationReserveShort)? = reserve;
        let bit = 1u16
            .checked_shl(page)
            .ok_or(EngineError::MigrationReserveShort)?;
        self.pool_pages |= bit;
        Ok(())
    }

    /// The census's last call: ends `census` against each market's open interest and
    /// records what custody owes the seats.
    pub fn finish_census(
        &mut self,
        census: &mut Census,
        open_interest: &OpenInterest,
    ) -> EngineResult<u64> {
        let booked = census.finish(open_interest)?;
        self.booked = booked;
        self.record_count(census);
        Ok(booked)
    }

    /// The switch's checks, in this order, each with its own refusal:
    ///
    /// 1. the exchange is still paused (`MigrationNotPaused`);
    /// 2. the ledger and the perp markets are the frozen ones, and the root record names
    ///    every market the root record step found and these perps, with a heap capacity
    ///    published for each perp equal to the one recorded (`MigrationMarketMismatch`);
    /// 3. every step is done since the freeze: every perp's trigger book cleared, the
    ///    census over every seat, the root record with every feature bit off, the
    ///    statistics, the cursor, the meter, the seven risk pages, the eight pool pages,
    ///    the sidecar with a row for each seat and the pool on, a heap for every perp (a
    ///    capacity recorded since the freeze) and an extension for every perp
    ///    (`MigrationIncomplete`);
    /// 4. each perp's heap holds two entries a seat (`MigrationHeapShort`);
    /// 5. each pool page's reserve is one slot for each seat it is home to, and its
    ///    capacity at least that (`MigrationReserveShort`);
    /// 6. the meter holds exactly what the census found, its baseline and high water
    ///    mark too, with no flow and no sweep (`MigrationSumMismatch`), under its cap
    ///    (`MigrationCapBelowBooked`);
    /// 7. custody holds at least that (`MigrationCustodyShort`).
    pub fn require_switch(&self, at: &Switch<'_>) -> EngineResult<()> {
        if !at.paused {
            return Err(EngineError::MigrationNotPaused);
        }
        let frozen = at.seats == self.seats
            && at.perps == self.perps
            && at.created_mask == u64::from(self.markets)
            && at.perp_mask == u64::from(self.perps)
            && at.published_heaps == self.heap_capacity;
        if !frozen {
            return Err(EngineError::MigrationMarketMismatch);
        }
        let complete = self.cleared == self.perps
            && self.is_counted()
            && self.steps == STEPS_ALL
            && at.gates == 0
            && self.risk_pages == RISK_PAGES_ALL
            && self.pool_pages == POOL_PAGES_ALL
            && self.sidecar_rows == self.seats
            && at.pool_on
            && self.perp_heaps().all(|capacity| capacity != 0)
            && self.exts == self.perps
            && at.market_ext_mask == u64::from(self.perps);
        if !complete {
            return Err(EngineError::MigrationIncomplete);
        }
        let needed = heap_entries_needed(self.seats);
        let short = self
            .perp_heaps()
            .any(|capacity| u64::from(capacity) < needed);
        if short || self.heaps != self.perps {
            return Err(EngineError::MigrationHeapShort);
        }
        for (page, (capacity, reserve)) in
            (1u32..).zip(self.page_capacity.iter().zip(self.page_reserve.iter()))
        {
            if *reserve != homed_seats(page, self.seats)? || capacity < reserve {
                return Err(EngineError::MigrationReserveShort);
            }
        }
        if *at.meter != meter_at_switch(self.booked, at.meter.cap)? {
            return Err(EngineError::MigrationSumMismatch);
        }
        if at.custody < self.booked {
            return Err(EngineError::MigrationCustodyShort);
        }
        Ok(())
    }
}
