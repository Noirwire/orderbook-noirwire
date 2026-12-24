//! The indexed trigger heap of one market, over one byte slice.
//!
//! `docs/next-layout/01-seats-pool-and-conditional-orders.md`. The slice is
//! the whole account: 16 bytes of common header, of which this module keeps only bytes 12
//! to 16, the count of best-effort records (`best_effort`), a 48-byte heap header, `cap`
//! entries of 32 bytes, and five arrays of `cap` entry ids, one per region. Every integer is little-endian and every u64 sits at an offset
//! that is a multiple of 8 from the start of the slice.
//!
//! Each region is a binary min-heap on `(key, tie)` with its root at array position 0.
//! An entry has a stable id that its owning record stores, and the heap keeps the
//! position of each id in the entry's `link`, so removal by id is O(log cap) with no
//! scan and no dead entries. Every index read from the slice is bounds-checked: bytes
//! that contradict each other make a call return `HeapCorrupt` and never panic or
//! write outside the slice. A call that is refused for a reason other than corrupt
//! bytes changes nothing.

use crate::bytes::{get_array, put};
use crate::error::{EngineError, EngineResult};
use crate::math::index;

/// Bytes before the first entry: the common header (16) and the heap header (48).
pub const HEAP_HEADER_SIZE: usize = 64;
pub const HEAP_ENTRY_SIZE: usize = 32;
/// Bytes one unit of capacity costs: an entry (32) and five region ids (20).
pub const HEAP_BYTES_PER_CAP: usize = 52;
pub const HEAP_REGIONS: usize = 5;
/// The first `next_tie` of every heap. Ties below it belong to converted records.
pub const TIE_NEW_BASE: u64 = 1 << 50;

/// The most positions one `audit_range` checks.
pub const AUDIT_RANGE_MAX: u16 = 256;

/// What `audit_range` checked: the position after the last one, and how many entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapAudited {
    pub next: u32,
    pub checked: u32,
}

/// In the common header's padding: the records `records` counts that hold no place.
const BEST_EFFORT_AT: usize = 12;
/// The heap entries every ledger seat keeps for its position's two places.
pub const PLACES_PER_SEAT: u32 = 2;
const CAP_AT: usize = 16;
const LEN_AT: usize = 20;
const RECORDS_AT: usize = 40;
const BUMP_AT: usize = 44;
const FREE_HEAD_AT: usize = 48;
const FREE_LEN_AT: usize = 52;
const NEXT_TIE_AT: usize = 56;
/// The bit of `next_tie` an exit fire pass keeps (`depth_leads`).
const DEPTH_LEADS: u64 = 1 << 63;

const KEY_AT: usize = 0;
const TIE_AT: usize = 8;
const SEAT_AT: usize = 16;
const SLOT_AT: usize = 20;
const GENERATION_AT: usize = 24;
const LINK_AT: usize = 28;

/// The five regions, numbered as a record's `where` field numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapRegion {
    ExitAbove = 1,
    ExitBelow = 2,
    StopAbove = 3,
    StopBelow = 4,
    Retry = 5,
}

impl HeapRegion {
    pub const ALL: [HeapRegion; HEAP_REGIONS] = [
        HeapRegion::ExitAbove,
        HeapRegion::ExitBelow,
        HeapRegion::StopAbove,
        HeapRegion::StopBelow,
        HeapRegion::Retry,
    ];

    /// The region a record's `where` value names; 0 and anything above 5 name none.
    pub const fn from_where(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::ExitAbove),
            2 => Some(Self::ExitBelow),
            3 => Some(Self::StopAbove),
            4 => Some(Self::StopBelow),
            5 => Some(Self::Retry),
            _ => None,
        }
    }

    /// The `where` value of the region.
    pub const fn number(self) -> u8 {
        self as u8
    }

    /// The heap key of a trigger price (above regions), of the same price in the
    /// regions that fire at or below it, which order a higher price first, or of a
    /// retry time (`Retry`).
    pub const fn key(self, value: u64) -> u64 {
        match self {
            Self::ExitBelow | Self::StopBelow => !value,
            Self::ExitAbove | Self::StopAbove | Self::Retry => value,
        }
    }

    /// The price or time a key of this region stands for.
    pub const fn value(self, key: u64) -> u64 {
        self.key(key)
    }

    const fn slot(self) -> usize {
        (self as usize).saturating_sub(1)
    }
}

