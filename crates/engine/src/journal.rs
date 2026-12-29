use bytemuck::{Pod, Zeroable};
use core::mem::size_of;

use crate::error::{EngineError, EngineResult};
use crate::isolated::close_buckets;
use crate::math::{increment, index};
use crate::overflow::{wide_of, At, ExitList, OverflowStore, Wide, NO_OVERFLOW};
use crate::seats::{seat_if_open, seat_if_open_mut};
use crate::state::{Seat, SEAT_SLOTS};

/// The bytes of one seat as they were before the current call first touched it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct JournalEntry {
    pub seat: Seat,
    pub index: u32,
    /// What the call did to the seat beyond its own bytes: `OVERFLOW_CHANGED` once it
    /// changed one of the seat's overflow positions, so its `version` rises even when no
    /// byte of the seat itself changed, and `TRADED` once a position of the seat changed
    /// (`Wide::traded`), which binds it to the groups that wait when the call succeeds
    /// (`OverflowStore::set_group_waits`).
    pub marks: u32,
}

const _: () = assert!(size_of::<JournalEntry>() == 312);

const OVERFLOW_CHANGED: u32 = 1;
const TRADED: u32 = 2;

/// Entries one `liquidate` can need: target, liquidator, insurance seat, fee seat.
pub const LIQUIDATION_JOURNAL_ENTRIES: usize = 4;
/// Entries one `place_order` can need beyond one per step: taker, fee seat, insurance
/// seat and the owner of the order a full side evicts (RULES 3.8).
pub const PLACE_JOURNAL_EXTRA_ENTRIES: usize = 4;

/// Scratch space lent by the caller so that a call touching several seats can be undone
/// (RULES 13.2). `place_order` needs `max_steps + 4` entries, `liquidate` needs 4.
/// Nothing in it survives a call.
pub struct Journal<'a> {
    entries: &'a mut [JournalEntry],
    len: usize,
}

impl<'a> Journal<'a> {
    pub fn new(entries: &'a mut [JournalEntry]) -> Self {
        Journal { entries, len: 0 }
    }

    pub(crate) fn begin(&mut self) {
        self.len = 0;
    }

    /// Checked before anything is read, so that running out of entries can never
    /// depend on how many makers an order happens to meet (RULES 3).
    pub(crate) fn require_capacity(&self, entries: usize) -> EngineResult<()> {
        if self.entries.len() >= entries {
            Ok(())
        } else {
            Err(EngineError::JournalFull)
        }
    }

    fn remember(&mut self, seat_index: u32, seat: &Seat) -> EngineResult<()> {
        let recorded = self
            .entries
            .iter()
            .take(self.len)
            .any(|entry| entry.index == seat_index);
        if recorded {
            return Ok(());
        }
        let entry = self
            .entries
            .get_mut(self.len)
            .ok_or(EngineError::JournalFull)?;
        *entry = JournalEntry {
            seat: *seat,
            index: seat_index,
            marks: 0,
        };
        self.len = self.len.checked_add(1).ok_or(EngineError::MathOverflow)?;
        Ok(())
    }

    pub(crate) fn rollback(&mut self, seats: &mut [Seat]) {
        for entry in self.entries.iter().take(self.len) {
            let slot = usize::try_from(entry.index)
                .ok()
                .and_then(|i| seats.get_mut(i));
            if let Some(seat) = slot {
                *seat = entry.seat;
            }
        }
        self.len = 0;
    }

    /// Adds `marks` to the marks of a seat the call already remembers.
    fn mark(&mut self, seat_index: u32, marks: u32) -> EngineResult<()> {
        let entry = self
            .entries
            .iter_mut()
            .take(self.len)
            .find(|entry| entry.index == seat_index)
            .ok_or(EngineError::InvariantBroken)?;
        entry.marks |= marks;
        Ok(())
    }

    fn bump_versions(&self, seats: &mut [Seat]) -> EngineResult<()> {
        for entry in self.entries.iter().take(self.len) {
            let seat = seats
                .get_mut(index(entry.index)?)
                .ok_or(EngineError::InvariantBroken)?;
            if *seat != entry.seat || entry.marks & OVERFLOW_CHANGED != 0 {
                seat.version = increment(entry.seat.version)?;
            }
        }
        Ok(())
    }

