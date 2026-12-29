//! The claim book: what the exchange owes depositors whose record left the deposit queue
//! without reaching a seat, one entry a depositor, in one account that exists before any
//! record needs it (`docs/next-layout/03-deposits.md`).
//!
//! The account is its 16-byte header, the live count (u32), 4 reserved zero bytes and
//! whole 48-byte entries: depositor, amount and the number of records added to it.
//! Entries below the count are live and the rest are zero, so the book is usable at
//! every length and grows by appending zero bytes.
//!
//! A change is prepared and then applied. Preparing reads the live entries once and
//! makes every refusal, writing nothing; the plan holds the book until it is applied or
//! dropped, and applying it cannot fail.

use core::ops::{Deref, DerefMut};

use crate::bytes::{get_array, put};

/// Bytes before the first entry.
pub const CLAIM_BOOK_HEADER_LEN: usize = 24;
/// Bytes of one entry.
pub const CLAIM_ENTRY_LEN: usize = 48;
/// The most entries a book holds.
pub const CLAIM_BOOK_MAX_ENTRIES: usize = 8_192;
/// Entries a book is created with: the most whole entries one account creation takes.
pub const CLAIM_CREATE_ENTRIES: usize = 212;
/// The most entries one growth step adds.
pub const CLAIM_GROW_ENTRIES: usize = 213;

const COUNT_AT: usize = 16;
const RESERVED_AT: usize = 20;
const AMOUNT_AT: usize = 32;
const RECORDS_AT: usize = 40;

/// Bytes of a book of `entries` entries.
pub const fn claim_book_len(entries: usize) -> usize {
    entries
        .saturating_mul(CLAIM_ENTRY_LEN)
        .saturating_add(CLAIM_BOOK_HEADER_LEN)
}

/// Why a call on the book was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimBookRefusal {
    /// The depositor has no entry and every entry is taken.
    Full,
    /// The depositor has no entry to take.
    Empty,
    /// The entry's amount would pass `u64::MAX`.
    Overflow,
    /// The bytes contradict each other, or the call names no amount or no depositor.
    Corrupt,
}

type Refusal<T> = Result<T, ClaimBookRefusal>;

#[derive(Clone, Copy)]
struct Entry {
    depositor: [u8; 32],
    amount: u64,
    records: u64,
}

impl Entry {
    fn is_live(&self) -> bool {
        self.depositor != [0; 32] && self.amount > 0
    }

    fn encode(&self) -> [u8; CLAIM_ENTRY_LEN] {
        let mut row = [0; CLAIM_ENTRY_LEN];
        let written = put(&mut row, 0, &self.depositor)
            .and_then(|()| put(&mut row, AMOUNT_AT, &self.amount.to_le_bytes()))
            .and_then(|()| put(&mut row, RECORDS_AT, &self.records.to_le_bytes()));
        debug_assert!(written.is_some());
        row
    }
}

fn row_at(index: usize) -> usize {
    claim_book_len(index)
}

/// A claim book over its account's bytes, read in place.
pub struct ClaimBook<B> {
    bytes: B,
    count: usize,
    capacity: usize,
}

impl<B: Deref<Target = [u8]>> ClaimBook<B> {
    pub fn open(bytes: B) -> Result<Self, ClaimBookRefusal> {
        let entry_bytes = bytes
            .len()
            .checked_sub(CLAIM_BOOK_HEADER_LEN)
            .ok_or(ClaimBookRefusal::Corrupt)?;
        if entry_bytes.checked_rem(CLAIM_ENTRY_LEN) != Some(0) {
            return Err(ClaimBookRefusal::Corrupt);
        }
        let capacity = entry_bytes
            .checked_div(CLAIM_ENTRY_LEN)
            .ok_or(ClaimBookRefusal::Corrupt)?;
        let count = get_array(&bytes, COUNT_AT)
            .map(u32::from_le_bytes)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or(ClaimBookRefusal::Corrupt)?;
        if capacity > CLAIM_BOOK_MAX_ENTRIES
            || get_array(&bytes, RESERVED_AT) != Some([0; 4])
            || count > capacity
        {
            return Err(ClaimBookRefusal::Corrupt);
        }
        Ok(Self {
            bytes,
            count,
            capacity,
        })
    }

    /// Live entries.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Entries the account has room for.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// What the book owes `depositor`, 0 when it holds no entry for them.
    pub fn held(&self, depositor: [u8; 32]) -> u64 {
        self.find(&depositor)
            .and_then(|index| self.entry(index).ok())
            .map_or(0, |entry| entry.amount)
    }

    fn find(&self, depositor: &[u8; 32]) -> Option<usize> {
        self.bytes
            .get(CLAIM_BOOK_HEADER_LEN..row_at(self.count))?
            .chunks_exact(CLAIM_ENTRY_LEN)
            .position(|row| row.starts_with(depositor))
    }