/// The record an entry belongs to, as the record's handle names it. `slot` is the
/// pool index plus one, so it is never 0: 0 marks a free entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapOwner {
    pub seat: u32,
    pub slot: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapEntry {
    /// The stable id, 0-based. The record stores it plus one.
    pub id: u32,
    pub key: u64,
    pub tie: u64,
    pub owner: HeapOwner,
}

/// The heap over shared `bytes`, for a call that only reads it.
#[derive(Clone, Copy)]
pub struct HeapReader<'a> {
    bytes: &'a [u8],
    cap: u32,
}

impl<'a> HeapReader<'a> {
    /// `TriggerHeap::open`, for reading.
    pub fn open(bytes: &'a [u8]) -> EngineResult<Self> {
        let cap = read_u32(bytes, CAP_AT)?;
        if bytes.len() < HEAP_HEADER_SIZE || !fits(bytes.len(), cap)? {
            return Err(EngineError::HeapCorrupt);
        }
        let heap = Self { bytes, cap };
        heap.check_counters()?;
        Ok(heap)
    }

    fn records(&self) -> EngineResult<u32> {
        read_u32(self.bytes, RECORDS_AT)
    }

    fn best_effort(&self) -> EngineResult<u32> {
        read_u32(self.bytes, BEST_EFFORT_AT)
    }

    /// Whether the ledger may grow to `seats` seats beside this heap: it keeps
    /// `PLACES_PER_SEAT` entries for every one of them and its best-effort records still
    /// fit in what is left, so the pair of every seat of the grown ledger finds its
    /// entries. Two entries a seat alone is not enough: best-effort records reserved beside
    /// the smaller ledger keep their room. A path that grows the ledger under the next
    /// layout asks every perp market's heap first.
    pub fn holds_ledger_of(&self, seats: u32) -> EngineResult<bool> {
        let best_effort = self.best_effort()?;
        Ok(seats
            .checked_mul(PLACES_PER_SEAT)
            .and_then(|places| self.cap.checked_sub(places))
            .is_some_and(|room| best_effort <= room))
    }

    /// Checks positions `cursor..cursor + count` of `region`, or up to its end, writing
    /// nothing (7.7, locally): each names a live entry below `ent_bump` whose `link` is its
    /// position and that does not come before the entry at its parent's position, and
    /// `each` accepts it. Returns the position after the last one, which is the region's
    /// length once it is done, and the entries checked. A count of 0 or above
    /// `AUDIT_RANGE_MAX`, or a cursor past the region's length, is `HeapAuditRange`; a
    /// check that fails is `HeapCorrupt`, or what `each` returns.
    pub fn audit_range<F>(
        &self,
        region: HeapRegion,
        cursor: u32,
        count: u16,
        mut each: F,
    ) -> EngineResult<HeapAudited>
    where
        F: FnMut(&HeapEntry) -> EngineResult<()>,
    {
        let slot = region.slot();
        let len = self.region_len(slot)?;
        if count == 0 || count > AUDIT_RANGE_MAX || cursor > len {
            return Err(EngineError::HeapAuditRange);
        }
        let end = cursor.saturating_add(u32::from(count)).min(len);
        let bump = read_u32(self.bytes, BUMP_AT)?;
        for pos in cursor..end {
            let id = self.id_at(slot, pos)?;
            if id >= bump
                || self.entry_u32(id, SLOT_AT)? == 0
                || self.entry_u32(id, LINK_AT)? != pos
            {
                return Err(EngineError::HeapCorrupt);
            }
            if let Some(above) = pos.checked_sub(1) {
                if self.before(id, self.id_at(slot, above / 2)?)? {
                    return Err(EngineError::HeapCorrupt);
                }
            }
            each(&self.entry(slot, id)?)?;
        }
        Ok(HeapAudited {
            next: end,
            checked: end.saturating_sub(cursor),
        })
    }

    fn check_counters(&self) -> EngineResult<()> {
        let bump = read_u32(self.bytes, BUMP_AT)?;
        let free_len = read_u32(self.bytes, FREE_LEN_AT)?;
        for slot in 0..HEAP_REGIONS {
            self.region_len(slot)?;
        }
        let records = self.records()?;
        if bump > self.cap || free_len > bump || records > self.cap || self.best_effort()? > records
        {
            return Err(EngineError::HeapCorrupt);
        }
        Ok(())
    }

    fn region_len(&self, slot: usize) -> EngineResult<u32> {
        let len = read_u32(self.bytes, plus(LEN_AT, times(4, slot)?)?)?;
        if len > self.cap {
            return Err(EngineError::HeapCorrupt);
        }
        Ok(len)
    }

