use bytemuck::{Pod, Zeroable};
use core::mem::size_of;

use crate::error::{EngineError, EngineResult};
use crate::math::{increment, index};
use crate::overflow::{wide_of, OverflowStore, Wide, NO_OVERFLOW};
use crate::seats::{seat_if_open, seat_if_open_mut};
use crate::state::{Seat, SEAT_SLOTS};

/// The bytes of one seat as they were before the current call first touched it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct JournalEntry {
    pub seat: Seat,
    pub index: u32,
    /// Nonzero once the call changed one of the seat's overflow positions, so its
    /// `version` rises even when no byte of the seat itself changed.
    pub overflow_changed: u32,
}

const _: () = assert!(size_of::<JournalEntry>() == 312);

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
            overflow_changed: 0,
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

    /// Records that the call changed an overflow position of a seat it already remembers.
    fn mark_overflow_changed(&mut self, seat_index: u32) -> EngineResult<()> {
        let entry = self
            .entries
            .iter_mut()
            .take(self.len)
            .find(|entry| entry.index == seat_index)
            .ok_or(EngineError::InvariantBroken)?;
        entry.overflow_changed = 1;
        Ok(())
    }

    fn bump_versions(&self, seats: &mut [Seat]) -> EngineResult<()> {
        for entry in self.entries.iter().take(self.len) {
            let seat = seats
                .get_mut(index(entry.index)?)
                .ok_or(EngineError::InvariantBroken)?;
            if *seat != entry.seat || entry.overflow_changed != 0 {
                seat.version = increment(entry.seat.version)?;
            }
        }
        Ok(())
    }

    /// RULES 13.2: a refused call restores every seat it touched, byte for byte, and
    /// every overflow position; a call that succeeds settles the pool slots of the
    /// overflow positions it opened and emptied.
    pub(crate) fn conclude<T>(
        &mut self,
        seats: &mut [Seat],
        overflow: Option<&mut OverflowStore<'_>>,
        planned: EngineResult<T>,
    ) -> EngineResult<T> {
        let mut outcome = planned.and_then(|plan| self.bump_versions(seats).map(|()| plan));
        if let Some(store) = overflow {
            outcome = outcome.and_then(|plan| store.commit().map(|()| plan));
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

    /// Writes `wide` back as the seat and its overflow positions.
    pub(crate) fn put(&mut self, seat_index: u32, wide: &Wide) -> EngineResult<()> {
        let counted = wide.counted_seat()?;
        *self.seat_mut(seat_index)? = counted;
        let changed = match self.overflow.as_deref_mut() {
            Some(store) => store.write(seat_index, &wide.overflow)?,
            None if wide.overflow == NO_OVERFLOW => false,
            None => return Err(EngineError::InvariantBroken),
        };
        if changed {
            self.journal.mark_overflow_changed(seat_index)?;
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
        let pooled = !wide.claim_inline(market, &kept)?;
        let mut from_reserve = false;
        if pooled {
            let store = self.overflow.as_deref().ok_or(EngineError::SlotsFull)?;
            wide.claim_overflow(market)?;
            from_reserve = store.admit(seat_index, takeover)?;
        }
        self.put(seat_index, &wide)?;
        match self.overflow.as_deref_mut() {
            Some(store) if from_reserve => store.privilege(seat_index, market),
            _ => Ok(()),
        }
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
/// their slots settled first, and nothing is written when that fails.
pub(crate) fn commit_wide(
    stored: &mut Seat,
    seat_index: u32,
    overflow: Option<&mut OverflowStore<'_>>,
    mut working: Wide,
) -> EngineResult<()> {
    working.seat = working.counted_seat()?;
    working.seat.version = increment(stored.version)?;
    let changed = match overflow {
        Some(store) => {
            let written = store
                .write(seat_index, &working.overflow)
                .and_then(|changed| store.commit().map(|()| changed));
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