    /// RULES 13.2: a refused call restores every seat it touched, byte for byte, and
    /// every overflow position; a call that succeeds settles the pool slots of the
    /// overflow positions it opened and emptied and writes the wait bits of every seat it
    /// touched, so a refused part of a call writes none.
    pub(crate) fn conclude<T>(
        &mut self,
        seats: &mut [Seat],
        overflow: Option<&mut OverflowStore<'_>>,
        planned: EngineResult<T>,
    ) -> EngineResult<T> {
        let mut outcome = planned.and_then(|plan| self.bump_versions(seats).map(|()| plan));
        if let Some(store) = overflow {
            outcome = outcome.and_then(|plan| {
                self.settle_slots(seats, store)?;
                Ok(plan)
            });
            if outcome.is_err() {
                store.rollback();
            }
        }
        if outcome.is_err() {
            self.rollback(seats);
        }
        self.len = 0;
        outcome
    }

    /// The call succeeded: the places of every inline slot of a seat it touched that is no
    /// longer in use are released, the overflow positions are settled
    /// (`OverflowStore::commit`, which releases the places of an overflow position with
    /// its slot), the slots that came into use claim their places, and each seat it
    /// touched gets its wait bits (`OverflowStore::wait_bits_after`). A trade without the
    /// groups that wait is refused before anything is settled.
    fn settle_slots(&self, seats: &[Seat], store: &mut OverflowStore<'_>) -> EngineResult<()> {
        for entry in self.entries.iter().take(self.len) {
            store.wait_bits_after(entry.index, entry.marks & TRADED != 0)?;
        }
        for entry in self.entries.iter().take(self.len) {
            let seat = seats
                .get(index(entry.index)?)
                .ok_or(EngineError::InvariantBroken)?;
            store.release_husks(entry.index, seat)?;
        }
        store.commit()?;
        store.settle_places(seats)?;
        for entry in self.entries.iter().take(self.len) {
            let bits = store.wait_bits_after(entry.index, entry.marks & TRADED != 0)?;
            store.put_wait_bits(entry.index, bits)?;
        }
        Ok(())
    }

    /// Restores every seat and overflow position the call touched.
    pub(crate) fn undo(&mut self, seats: &mut [Seat], overflow: Option<&mut OverflowStore<'_>>) {
        if let Some(store) = overflow {
            store.rollback();
        }
        self.rollback(seats);
    }
}

/// Seats plus the journal that records each one before it is first changed, and the
/// store of overflow positions when the call was given the pool.
pub(crate) struct Tx<'s, 'j, 'e, 'o> {
    pub(crate) seats: &'s mut [Seat],
    pub(crate) journal: &'j mut Journal<'e>,
    pub(crate) overflow: Option<&'s mut OverflowStore<'o>>,
}

impl Tx<'_, '_, '_, '_> {
    /// The seat alone. Never for a walk of its markets: that is `wide`.
    pub(crate) fn seat(&self, seat_index: u32) -> EngineResult<&Seat> {
        seat_if_open(self.seats, seat_index)
    }

    pub(crate) fn seat_mut(&mut self, seat_index: u32) -> EngineResult<&mut Seat> {
        let seat = seat_if_open_mut(self.seats, seat_index)?;
        self.journal.remember(seat_index, seat)?;
        Ok(seat)
    }

    /// A copy of the seat with every overflow position it holds.
    pub(crate) fn wide(&self, seat_index: u32) -> EngineResult<Wide> {
        wide_of(seat_index, self.seat(seat_index)?, self.overflow.as_deref())
    }

    /// Writes `wide` back as the seat and its overflow positions, a bucket closed by the
    /// write returning its cash first (`isolated::close_buckets`).
    pub(crate) fn put(&mut self, seat_index: u32, wide: &Wide) -> EngineResult<()> {
        let mut closed = *wide;
        close_buckets(self.seat(seat_index)?, &mut closed)?;
        let wide = &closed;
        let counted = wide.counted_seat()?;
        *self.seat_mut(seat_index)? = counted;
        let changed = match self.overflow.as_deref_mut() {
            Some(store) => store.write(seat_index, &wide.overflow)?,
            None if wide.overflow == NO_OVERFLOW => false,
            None => return Err(EngineError::InvariantBroken),
        };
        let marks =
            (if changed { OVERFLOW_CHANGED } else { 0 }) | if wide.traded { TRADED } else { 0 };
        if marks != 0 {
            self.journal.mark(seat_index, marks)?;
        }
        Ok(())
    }