    fn entry_start(&self, id: u32) -> EngineResult<usize> {
        if id >= self.cap {
            return Err(EngineError::HeapCorrupt);
        }
        plus(HEAP_HEADER_SIZE, times(HEAP_ENTRY_SIZE, index(id)?)?)
    }

    fn entry_u32(&self, id: u32, field: usize) -> EngineResult<u32> {
        read_u32(self.bytes, plus(self.entry_start(id)?, field)?)
    }

    fn entry_u64(&self, id: u32, field: usize) -> EngineResult<u64> {
        read_u64(self.bytes, plus(self.entry_start(id)?, field)?)
    }

    fn entry(&self, slot: usize, id: u32) -> EngineResult<HeapEntry> {
        let owner = HeapOwner {
            seat: self.entry_u32(id, SEAT_AT)?,
            slot: self.entry_u32(id, SLOT_AT)?,
            generation: self.entry_u32(id, GENERATION_AT)?,
        };
        if owner.slot == 0 || self.entry_u32(id, LINK_AT)? >= self.region_len(slot)? {
            return Err(EngineError::HeapCorrupt);
        }
        Ok(HeapEntry {
            id,
            key: self.entry_u64(id, KEY_AT)?,
            tie: self.entry_u64(id, TIE_AT)?,
            owner,
        })
    }

    fn id_at(&self, slot: usize, pos: u32) -> EngineResult<u32> {
        if pos >= self.cap {
            return Err(EngineError::HeapCorrupt);
        }
        let at = plus(array_start(index(self.cap)?, slot)?, times(4, index(pos)?)?)?;
        read_u32(self.bytes, at)
    }

    fn before(&self, a: u32, b: u32) -> EngineResult<bool> {
        let left = (self.entry_u64(a, KEY_AT)?, self.entry_u64(a, TIE_AT)?);
        let right = (self.entry_u64(b, KEY_AT)?, self.entry_u64(b, TIE_AT)?);
        Ok(left < right)
    }
}

/// The heap over `bytes`. `cap` is checked against the slice length when the heap is
/// opened and again whenever it changes.
pub struct TriggerHeap<'a> {
    bytes: &'a mut [u8],
    cap: u32,
}

fn plus(a: usize, b: usize) -> EngineResult<usize> {
    a.checked_add(b).ok_or(EngineError::MathOverflow)
}

fn times(a: usize, b: usize) -> EngineResult<usize> {
    a.checked_mul(b).ok_or(EngineError::MathOverflow)
}

fn read_u32(bytes: &[u8], at: usize) -> EngineResult<u32> {
    plus(at, 4)?;
    get_array(bytes, at)
        .map(u32::from_le_bytes)
        .ok_or(EngineError::HeapCorrupt)
}

fn read_u64(bytes: &[u8], at: usize) -> EngineResult<u64> {
    plus(at, 8)?;
    get_array(bytes, at)
        .map(u64::from_le_bytes)
        .ok_or(EngineError::HeapCorrupt)
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32) -> EngineResult<()> {
    plus(at, 4)?;
    put(bytes, at, &value.to_le_bytes()).ok_or(EngineError::HeapCorrupt)
}

fn write_u64(bytes: &mut [u8], at: usize, value: u64) -> EngineResult<()> {
    plus(at, 8)?;
    put(bytes, at, &value.to_le_bytes()).ok_or(EngineError::HeapCorrupt)
}

fn zero(bytes: &mut [u8], from: usize, to: usize) -> EngineResult<()> {
    bytes
        .get_mut(from..to)
        .ok_or(EngineError::HeapCorrupt)?
        .fill(0);
    Ok(())
}

/// Where the id array of region slot `region` starts for a heap of `cap` entries.
fn array_start(cap: usize, region: usize) -> EngineResult<usize> {
    plus(
        plus(HEAP_HEADER_SIZE, times(HEAP_ENTRY_SIZE, cap)?)?,
        times(times(4, cap)?, region)?,
    )
}

/// The slice length a heap of `cap` entries needs, with no tail.
fn needed_len(cap: u32) -> EngineResult<usize> {
    plus(HEAP_HEADER_SIZE, times(HEAP_BYTES_PER_CAP, index(cap)?)?)
}

/// The capacity the slice length allows: the length must be `64 + 52 * cap + tail`
/// with `tail` below 52.
fn fits(len: usize, cap: u32) -> EngineResult<bool> {
    let needed = needed_len(cap)?;
    Ok(len
        .checked_sub(needed)
        .is_some_and(|tail| tail < HEAP_BYTES_PER_CAP))
}