    fn entry(&self, index: usize) -> Refusal<Entry> {
        let at = row_at(index);
        let field = |offset: usize| {
            at.checked_add(offset)
                .and_then(|start| get_array(&self.bytes, start))
                .map(u64::from_le_bytes)
                .ok_or(ClaimBookRefusal::Corrupt)
        };
        Ok(Entry {
            depositor: get_array(&self.bytes, at).ok_or(ClaimBookRefusal::Corrupt)?,
            amount: field(AMOUNT_AT)?,
            records: field(RECORDS_AT)?,
        })
    }

    fn live_entry(&self, index: usize) -> Refusal<Entry> {
        let entry = self.entry(index)?;
        if entry.is_live() {
            Ok(entry)
        } else {
            Err(ClaimBookRefusal::Corrupt)
        }
    }

    fn require_vacant(&self, index: usize) -> Refusal<()> {
        match get_array(&self.bytes, row_at(index)) {
            Some(row) if row == [0; CLAIM_ENTRY_LEN] => Ok(()),
            _ => Err(ClaimBookRefusal::Corrupt),
        }
    }
}

impl<B: DerefMut<Target = [u8]>> ClaimBook<B> {
    /// Plans adding one record's `amount` to what `depositor` is owed.
    pub fn prepare_add(&mut self, depositor: [u8; 32], amount: u64) -> Refusal<AddPlan<'_>> {
        if depositor == [0; 32] || amount == 0 {
            return Err(ClaimBookRefusal::Corrupt);
        }
        let (index, entry, count) = match self.find(&depositor) {
            Some(index) => {
                let held = self.live_entry(index)?;
                let entry = Entry {
                    depositor,
                    amount: held
                        .amount
                        .checked_add(amount)
                        .ok_or(ClaimBookRefusal::Overflow)?,
                    records: held.records.wrapping_add(1),
                };
                (index, entry, self.count)
            }
            None => {
                if self.count >= self.capacity {
                    return Err(ClaimBookRefusal::Full);
                }
                self.require_vacant(self.count)?;
                let entry = Entry {
                    depositor,
                    amount,
                    records: 1,
                };
                let count = self.count.checked_add(1).ok_or(ClaimBookRefusal::Corrupt)?;
                (self.count, entry, count)
            }
        };
        Ok(AddPlan {
            bytes: &mut self.bytes,
            at: row_at(index),
            row: entry.encode(),
            count: stored_count(count)?,
        })
    }

    /// Plans removing `depositor`'s whole entry, the last live entry taking its place.
    pub fn prepare_take(&mut self, depositor: [u8; 32]) -> Refusal<TakePlan<'_>> {
        let index = self.find(&depositor).ok_or(ClaimBookRefusal::Empty)?;
        let amount = self.live_entry(index)?.amount;
        let last = self.count.checked_sub(1).ok_or(ClaimBookRefusal::Corrupt)?;
        let moved = if index == last {
            [0; CLAIM_ENTRY_LEN]
        } else {
            self.live_entry(last)?.encode()
        };
        Ok(TakePlan {
            bytes: &mut self.bytes,
            amount,
            at: row_at(index),
            moved,
            vacated_at: row_at(last),
            count: stored_count(last)?,
        })
    }
}

fn stored_count(count: usize) -> Refusal<u32> {
    u32::try_from(count).map_err(|_| ClaimBookRefusal::Corrupt)
}

/// Writes at offsets a plan took from the book it holds, so every write is in bounds.
fn write_planned(bytes: &mut [u8], at: usize, value: &[u8]) {
    let written = put(bytes, at, value);
    debug_assert!(written.is_some());
}

/// An add that has passed every check.
#[must_use]
pub struct AddPlan<'a> {
    bytes: &'a mut [u8],
    at: usize,
    row: [u8; CLAIM_ENTRY_LEN],
    count: u32,
}

impl AddPlan<'_> {
    pub fn apply(self) {
        write_planned(self.bytes, self.at, &self.row);
        write_planned(self.bytes, COUNT_AT, &self.count.to_le_bytes());
    }
}

/// A take that has passed every check.
#[must_use]
pub struct TakePlan<'a> {
    bytes: &'a mut [u8],
    amount: u64,
    at: usize,
    moved: [u8; CLAIM_ENTRY_LEN],
    vacated_at: usize,
    count: u32,
}

impl TakePlan<'_> {
    /// What the removed entry held.
    pub fn amount(&self) -> u64 {
        self.amount
    }

    pub fn apply(self) {
        write_planned(self.bytes, self.at, &self.moved);
        write_planned(self.bytes, self.vacated_at, &[0; CLAIM_ENTRY_LEN]);
        write_planned(self.bytes, COUNT_AT, &self.count.to_le_bytes());
    }
}
