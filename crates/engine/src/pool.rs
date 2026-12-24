use core::marker::PhantomData;
use core::mem::size_of;

use bytemuck::{Pod, Zeroable};

use crate::error::{EngineError, EngineResult};
use crate::math::index;

/// Bytes of one slot: a 16-byte header and a 112-byte record body.
pub const POOL_SLOT_SIZE: usize = 128;
pub const POOL_SLOT_HEADER_SIZE: usize = 16;
pub const POOL_BODY_SIZE: usize = POOL_SLOT_SIZE - POOL_SLOT_HEADER_SIZE;
pub const POOL_HEADER_SIZE: usize = 48;

/// Never handed out, or retired when its generation could not rise any further.
pub const SLOT_UNUSED: u8 = 0;
/// Free and linked into the free list.
pub const SLOT_FREE: u8 = 1;
pub const SLOT_LIVE: u8 = 2;

pub const POOL_KIND_POSITION: u8 = 1;
pub const POOL_KIND_EXIT: u8 = 2;

/// `SlotHeader.flags` bit 0: a privileged claim took the slot from the page's reserve.
pub const SLOT_FROM_RESERVE: u8 = 1;

/// Counters and settings of a pool. `bump` is the number of slots ever handed out:
/// slots `0..bump` are live, free-listed or retired, slots `bump..capacity` are zero.
/// `free_head` and the slot links count from 1, so 0 means none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PoolHeader {
    pub capacity: u32,
    pub bump: u32,
    pub free_head: u32,
    pub free_len: u32,
    pub live_position: u32,
    pub live_exit: u32,
    pub limit_position: u32,
    pub limit_exit: u32,
    /// Slots only a privileged claim may take.
    pub reserve: u32,
    pub _padding: [u8; 12],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SlotHeader {
    pub tag: u8,
    pub kind: u8,
    /// `SLOT_FROM_RESERVE` while the slot's claim took it from the reserve; set by that
    /// claim and cleared by the release that frees the slot, so it lasts as long as the
    /// claim.
    pub flags: u8,
    pub _padding: u8,
    /// Rises by one each time the slot is released; a claim leaves it alone.
    pub generation: u32,
    pub next_free: u32,
    pub owner_seat: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PoolSlot {
    pub header: SlotHeader,
    pub body: [u8; POOL_BODY_SIZE],
}

const _: () = assert!(size_of::<PoolHeader>() == POOL_HEADER_SIZE);
const _: () = assert!(size_of::<SlotHeader>() == POOL_SLOT_HEADER_SIZE);
const _: () = assert!(size_of::<PoolSlot>() == POOL_SLOT_SIZE);

impl PoolHeader {
    fn live(&self, kind: u8) -> u32 {
        if kind == POOL_KIND_EXIT {
            self.live_exit
        } else {
            self.live_position
        }
    }

    fn live_mut(&mut self, kind: u8) -> &mut u32 {
        if kind == POOL_KIND_EXIT {
            &mut self.live_exit
        } else {
            &mut self.live_position
        }
    }

    fn limit(&self, kind: u8) -> u32 {
        if kind == POOL_KIND_EXIT {
            self.limit_exit
        } else {
            self.limit_position
        }
    }

    /// Slots that can still be claimed: the free list plus the never-used tail.
    fn available(&self) -> EngineResult<u32> {
        let unused = self
            .capacity
            .checked_sub(self.bump)
            .ok_or(EngineError::PoolCorrupt)?;
        self.free_len
            .checked_add(unused)
            .ok_or(EngineError::MathOverflow)
    }

    /// The page's supply: the slots every claim but a privileged one may take, those that
    /// can still be claimed less the reserve, and 0 when the reserve covers them all.
    pub fn open(&self) -> EngineResult<u32> {
        Ok(self.available()?.saturating_sub(self.reserve))
    }
}

/// What a slot holds. The type decides the kind byte, so a position handle cannot
/// release or resolve an exit.
pub trait PoolKind {
    const CODE: u8;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitKind;

impl PoolKind for PositionKind {
    const CODE: u8 = POOL_KIND_POSITION;
}

impl PoolKind for ExitKind {
    const CODE: u8 = POOL_KIND_EXIT;
}

/// A claimed slot: its index and the generation it had when claimed. It stops
/// resolving the moment the slot is released.
#[derive(Debug, PartialEq, Eq)]
pub struct Handle<K: PoolKind> {
    pub index: u32,
    pub generation: u32,
    kind: PhantomData<K>,
}

pub type PositionHandle = Handle<PositionKind>;
pub type ExitHandle = Handle<ExitKind>;

impl<K: PoolKind> Clone for Handle<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: PoolKind> Copy for Handle<K> {}

impl<K: PoolKind> Handle<K> {
    pub const fn new(index: u32, generation: u32) -> Self {
        Self {
            index,
            generation,
            kind: PhantomData,
        }
    }

    /// The index in the low 32 bits, the generation in the high 32.
    pub const fn to_u64(self) -> u64 {
        let index = self.index.to_le_bytes();
        let generation = self.generation.to_le_bytes();
        u64::from_le_bytes([
            index[0],
            index[1],
            index[2],
            index[3],
            generation[0],
            generation[1],
            generation[2],
            generation[3],
        ])
    }

    pub const fn from_u64(encoded: u64) -> Self {
        let bytes = encoded.to_le_bytes();
        Self::new(
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        )
    }
}

/// A pool over one byte slice: a `PoolHeader` and then as many whole slots as fit.
/// A refused call changes no byte of the slice.
pub struct Pool<'a> {
    header: &'a mut PoolHeader,
    slots: &'a mut [PoolSlot],
}

impl<'a> Pool<'a> {
    /// Reads the pool in `bytes`, which must be 4-byte aligned and hold the header.
    /// The stored counters are not trusted: every call checks what it relies on.
    pub fn from_bytes(bytes: &'a mut [u8]) -> EngineResult<Self> {
        let (header_bytes, rest) = bytes
            .split_at_mut_checked(POOL_HEADER_SIZE)
            .ok_or(EngineError::PoolCorrupt)?;
        let slot_count = rest
            .len()
            .checked_div(POOL_SLOT_SIZE)
            .ok_or(EngineError::MathOverflow)?;
        let slot_bytes = slot_count
            .checked_mul(POOL_SLOT_SIZE)
            .ok_or(EngineError::MathOverflow)?;
        let (slot_bytes, _) = rest
            .split_at_mut_checked(slot_bytes)
            .ok_or(EngineError::PoolCorrupt)?;
        Ok(Self {
            header: bytemuck::try_from_bytes_mut(header_bytes)
                .map_err(|_| EngineError::PoolCorrupt)?,
            slots: bytemuck::try_cast_slice_mut(slot_bytes)
                .map_err(|_| EngineError::PoolCorrupt)?,
        })
    }

    /// Bytes a pool of `capacity` slots needs.
    pub fn byte_len(capacity: usize) -> EngineResult<usize> {
        capacity
            .checked_mul(POOL_SLOT_SIZE)
            .and_then(|slots| slots.checked_add(POOL_HEADER_SIZE))
            .ok_or(EngineError::MathOverflow)
    }

    pub fn header(&self) -> &PoolHeader {
        self.header
    }

    pub fn slots(&self) -> &[PoolSlot] {
        self.slots
    }

    /// Slots that can still be claimed: the free list plus the never-used tail.
    fn available(&self) -> EngineResult<u32> {
        if index(self.header.capacity)? > self.slots.len() {
            return Err(EngineError::PoolCorrupt);
        }
        self.header.available()
    }

    /// Takes the free list head, or else the next never-used slot, and makes it live.
    /// The kind limit, then a full pool, then the reserve are checked in that order; the
    /// reserve is skipped when `privileged`, and a privileged claim that finds no free
    /// slot above the reserve marks the slot it takes `SLOT_FROM_RESERVE`. The slot's
    /// generation is left as it was.
    /// A head that is not a free-listed slot below `bump`, or a list whose length
    /// disagrees with its links, is `PoolCorrupt`.
    pub fn claim<K: PoolKind>(
        &mut self,
        owner_seat: u32,
        privileged: bool,
    ) -> EngineResult<Handle<K>> {
        let available = self.available()?;
        let live = self.header.live(K::CODE);
        if live >= self.header.limit(K::CODE) {
            return Err(EngineError::PoolKindLimit);
        }
        if available == 0 {
            return Err(EngineError::PoolFull);
        }
        let from_reserve = available <= self.header.reserve;
        if from_reserve && !privileged {
            return Err(EngineError::PoolReserveOnly);
        }
        let live = live.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let (taken, free_head, free_len, bump) = match self.header.free_head.checked_sub(1) {
            Some(taken) => {
                let slot = self
                    .slots
                    .get(index(taken)?)
                    .ok_or(EngineError::PoolCorrupt)?;
                let free_len = self
                    .header
                    .free_len
                    .checked_sub(1)
                    .ok_or(EngineError::PoolCorrupt)?;
                let next = slot.header.next_free;
                let list_ends_here = (next == 0) == (free_len == 0);
                if slot.header.tag != SLOT_FREE
                    || taken >= self.header.bump
                    || next > self.header.bump
                    || !list_ends_here
                {
                    return Err(EngineError::PoolCorrupt);
                }
                (taken, next, free_len, self.header.bump)
            }
            None => {
                let taken = self.header.bump;
                let slot = self
                    .slots
                    .get(index(taken)?)
                    .ok_or(EngineError::PoolCorrupt)?;
                if slot.header.tag != SLOT_UNUSED || self.header.free_len != 0 {
                    return Err(EngineError::PoolCorrupt);
                }
                let bump = taken.checked_add(1).ok_or(EngineError::MathOverflow)?;
                (taken, 0, 0, bump)
            }
        };
        let slot = self
            .slots
            .get_mut(index(taken)?)
            .ok_or(EngineError::PoolCorrupt)?;
        let generation = slot.header.generation;
        slot.header.tag = SLOT_LIVE;
        slot.header.kind = K::CODE;
        slot.header.flags = if from_reserve { SLOT_FROM_RESERVE } else { 0 };
        slot.header.next_free = 0;
        slot.header.owner_seat = owner_seat;
        slot.body = [0; POOL_BODY_SIZE];
        self.header.free_head = free_head;
        self.header.free_len = free_len;
        self.header.bump = bump;
        *self.header.live_mut(K::CODE) = live;
        Ok(Handle::new(taken, generation))
    }

    /// Frees the slot the handle names, or refuses with `PoolStaleHandle` when that slot
    /// is not live with the handle's kind and generation. The slot's generation rises
    /// by one and its body, kind, flags and owner are cleared. A slot whose generation is
    /// already `u32::MAX` is retired instead: it stays out of the free list for good.
    pub fn release<K: PoolKind>(&mut self, handle: Handle<K>) -> EngineResult<()> {
        let live = self.header.live(K::CODE);
        let free_head = self.header.free_head;
        let free_len = self.header.free_len;
        let slot = live_slot_mut(self.slots, self.header.bump, handle)
            .ok_or(EngineError::PoolStaleHandle)?;
        let live = live.checked_sub(1).ok_or(EngineError::PoolCorrupt)?;
        match slot.header.generation.checked_add(1) {
            Some(generation) => {
                let free_len = free_len.checked_add(1).ok_or(EngineError::MathOverflow)?;
                let linked = handle
                    .index
                    .checked_add(1)
                    .ok_or(EngineError::MathOverflow)?;
                slot.header.tag = SLOT_FREE;
                slot.header.generation = generation;
                slot.header.next_free = free_head;
                self.header.free_head = linked;
                self.header.free_len = free_len;
            }
            None => slot.header.tag = SLOT_UNUSED,
        }
        slot.header.kind = 0;
        slot.header.flags = 0;
        slot.header.owner_seat = 0;
        slot.body = [0; POOL_BODY_SIZE];
        *self.header.live_mut(K::CODE) = live;
        Ok(())
    }

    /// Gives the live slot the handle names a new handle, its generation one higher, and
    /// keeps its body, owner and kind, so the old handle names nothing from now on.
    /// `PoolStaleHandle` when that slot is not live with the handle's kind and generation,
    /// and `MathOverflow` for a slot whose generation is already `u32::MAX`.
    pub fn reissue<K: PoolKind>(&mut self, handle: Handle<K>) -> EngineResult<Handle<K>> {
        let slot = live_slot_mut(self.slots, self.header.bump, handle)
            .ok_or(EngineError::PoolStaleHandle)?;
        let generation = slot
            .header
            .generation
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
        slot.header.generation = generation;
        Ok(Handle::new(handle.index, generation))
    }

    /// Whether the live slot the handle names was taken from the reserve, and `None`
    /// when no live slot has the handle's kind and generation.
    pub fn from_reserve<K: PoolKind>(&self, handle: Handle<K>) -> Option<bool> {
        let slot = self.slots.get(live_index(self.header.bump, handle)?)?;
        names_slot(slot, handle).then_some(slot.header.flags & SLOT_FROM_RESERVE != 0)
    }

    /// The record body of the live slot the handle names, and nothing otherwise.
    pub fn resolve<K: PoolKind>(&self, handle: Handle<K>) -> Option<&[u8; POOL_BODY_SIZE]> {
        let slot = self.slots.get(live_index(self.header.bump, handle)?)?;
        names_slot(slot, handle).then_some(&slot.body)
    }

    pub fn resolve_mut<K: PoolKind>(
        &mut self,
        handle: Handle<K>,
    ) -> Option<&mut [u8; POOL_BODY_SIZE]> {
        live_slot_mut(self.slots, self.header.bump, handle).map(|slot| &mut slot.body)
    }

    /// `resolve`, and only when the slot was claimed for `owner_seat`, so a handle can
    /// never read a slot another seat holds.
    pub fn resolve_owned<K: PoolKind>(
        &self,
        handle: Handle<K>,
        owner_seat: u32,
    ) -> Option<&[u8; POOL_BODY_SIZE]> {
        let slot = self.slots.get(live_index(self.header.bump, handle)?)?;
        (names_slot(slot, handle) && slot.header.owner_seat == owner_seat).then_some(&slot.body)
    }

    pub fn resolve_owned_mut<K: PoolKind>(
        &mut self,
        handle: Handle<K>,
        owner_seat: u32,
    ) -> Option<&mut [u8; POOL_BODY_SIZE]> {
        live_slot_mut(self.slots, self.header.bump, handle)
            .filter(|slot| slot.header.owner_seat == owner_seat)
            .map(|slot| &mut slot.body)
    }

    /// Whether `ordinary` more unprivileged claims and `privileged` more privileged claims
    /// of kind `K` would all be granted now, in whatever order they are made, with the
    /// errors `claim` gives, in its order: the kind limit, a full pool, then the reserve,
    /// which only the unprivileged claims must leave untouched. The reserve is weighed only
    /// when an unprivileged claim is made, and a reserve and claims past `u32::MAX` read as
    /// past every page's slots, so no reserve turns a privileged claim into an arithmetic
    /// error. Changes nothing.
    pub fn admits<K: PoolKind>(&self, ordinary: u32, privileged: u32) -> EngineResult<()> {
        let available = self.available()?;
        let claims = ordinary
            .checked_add(privileged)
            .ok_or(EngineError::MathOverflow)?;
        let live = self
            .header
            .live(K::CODE)
            .checked_add(claims)
            .ok_or(EngineError::MathOverflow)?;
        if live > self.header.limit(K::CODE) {
            return Err(EngineError::PoolKindLimit);
        }
        if available < claims {
            return Err(EngineError::PoolFull);
        }
        let leaves_the_reserve = self
            .header
            .reserve
            .checked_add(claims)
            .is_some_and(|floor| available >= floor);
        if ordinary > 0 && !leaves_the_reserve {
            return Err(EngineError::PoolReserveOnly);
        }
        Ok(())
    }

    /// `admits` for one call's claims of both kinds together: `positions` unprivileged and
    /// `privileged` privileged claims of kind position, and `exits` unprivileged claims of
    /// kind exit, each kind against its own limit and all of them against the free slots
    /// and the reserve. Changes nothing.
    pub fn admits_both(&self, positions: u32, privileged: u32, exits: u32) -> EngineResult<()> {
        let held = |kind: u8, claims: u32| {
            self.header
                .live(kind)
                .checked_add(claims)
                .ok_or(EngineError::MathOverflow)
        };
        let position_claims = positions
            .checked_add(privileged)
            .ok_or(EngineError::MathOverflow)?;
        let over = |kind: u8, claims: u32| -> EngineResult<bool> {
            Ok(claims > 0 && held(kind, claims)? > self.header.limit(kind))
        };
        if over(POOL_KIND_POSITION, position_claims)? || over(POOL_KIND_EXIT, exits)? {
            return Err(EngineError::PoolKindLimit);
        }
        let ordinary = positions
            .checked_add(exits)
            .ok_or(EngineError::MathOverflow)?;
        let claims = ordinary
            .checked_add(privileged)
            .ok_or(EngineError::MathOverflow)?;
        let available = self.available()?;
        if available < claims {
            return Err(EngineError::PoolFull);
        }
        let leaves_the_reserve = self
            .header
            .reserve
            .checked_add(claims)
            .is_some_and(|floor| available >= floor);
        if ordinary > 0 && !leaves_the_reserve {
            return Err(EngineError::PoolReserveOnly);
        }
        Ok(())
    }

    /// Raises the capacity. It never shrinks, and the slice must hold the new slots.
    pub fn grow(&mut self, new_capacity: u32) -> EngineResult<()> {
        if new_capacity < self.header.capacity || index(new_capacity)? > self.slots.len() {
            return Err(EngineError::PoolCapacity);
        }
        self.header.capacity = new_capacity;
        Ok(())
    }

    /// Sets the most live slots of each kind. A limit below the live count only stops
    /// new claims of that kind.
    pub fn set_limits(&mut self, position: u32, exit: u32) {
        self.header.limit_position = position;
        self.header.limit_exit = exit;
    }

    pub fn set_reserve(&mut self, reserve: u32) {
        self.header.reserve = reserve;
    }
}

fn live_slot_mut<K: PoolKind>(
    slots: &mut [PoolSlot],
    bump: u32,
    handle: Handle<K>,
) -> Option<&mut PoolSlot> {
    let slot = slots.get_mut(live_index(bump, handle)?)?;
    names_slot(slot, handle).then_some(slot)
}

fn live_index<K: PoolKind>(bump: u32, handle: Handle<K>) -> Option<usize> {
    if handle.index >= bump {
        return None;
    }
    index(handle.index).ok()
}

fn names_slot<K: PoolKind>(slot: &PoolSlot, handle: Handle<K>) -> bool {
    slot.header.tag == SLOT_LIVE
        && slot.header.kind == K::CODE
        && slot.header.generation == handle.generation
}