impl<'a> TriggerHeap<'a> {
    /// Bytes a heap of `cap` entries needs, without the tail.
    pub fn byte_len(cap: u32) -> EngineResult<usize> {
        needed_len(cap)
    }

    /// Writes an empty heap of `cap` entries over `bytes`: the best-effort count and every
    /// byte from 16 on are zeroed, then `cap` and `next_tie` are set. The slice must be
    /// `64 + 52 * cap + tail` bytes with `tail` below 52, else `HeapCapacity`.
    pub fn init(bytes: &'a mut [u8], cap: u32) -> EngineResult<Self> {
        if !fits(bytes.len(), cap)? {
            return Err(EngineError::HeapCapacity);
        }
        let end = bytes.len();
        write_u32(bytes, BEST_EFFORT_AT, 0)?;
        zero(bytes, CAP_AT, end)?;
        write_u32(bytes, CAP_AT, cap)?;
        write_u64(bytes, NEXT_TIE_AT, TIE_NEW_BASE)?;
        Ok(Self { bytes, cap })
    }

    /// Reads the heap in `bytes`. The length rule and every counter of the header are
    /// checked; the entries and arrays are checked by `audit` and by each call.
    pub fn open(bytes: &'a mut [u8]) -> EngineResult<Self> {
        let cap = read_u32(bytes, CAP_AT)?;
        if bytes.len() < HEAP_HEADER_SIZE || !fits(bytes.len(), cap)? {
            return Err(EngineError::HeapCorrupt);
        }
        let heap = Self { bytes, cap };
        heap.check_counters()?;
        Ok(heap)
    }

    /// Raises the capacity of the heap in `bytes` to `new_cap`, moving the five id
    /// arrays to where the new capacity puts them and zeroing the new entries. The
    /// slice must already have its new length, `64 + 52 * new_cap + tail` with `tail`
    /// below 52. It never shrinks: a smaller `new_cap` is `HeapCapacity`.
    pub fn grow(bytes: &mut [u8], new_cap: u32) -> EngineResult<()> {
        let old_cap = read_u32(bytes, CAP_AT)?;
        if bytes.len() < HEAP_HEADER_SIZE || needed_len(old_cap)? > bytes.len() {
            return Err(EngineError::HeapCorrupt);
        }
        if new_cap < old_cap || !fits(bytes.len(), new_cap)? {
            return Err(EngineError::HeapCapacity);
        }
        let mut lens = [0u32; HEAP_REGIONS];
        for (slot, len) in lens.iter_mut().enumerate() {
            *len = read_u32(bytes, plus(LEN_AT, times(4, slot)?)?)?;
            if *len > old_cap {
                return Err(EngineError::HeapCorrupt);
            }
        }
        let (old, new) = (index(old_cap)?, index(new_cap)?);
        for slot in (0..HEAP_REGIONS).rev() {
            let count = times(4, index(lens.get(slot).copied().unwrap_or(0))?)?;
            let from = array_start(old, slot)?;
            let to = array_start(new, slot)?;
            if plus(from, count)? > bytes.len() || plus(to, count)? > bytes.len() {
                return Err(EngineError::HeapCorrupt);
            }
            bytes.copy_within(from..plus(from, count)?, to);
        }
        zero(
            bytes,
            plus(HEAP_HEADER_SIZE, times(HEAP_ENTRY_SIZE, old)?)?,
            plus(HEAP_HEADER_SIZE, times(HEAP_ENTRY_SIZE, new)?)?,
        )?;
        for (slot, len) in lens.iter().enumerate() {
            let start = array_start(new, slot)?;
            zero(
                bytes,
                plus(start, times(4, index(*len)?)?)?,
                plus(start, times(4, new)?)?,
            )?;
        }
        write_u32(bytes, CAP_AT, new_cap)
    }

    pub fn capacity(&self) -> u32 {
        self.cap
    }

    /// Entries in a region.
    pub fn len(&self, region: HeapRegion) -> EngineResult<u32> {
        self.region_len(region.slot())
    }

    pub fn is_empty(&self, region: HeapRegion) -> EngineResult<bool> {
        Ok(self.len(region)? == 0)
    }

    /// Conditional records of the market that hold a heap entry. A placeholder holds none.
    pub fn records(&self) -> EngineResult<u32> {
        self.reader().records()
    }