    /// RULES 6: makes sure the seat holds a slot of `market`: an inline one while one is
    /// free, never one whose list still holds an exit (`OverflowStore::exit_slots`), else
    /// an overflow position, which the seat's home page must be able to grant
    /// (`PoolFull`, `PoolReserveOnly`, `PoolKindLimit`). A liquidation `takeover` alone
    /// may go on into the page's reserve when it finds no free slot above it, and only
    /// while the seat holds no other reserve slot; a second one meets `PoolReserveOnly`.
    /// Without the pool, or with `MAX_POSITIONS` markets held, `SlotsFull`.
    ///
    /// A slot whose list holds nothing, neither an exit nor a place, while the call has
    /// opened places (`OverflowStore::open_places`), also claims its two places when the
    /// call succeeds, whether it comes into use here or is in use already, when the seat's
    /// home page can grant them above its reserve. When it cannot, the claim goes on without
    /// them: no order and no takeover is ever refused for its places, and the position's
    /// pair is then best effort until a later call claims them.
    pub(crate) fn claim_slot(
        &mut self,
        seat_index: u32,
        market: usize,
        takeover: bool,
    ) -> EngineResult<()> {
        let kept = match self.overflow.as_deref() {
            Some(store) => store.exit_slots(seat_index)?,
            None => [false; SEAT_SLOTS],
        };
        let mut wide = self.wide(seat_index)?;
        let bare = self.lists_nothing(seat_index, &wide, market)?;
        let pooled = !wide.claim_inline(market, &kept)?;
        let mut from_reserve = false;
        if pooled {
            let store = self.overflow.as_deref().ok_or(EngineError::SlotsFull)?;
            wide.claim_overflow(market)?;
            from_reserve = store.admit(seat_index, takeover)?;
        }
        self.put(seat_index, &wide)?;
        let Some(store) = self.overflow.as_deref_mut() else {
            return Ok(());
        };
        if from_reserve {
            store.privilege(seat_index, market)?;
        }
        if bare && store.places_wanted(seat_index, market)? {
            match store.admit_places(seat_index) {
                Ok(()) => store.pend_places(seat_index, market)?,
                Err(
                    EngineError::PoolFull
                    | EngineError::PoolReserveOnly
                    | EngineError::PoolKindLimit,
                ) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Whether the seat's slot of `market` lists nothing, neither an exit nor a place: the
    /// seat holds none, or holds one, in use or not, whose list is empty. An isolated slot
    /// is judged the same way, so its position gets the places a cross one gets; its
    /// bucket's cash keeps the slot in use, and the places with it, until the cash goes
    /// back to collateral.
    fn lists_nothing(&self, seat_index: u32, wide: &Wide, market: usize) -> EngineResult<bool> {
        let Some(store) = self.overflow.as_deref() else {
            return Ok(false);
        };
        let list = match wide.locate(market)? {
            None => return Ok(true),
            Some(At::Inline(slot)) => ExitList::Inline(slot),
            Some(At::Overflow(entry)) if wide.overflow.is_stored(entry) => ExitList::Pool(
                *wide
                    .overflow
                    .handles
                    .get(entry)
                    .ok_or(EngineError::InvariantBroken)?,
            ),
            Some(At::Overflow(_)) => return Ok(false),
        };
        Ok(store.exit_list(seat_index, list)?.is_empty())
    }

    /// Edits the seat with its overflow positions in one step.
    pub(crate) fn update<R>(
        &mut self,
        seat_index: u32,
        edit: impl FnOnce(&mut Wide) -> EngineResult<R>,
    ) -> EngineResult<R> {
        let mut wide = self.wide(seat_index)?;
        let result = edit(&mut wide)?;
        self.put(seat_index, &wide)?;
        Ok(result)
    }
}

/// Single-seat calls work on a copy and write it back only on success.
pub(crate) fn commit_seat(stored: &mut Seat, mut working: Seat) -> EngineResult<()> {
    if working != *stored {
        working.version = increment(stored.version)?;
        *stored = working;
    }
    Ok(())
}

/// `commit_seat` for a seat with its overflow positions: the positions are written and
/// their slots settled first, then the seat's wait bits (`OverflowStore::wait_bits_after`),
/// and nothing is written when any of it fails.
pub(crate) fn commit_wide(
    stored: &mut Seat,
    seat_index: u32,
    overflow: Option<&mut OverflowStore<'_>>,
    mut working: Wide,
) -> EngineResult<()> {
    close_buckets(stored, &mut working)?;
    working.seat = working.counted_seat()?;
    working.seat.version = increment(stored.version)?;
    let changed = match overflow {
        Some(store) => {
            let written = store
                .wait_bits_after(seat_index, working.traded)
                .and_then(|bits| {
                    let changed = store.write(seat_index, &working.overflow)?;
                    store.release_husks(seat_index, &working.seat)?;
                    store.commit()?;
                    store.put_wait_bits(seat_index, bits)?;
                    Ok(changed)
                });
            if written.is_err() {
                store.rollback();
            }
            written?
        }
        None if working.overflow == NO_OVERFLOW => false,
        None => return Err(EngineError::InvariantBroken),
    };
    let mut unchanged = working.seat;
    unchanged.version = stored.version;
    if changed || unchanged != *stored {
        *stored = working.seat;
    }
    Ok(())
}