    /// Takes the next ordering number for a new record, from bits 0 to 62 of `next_tie`;
    /// bit 63 is the fire pass's (`depth_leads`) and a tie never reaches it.
    pub fn take_tie(&mut self) -> EngineResult<u64> {
        let word = read_u64(self.bytes, NEXT_TIE_AT)?;
        let tie = word & !DEPTH_LEADS;
        let next = tie
            .checked_add(1)
            .filter(|next| next & DEPTH_LEADS == 0)
            .ok_or(EngineError::MathOverflow)?;
        write_u64(self.bytes, NEXT_TIE_AT, next | (word & DEPTH_LEADS))?;
        Ok(tie)
    }

    /// Whether the next step of an exit fire pass takes its record from the depth lane
    /// first, else from the retry lane first: bit 63 of `next_tie`, which only a pass
    /// writes, so no record that is set or released moves it.
    pub fn depth_leads(&self) -> EngineResult<bool> {
        Ok(read_u64(self.bytes, NEXT_TIE_AT)? & DEPTH_LEADS != 0)
    }

    /// Records which lane leads the next fire step (`depth_leads`).
    pub fn set_depth_leads(&mut self, leads: bool) -> EngineResult<()> {
        let word = read_u64(self.bytes, NEXT_TIE_AT)?;
        let word = if leads {
            word | DEPTH_LEADS
        } else {
            word & !DEPTH_LEADS
        };
        write_u64(self.bytes, NEXT_TIE_AT, word)
    }

    /// Claims `places` heap places for records about to be created, or refuses with
    /// `HeapFull` when `records + places` would pass the capacity. The two protection
    /// places of a market slot are one call with 2.
    pub fn reserve(&mut self, places: u32) -> EngineResult<()> {
        let records = self.records()?;
        let after = records
            .checked_add(places)
            .ok_or(EngineError::MathOverflow)?;
        if after > self.cap {
            return Err(EngineError::HeapFull);
        }
        write_u32(self.bytes, RECORDS_AT, after)
    }

    /// Gives back `places` heap places. Releasing more than are held is `HeapCorrupt`.
    pub fn release(&mut self, places: u32) -> EngineResult<()> {
        let after = self
            .records()?
            .checked_sub(places)
            .ok_or(EngineError::HeapCorrupt)?;
        if after < self.best_effort()? {
            return Err(EngineError::HeapCorrupt);
        }
        write_u32(self.bytes, RECORDS_AT, after)
    }

    /// The records `records` counts that hold no protection place: every exit beyond a
    /// position's first take profit and first stop loss.
    pub fn best_effort(&self) -> EngineResult<u32> {
        self.reader().best_effort()
    }

    /// `HeapReader::holds_ledger_of`.
    pub fn holds_ledger_of(&self, seats: u32) -> EngineResult<bool> {
        self.reader().holds_ledger_of(seats)
    }

    /// The best-effort records the heap may hold beside a ledger of `seats` seats: its
    /// capacity less `PLACES_PER_SEAT` entries for every seat, which only the places of
    /// the seats' positions may use, and zero when that is all of it.
    pub fn best_effort_room(&self, seats: u32) -> u32 {
        self.cap
            .saturating_sub(seats.saturating_mul(PLACES_PER_SEAT))
    }

    /// `reserve` for `places` records that hold no protection place, refused with
    /// `HeapBestEffortFull` when the best-effort count would pass `best_effort_room`, so
    /// that the places of every seat of the ledger always find their entries. Nothing is
    /// written for a refusal.
    pub fn reserve_best_effort(&mut self, places: u32, seats: u32) -> EngineResult<()> {
        let after = self
            .best_effort()?
            .checked_add(places)
            .ok_or(EngineError::MathOverflow)?;
        if after > self.best_effort_room(seats) {
            return Err(EngineError::HeapBestEffortFull);
        }
        self.reserve(places)?;
        write_u32(self.bytes, BEST_EFFORT_AT, after)
    }

    /// Gives back `places` best-effort records with their heap places. Releasing more than
    /// are counted is `HeapCorrupt`.
    pub fn release_best_effort(&mut self, places: u32) -> EngineResult<()> {
        let after = self
            .best_effort()?
            .checked_sub(places)
            .ok_or(EngineError::HeapCorrupt)?;
        write_u32(self.bytes, BEST_EFFORT_AT, after)?;
        self.release(places)
    }

    /// Adds an entry to `region` and returns its stable id. `value` is the trigger
    /// price, or the retry time for `Retry`; the region turns it into the key. The
    /// owner's `slot` must not be 0. An entry id or a region position is always
    /// available while the caller has reserved a place per record (`HeapFull` is
    /// otherwise the answer).
    pub fn insert(
        &mut self,
        region: HeapRegion,
        value: u64,
        tie: u64,
        owner: HeapOwner,
    ) -> EngineResult<u32> {
        if owner.slot == 0 {
            return Err(EngineError::InvariantBroken);
        }
        let slot = region.slot();
        let len = self.region_len(slot)?;
        if len >= self.cap {
            return Err(EngineError::HeapFull);
        }
        let bump = read_u32(self.bytes, BUMP_AT)?;
        let free_head = read_u32(self.bytes, FREE_HEAD_AT)?;
        let free_len = read_u32(self.bytes, FREE_LEN_AT)?;
        let (id, bump, free_head, free_len) = match free_head.checked_sub(1) {
            Some(id) => {
                let entry_slot = self.entry_u32(id, SLOT_AT)?;
                let next = self.entry_u32(id, LINK_AT)?;
                let left = free_len.checked_sub(1).ok_or(EngineError::HeapCorrupt)?;
                if id >= bump || entry_slot != 0 || (next == 0) != (left == 0) {
                    return Err(EngineError::HeapCorrupt);
                }
                (id, bump, next, left)
            }
            None => {
                if bump >= self.cap || free_len != 0 {
                    return Err(if free_len != 0 {
                        EngineError::HeapCorrupt
                    } else {
                        EngineError::HeapFull
                    });
                }
                let after = bump.checked_add(1).ok_or(EngineError::MathOverflow)?;
                (bump, after, 0, 0)
            }
        };
        self.set_entry_u64(id, KEY_AT, region.key(value))?;
        self.set_entry_u64(id, TIE_AT, tie)?;
        self.set_entry_u32(id, SEAT_AT, owner.seat)?;
        self.set_entry_u32(id, SLOT_AT, owner.slot)?;
        self.set_entry_u32(id, GENERATION_AT, owner.generation)?;
        self.push(slot, id)?;
        write_u32(self.bytes, BUMP_AT, bump)?;
        write_u32(self.bytes, FREE_HEAD_AT, free_head)?;
        write_u32(self.bytes, FREE_LEN_AT, free_len)?;
        Ok(id)
    }

    /// Removes the entry `id` of `region`, which is the record's own `where`. The
    /// entry must name `owner` and sit where its `link` says in that region, else
    /// `HeapCorrupt`. The id becomes free and may be handed out again.
    pub fn remove(&mut self, region: HeapRegion, id: u32, owner: HeapOwner) -> EngineResult<()> {
        let slot = region.slot();
        let pos = self.locate(slot, id, owner)?;
        self.detach(slot, pos)?;
        self.free_entry(id)
    }

    /// The live entry `id` of `region`, which must name `owner` and sit where its `link`
    /// says, else `HeapCorrupt`. Writes nothing.
    pub(crate) fn entry_of(
        &self,
        region: HeapRegion,
        id: u32,
        owner: HeapOwner,
    ) -> EngineResult<HeapEntry> {
        let slot = region.slot();
        self.locate(slot, id, owner)?;
        self.entry(slot, id)
    }

    /// The heap, read through shared bytes.
    pub fn reader(&self) -> HeapReader<'_> {
        HeapReader {
            bytes: self.bytes,
            cap: self.cap,
        }
    }

    /// The entry that fires first in `region`, if any.
    pub fn peek(&self, region: HeapRegion) -> EngineResult<Option<HeapEntry>> {
        let slot = region.slot();
        if self.region_len(slot)? == 0 {
            return Ok(None);
        }
        let id = self.id_at(slot, 0)?;
        self.entry(slot, id).map(Some)
    }

    /// Removes and returns the root of `region`, if any.
    pub fn pop(&mut self, region: HeapRegion) -> EngineResult<Option<HeapEntry>> {
        let Some(root) = self.peek(region)? else {
            return Ok(None);
        };
        let slot = region.slot();
        self.detach(slot, 0)?;
        self.free_entry(root.id)?;
        Ok(Some(root))
    }

    /// Moves the entry `id` out of `from` into `to` with `value` as its key there: a
    /// trigger price, or the retry time for `Retry`. The id and the tie stay. `from` and
    /// `to` may be the same region, which only changes the key. A corrupt entry is
    /// `HeapCorrupt`, and nothing is written for it.
    pub fn move_entry(
        &mut self,
        from: HeapRegion,
        to: HeapRegion,
        id: u32,
        owner: HeapOwner,
        value: u64,
    ) -> EngineResult<()> {
        if from != to && self.region_len(to.slot())? >= self.cap {
            return Err(EngineError::HeapFull);
        }
        let pos = self.locate(from.slot(), id, owner)?;
        self.detach(from.slot(), pos)?;
        self.set_entry_u64(id, KEY_AT, to.key(value))?;
        self.push(to.slot(), id)
    }

    /// Checks every property the bytes promise, writing nothing: the counters, each
    /// region as a heap on `(key, tie)`, every id array slot naming a live entry whose
    /// `link` is its position, no entry in two places, every live entry in a region,
    /// the free list a simple path through exactly the free entries, and the entries
    /// beyond `ent_bump` all zero.
    pub fn audit(&self) -> EngineResult<()> {
        self.check_counters()?;
        let bump = read_u32(self.bytes, BUMP_AT)?;
        let free_len = read_u32(self.bytes, FREE_LEN_AT)?;
        let mut placed: u32 = 0;
        for slot in 0..HEAP_REGIONS {
            let len = self.region_len(slot)?;
            placed = placed.checked_add(len).ok_or(EngineError::HeapCorrupt)?;
            for pos in 0..len {
                let id = self.id_at(slot, pos)?;
                if id >= bump
                    || self.entry_u32(id, SLOT_AT)? == 0
                    || self.entry_u32(id, LINK_AT)? != pos
                {
                    return Err(EngineError::HeapCorrupt);
                }
                if let Some(above) = pos.checked_sub(1) {
                    let parent = self.id_at(slot, above / 2)?;
                    if self.before(id, parent)? {
                        return Err(EngineError::HeapCorrupt);
                    }
                }
                for other in 0..slot {
                    if pos < self.region_len(other)? && self.id_at(other, pos)? == id {
                        return Err(EngineError::HeapCorrupt);
                    }
                }
            }
        }
        let live = bump.checked_sub(free_len).ok_or(EngineError::HeapCorrupt)?;
        if placed != live {
            return Err(EngineError::HeapCorrupt);
        }
        let mut walked: u32 = 0;
        let mut next = read_u32(self.bytes, FREE_HEAD_AT)?;
        while let Some(id) = next.checked_sub(1) {
            if id >= bump || self.entry_u32(id, SLOT_AT)? != 0 || walked >= free_len {
                return Err(EngineError::HeapCorrupt);
            }
            walked = walked.checked_add(1).ok_or(EngineError::HeapCorrupt)?;
            next = self.entry_u32(id, LINK_AT)?;
        }
        if walked != free_len {
            return Err(EngineError::HeapCorrupt);
        }
        for id in bump..self.cap {
            let start = self.entry_start(id)?;
            let end = plus(start, HEAP_ENTRY_SIZE)?;
            let entry = self.bytes.get(start..end).ok_or(EngineError::HeapCorrupt)?;
            if entry.iter().any(|byte| *byte != 0) {
                return Err(EngineError::HeapCorrupt);
            }
        }
        Ok(())
    }

    fn check_counters(&self) -> EngineResult<()> {
        self.reader().check_counters()
    }

    fn region_len(&self, slot: usize) -> EngineResult<u32> {
        self.reader().region_len(slot)
    }

    fn set_region_len(&mut self, slot: usize, len: u32) -> EngineResult<()> {
        write_u32(self.bytes, plus(LEN_AT, times(4, slot)?)?, len)
    }

    fn entry_start(&self, id: u32) -> EngineResult<usize> {
        self.reader().entry_start(id)
    }

    fn entry_u32(&self, id: u32, field: usize) -> EngineResult<u32> {
        self.reader().entry_u32(id, field)
    }

    fn set_entry_u32(&mut self, id: u32, field: usize, value: u32) -> EngineResult<()> {
        let at = plus(self.entry_start(id)?, field)?;
        write_u32(self.bytes, at, value)
    }

    fn set_entry_u64(&mut self, id: u32, field: usize, value: u64) -> EngineResult<()> {
        let at = plus(self.entry_start(id)?, field)?;
        write_u64(self.bytes, at, value)
    }

    fn entry(&self, slot: usize, id: u32) -> EngineResult<HeapEntry> {
        self.reader().entry(slot, id)
    }

    fn id_at(&self, slot: usize, pos: u32) -> EngineResult<u32> {
        self.reader().id_at(slot, pos)
    }

    fn set_id_at(&mut self, slot: usize, pos: u32, id: u32) -> EngineResult<()> {
        if pos >= self.cap {
            return Err(EngineError::HeapCorrupt);
        }
        let at = plus(array_start(index(self.cap)?, slot)?, times(4, index(pos)?)?)?;
        write_u32(self.bytes, at, id)
    }

    fn before(&self, a: u32, b: u32) -> EngineResult<bool> {
        self.reader().before(a, b)
    }

    fn swap(&mut self, slot: usize, i: u32, j: u32) -> EngineResult<()> {
        let a = self.id_at(slot, i)?;
        let b = self.id_at(slot, j)?;
        self.set_id_at(slot, i, b)?;
        self.set_id_at(slot, j, a)?;
        self.set_entry_u32(a, LINK_AT, j)?;
        self.set_entry_u32(b, LINK_AT, i)
    }

    fn sift_up(&mut self, slot: usize, mut pos: u32) -> EngineResult<()> {
        while let Some(above) = pos.checked_sub(1) {
            let parent = above / 2;
            let child_id = self.id_at(slot, pos)?;
            let parent_id = self.id_at(slot, parent)?;
            if !self.before(child_id, parent_id)? {
                break;
            }
            self.swap(slot, parent, pos)?;
            pos = parent;
        }
        Ok(())
    }

    fn sift_down(&mut self, slot: usize, mut pos: u32, len: u32) -> EngineResult<()> {
        loop {
            let Some(left) = pos
                .checked_mul(2)
                .and_then(|doubled| doubled.checked_add(1))
            else {
                return Ok(());
            };
            if left >= len {
                return Ok(());
            }
            let mut best = left;
            if let Some(right) = left.checked_add(1) {
                if right < len && self.before(self.id_at(slot, right)?, self.id_at(slot, left)?)? {
                    best = right;
                }
            }
            if !self.before(self.id_at(slot, best)?, self.id_at(slot, pos)?)? {
                return Ok(());
            }
            self.swap(slot, pos, best)?;
            pos = best;
        }
    }

    /// Appends the entry `id` to a region and sifts it up.
    fn push(&mut self, slot: usize, id: u32) -> EngineResult<()> {
        let len = self.region_len(slot)?;
        let after = len.checked_add(1).ok_or(EngineError::MathOverflow)?;
        self.set_id_at(slot, len, id)?;
        self.set_entry_u32(id, LINK_AT, len)?;
        self.set_region_len(slot, after)?;
        self.sift_up(slot, len)
    }

    /// The position of the entry `id` in a region, once it is known to name `owner`.
    fn locate(&self, slot: usize, id: u32, owner: HeapOwner) -> EngineResult<u32> {
        let bump = read_u32(self.bytes, BUMP_AT)?;
        if owner.slot == 0
            || id >= bump
            || self.entry_u32(id, SLOT_AT)? != owner.slot
            || self.entry_u32(id, SEAT_AT)? != owner.seat
            || self.entry_u32(id, GENERATION_AT)? != owner.generation
        {
            return Err(EngineError::HeapCorrupt);
        }
        let pos = self.entry_u32(id, LINK_AT)?;
        if pos >= self.region_len(slot)? || self.id_at(slot, pos)? != id {
            return Err(EngineError::HeapCorrupt);
        }
        Ok(pos)
    }

    /// Takes the entry at `pos` out of a region's array: the last id fills its place
    /// and sifts, unless it was the last. The entry itself is left as it was.
    fn detach(&mut self, slot: usize, pos: u32) -> EngineResult<()> {
        let len = self.region_len(slot)?;
        let last = len.checked_sub(1).ok_or(EngineError::HeapCorrupt)?;
        let last_id = self.id_at(slot, last)?;
        self.set_region_len(slot, last)?;
        self.set_id_at(slot, last, 0)?;
        if pos != last {
            self.set_id_at(slot, pos, last_id)?;
            self.set_entry_u32(last_id, LINK_AT, pos)?;
            self.sift_up(slot, pos)?;
            let at = self.entry_u32(last_id, LINK_AT)?;
            self.sift_down(slot, at, last)?;
        }
        Ok(())
    }

    fn free_entry(&mut self, id: u32) -> EngineResult<()> {
        let head = read_u32(self.bytes, FREE_HEAD_AT)?;
        let free_len = read_u32(self.bytes, FREE_LEN_AT)?;
        let after = free_len.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let linked = id.checked_add(1).ok_or(EngineError::MathOverflow)?;
        self.set_entry_u64(id, KEY_AT, 0)?;
        self.set_entry_u64(id, TIE_AT, 0)?;
        self.set_entry_u32(id, SEAT_AT, 0)?;
        self.set_entry_u32(id, SLOT_AT, 0)?;
        self.set_entry_u32(id, GENERATION_AT, 0)?;
        self.set_entry_u32(id, LINK_AT, head)?;
        write_u32(self.bytes, FREE_HEAD_AT, linked)?;
        write_u32(self.bytes, FREE_LEN_AT, after)
    }
}
