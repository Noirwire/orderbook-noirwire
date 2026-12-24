//! The prepaid slot pool: each rule on its own, a model with no free list run against
//! the pool on random histories, and a pool whose bytes were corrupted by hand.

mod common;

use common::pool::{claim_as, release_as, reserve_mark, resolve_as};
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use std::collections::HashSet;

struct Storage(Vec<u64>);

impl Storage {
    fn zeroed(slots: usize) -> Self {
        let bytes = Pool::byte_len(slots).unwrap();
        Self(vec![0; bytes / 8])
    }

    fn with_capacity(slots: usize, capacity: u32, limits: (u32, u32), reserve: u32) -> Self {
        let mut storage = Self::zeroed(slots);
        let mut pool = storage.pool();
        pool.grow(capacity).unwrap();
        pool.set_limits(limits.0, limits.1);
        pool.set_reserve(reserve);
        storage
    }

    fn of_size(slots: u32) -> Self {
        Self::with_capacity(slots as usize, slots, (slots, slots), 0)
    }

    fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.0)
    }

    fn pool(&mut self) -> Pool<'_> {
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut self.0)).unwrap()
    }

    fn header_mut(&mut self) -> &mut PoolHeader {
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut self.0);
        bytemuck::from_bytes_mut(&mut bytes[..POOL_HEADER_SIZE])
    }

    fn slot_mut(&mut self, index: usize) -> &mut PoolSlot {
        let from = POOL_HEADER_SIZE + index * POOL_SLOT_SIZE;
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut self.0);
        bytemuck::from_bytes_mut(&mut bytes[from..from + POOL_SLOT_SIZE])
    }

    fn check(&mut self) -> Result<(), &'static str> {
        check_invariants(&self.pool())
    }

    fn header(&mut self) -> PoolHeader {
        *self.pool().header()
    }
}

/// Structure of a pool: counts agree with the slots, the free list is a simple path of
/// exactly `free_len` free-listed slots, and untouched slots are zero. A slot retired
/// at the top generation is below `bump` but off the list.
fn check_invariants(pool: &Pool) -> Result<(), &'static str> {
    let header = pool.header();
    let slots = pool.slots();
    if header.capacity as usize > slots.len() {
        return Err("capacity beyond the slice");
    }
    if header.bump > header.capacity {
        return Err("bump beyond capacity");
    }
    let bump = header.bump as usize;
    let (mut positions, mut exits, mut listed, mut retired) = (0u32, 0u32, 0u32, 0u32);
    for (at, slot) in slots.iter().enumerate() {
        if at >= bump {
            if bytemuck::bytes_of(slot).iter().any(|byte| *byte != 0) {
                return Err("a never-used slot is not zero");
            }
            continue;
        }
        let cleared = slot.header.kind == 0
            && slot.header.flags == 0
            && slot.header.owner_seat == 0
            && slot.body.iter().all(|byte| *byte == 0);
        match slot.header.tag {
            SLOT_UNUSED => {
                retired += 1;
                if slot.header.generation != u32::MAX || slot.header.next_free != 0 || !cleared {
                    return Err("a retired slot is not cleared at the top generation");
                }
            }
            SLOT_FREE => {
                listed += 1;
                if !cleared {
                    return Err("a free slot is not cleared");
                }
            }
            SLOT_LIVE => match slot.header.kind {
                POOL_KIND_POSITION => positions += 1,
                POOL_KIND_EXIT => exits += 1,
                _ => return Err("a live slot has no kind"),
            },
            _ => return Err("unknown tag"),
        }
    }
    if positions != header.live_position || exits != header.live_exit {
        return Err("live counts disagree with the slots");
    }
    if listed != header.free_len {
        return Err("free_len disagrees with the free-listed slots");
    }
    if u64::from(positions) + u64::from(exits) + u64::from(listed) + u64::from(retired)
        != u64::from(header.bump)
    {
        return Err("live + free + retired is not bump");
    }
    let mut seen = vec![false; slots.len()];
    let mut walked = 0u32;
    let mut cursor = header.free_head;
    while cursor != 0 {
        walked += 1;
        if walked > header.free_len {
            return Err("the free list is longer than free_len or loops");
        }
        let at = (cursor - 1) as usize;
        if at >= bump {
            return Err("the free list leaves the handed-out slots");
        }
        if seen[at] {
            return Err("the free list visits a slot twice");
        }
        seen[at] = true;
        if slots[at].header.tag != SLOT_FREE {
            return Err("the free list reaches a slot that is not free-listed");
        }
        cursor = slots[at].header.next_free;
    }
    if walked != header.free_len {
        return Err("the free list is shorter than free_len");
    }
    Ok(())
}

fn position(pool: &mut Pool, seat: u32) -> PositionHandle {
    pool.claim::<PositionKind>(seat, false).unwrap()
}

fn exit(pool: &mut Pool, seat: u32) -> ExitHandle {
    pool.claim::<ExitKind>(seat, false).unwrap()
}

#[test]
fn the_layouts_have_their_documented_sizes() {
    assert_eq!(size_of::<PoolHeader>(), 48);
    assert_eq!(size_of::<SlotHeader>(), 16);
    assert_eq!(size_of::<PoolSlot>(), 128);
    assert_eq!(POOL_BODY_SIZE, 112);
    assert_eq!(core::mem::offset_of!(SlotHeader, flags), 2);
    assert_eq!(SLOT_FROM_RESERVE, 1);
    assert_eq!(core::mem::offset_of!(SlotHeader, generation), 4);
    assert_eq!(core::mem::offset_of!(SlotHeader, next_free), 8);
    assert_eq!(core::mem::offset_of!(SlotHeader, owner_seat), 12);
    assert_eq!(core::mem::offset_of!(PoolSlot, body), 16);
}

#[test]
fn a_handle_packs_the_index_low_and_the_generation_high() {
    let handle = PositionHandle::new(0xAABB_CCDD, 0x1122_3344);
    assert_eq!(handle.to_u64(), 0x1122_3344_AABB_CCDD);
    assert_eq!(PositionHandle::from_u64(handle.to_u64()), handle);
    let exit = ExitHandle::from_u64(7);
    assert_eq!((exit.index, exit.generation), (7, 0));
}

#[test]
fn a_claim_goes_live_with_an_owner_and_a_zero_body() {
    let mut storage = Storage::of_size(4);
    let mut pool = storage.pool();
    let handle = pool.claim::<PositionKind>(9, false).unwrap();
    assert_eq!((handle.index, handle.generation), (0, 0));
    assert_eq!(pool.header().bump, 1);
    assert_eq!(pool.header().live_position, 1);
    assert_eq!(pool.slots()[0].header.owner_seat, 9);
    assert_eq!(pool.slots()[0].header.tag, SLOT_LIVE);
    assert_eq!(pool.slots()[0].header.kind, POOL_KIND_POSITION);
    assert_eq!(pool.resolve(handle), Some(&[0u8; POOL_BODY_SIZE]));
    storage.check().unwrap();
}

#[test]
fn a_released_handle_is_stale_and_changes_nothing() {
    let mut storage = Storage::of_size(4);
    let handle = position(&mut storage.pool(), 1);
    storage.pool().release(handle).unwrap();
    let before = storage.bytes().to_vec();
    assert_eq!(storage.pool().release(handle), Err(E::PoolStaleHandle));
    assert_eq!(storage.bytes(), before);
}

#[test]
fn a_handle_of_the_other_kind_does_not_release_or_resolve() {
    let mut storage = Storage::of_size(4);
    let handle = position(&mut storage.pool(), 1);
    let as_exit = ExitHandle::new(handle.index, handle.generation);
    let before = storage.bytes().to_vec();
    let mut pool = storage.pool();
    assert_eq!(pool.release(as_exit), Err(E::PoolStaleHandle));
    assert!(pool.resolve(as_exit).is_none());
    assert!(pool.resolve_mut(as_exit).is_none());
    assert_eq!(storage.bytes(), before);
}

#[test]
fn a_wrong_generation_or_an_index_past_bump_does_not_resolve() {
    let mut storage = Storage::of_size(4);
    let mut pool = storage.pool();
    let handle = position(&mut pool, 1);
    assert!(pool
        .resolve(PositionHandle::new(handle.index, handle.generation + 1))
        .is_none());
    assert!(pool.resolve(PositionHandle::new(1, 0)).is_none());
    assert_eq!(
        pool.release(PositionHandle::new(3, 0)),
        Err(E::PoolStaleHandle)
    );
    assert_eq!(
        pool.release(PositionHandle::new(u32::MAX, 0)),
        Err(E::PoolStaleHandle)
    );
}

#[test]
fn the_reserve_refuses_an_ordinary_claim_and_serves_a_privileged_one() {
    let mut storage = Storage::with_capacity(4, 4, (4, 4), 2);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    position(&mut pool, 1);
    let before = pool.header().bump;
    assert_eq!(
        pool.claim::<PositionKind>(1, false),
        Err(E::PoolReserveOnly)
    );
    assert_eq!(pool.header().bump, before);
    assert!(pool.claim::<PositionKind>(1, true).is_ok());
    assert!(pool.claim::<ExitKind>(1, true).is_ok());
    assert_eq!(pool.claim::<ExitKind>(1, true), Err(E::PoolFull));
}

/// A page's supply is what an ordinary claim may still take: the free list and the
/// unused tail less the reserve, and zero once the reserve covers them, a privileged
/// claim into the reserve included.
#[test]
fn a_pages_open_supply_is_its_free_and_unused_slots_above_the_reserve() {
    let mut storage = Storage::with_capacity(6, 6, (6, 6), 2);
    assert_eq!(storage.header().open(), Ok(4));
    let mut pool = storage.pool();
    let first = position(&mut pool, 1);
    position(&mut pool, 1);
    position(&mut pool, 1);
    assert_eq!(pool.header().open(), Ok(1));
    pool.release(first).unwrap();
    assert_eq!(pool.header().open(), Ok(2));
    position(&mut pool, 1);
    position(&mut pool, 1);
    assert_eq!(pool.header().open(), Ok(0));
    assert!(pool.claim::<PositionKind>(1, true).is_ok());
    assert_eq!(pool.header().open(), Ok(0));
    storage.check().unwrap();
}

/// Four slots and a reserve of two. A privileged claim that finds a slot above the
/// reserve takes it unmarked, as an ordinary claim does; one that finds only the reserve
/// marks the slot it takes. The release that frees the slot clears the mark, so the
/// slot's next claim starts unmarked.
#[test]
fn a_slot_taken_from_the_reserve_is_marked_until_it_is_released() {
    let mut storage = Storage::with_capacity(4, 4, (4, 4), 2);
    let mut pool = storage.pool();
    pool.claim::<PositionKind>(1, false).unwrap();
    pool.claim::<PositionKind>(2, true).unwrap();
    let reserved = pool.claim::<PositionKind>(3, true).unwrap();
    assert_eq!(
        [0, 1, 2].map(|index| reserve_mark(&pool.slots()[index])),
        [0, 0, 1]
    );
    pool.release(reserved).unwrap();
    assert_eq!(reserve_mark(&pool.slots()[2]), 0);
    pool.set_reserve(0);
    let again = pool.claim::<PositionKind>(4, false).unwrap();
    assert_eq!((again.index, reserve_mark(&pool.slots()[2])), (2, 0));
    storage.check().unwrap();
}

/// Three slots free over a reserve of two: whichever order the claims come in, an
/// ordinary claim beside a privileged one must still find the reserve untouched.
#[test]
fn admits_answers_for_ordinary_and_privileged_claims_in_any_order() {
    let mut storage = Storage::with_capacity(4, 4, (8, 8), 2);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    assert_eq!(pool.admits::<PositionKind>(1, 0), Ok(()));
    assert_eq!(pool.admits::<PositionKind>(2, 0), Err(E::PoolReserveOnly));
    assert_eq!(pool.admits::<PositionKind>(0, 3), Ok(()));
    assert_eq!(pool.admits::<PositionKind>(0, 4), Err(E::PoolFull));
    assert_eq!(pool.admits::<PositionKind>(1, 1), Err(E::PoolReserveOnly));
    pool.set_limits(2, 8);
    assert_eq!(pool.admits::<PositionKind>(0, 2), Err(E::PoolKindLimit));
}

/// A reserve as large as its field holds: a privileged claim that `claim` grants is
/// admitted, and an ordinary one is refused for the reserve. Neither reads as a failed
/// sum, so a liquidation is not turned away by arithmetic.
#[test]
fn admits_takes_a_reserve_at_the_largest_value_without_overflowing() {
    let mut storage = Storage::with_capacity(4, 4, (8, 8), u32::MAX);
    let mut pool = storage.pool();
    assert_eq!(pool.admits::<PositionKind>(0, 1), Ok(()));
    assert_eq!(pool.admits::<PositionKind>(0, 4), Ok(()));
    assert_eq!(pool.admits::<PositionKind>(1, 0), Err(E::PoolReserveOnly));
    assert_eq!(pool.admits::<PositionKind>(1, 1), Err(E::PoolReserveOnly));
    assert_eq!(
        pool.claim::<PositionKind>(1, false),
        Err(E::PoolReserveOnly)
    );
    assert!(pool.claim::<PositionKind>(1, true).is_ok());
}

#[test]
fn a_kind_stops_at_its_limit_while_the_other_kind_goes_on() {
    let mut storage = Storage::with_capacity(8, 8, (1, 3), 0);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolKindLimit));
    exit(&mut pool, 1);
    assert!(pool.claim::<ExitKind>(1, false).is_ok());
}

#[test]
fn the_kind_limit_is_reported_before_a_full_pool() {
    let mut storage = Storage::with_capacity(1, 1, (1, 1), 0);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    assert_eq!(pool.claim::<PositionKind>(1, false), Err(E::PoolKindLimit));
    assert_eq!(pool.claim::<ExitKind>(1, false), Err(E::PoolFull));
}

#[test]
fn lowering_a_limit_below_the_live_count_only_stops_new_claims() {
    let mut storage = Storage::with_capacity(4, 4, (3, 3), 0);
    let mut pool = storage.pool();
    let held = position(&mut pool, 1);
    position(&mut pool, 1);
    pool.set_limits(1, 3);
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolKindLimit));
    assert!(pool.resolve(held).is_some());
    pool.release(held).unwrap();
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolKindLimit));
}

#[test]
fn a_full_pool_refuses_even_a_privileged_claim_until_grown() {
    let mut storage = Storage::with_capacity(4, 2, (4, 4), 0);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    position(&mut pool, 1);
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolFull));
    pool.grow(3).unwrap();
    let handle = pool.claim::<PositionKind>(1, false).unwrap();
    assert_eq!(handle.index, 2);
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolFull));
}

#[test]
fn grow_never_shrinks_and_never_passes_the_slice() {
    let mut storage = Storage::with_capacity(4, 3, (4, 4), 0);
    let before = storage.bytes().to_vec();
    let mut pool = storage.pool();
    assert_eq!(pool.grow(2), Err(E::PoolCapacity));
    assert_eq!(pool.grow(5), Err(E::PoolCapacity));
    assert_eq!(pool.grow(u32::MAX), Err(E::PoolCapacity));
    assert_eq!(pool.grow(3), Ok(()));
    assert_eq!(storage.bytes(), before);
    storage.pool().grow(4).unwrap();
    assert_eq!(storage.header().capacity, 4);
}

/// Claims of both kinds weighed together: each kind against its own limit, all of them
/// against the free slots, and the reserve left untouched by the ordinary ones, the
/// exit claims included. With no exit claim it answers as `admits` for positions.
#[test]
fn admits_both_weighs_position_and_exit_claims_together() {
    let mut storage = Storage::with_capacity(6, 6, (8, 8), 2);
    let mut pool = storage.pool();
    position(&mut pool, 1);
    assert_eq!(pool.admits_both(1, 0, 2), Ok(()));
    assert_eq!(pool.admits_both(0, 0, 4), Err(E::PoolReserveOnly));
    assert_eq!(pool.admits_both(1, 1, 2), Err(E::PoolReserveOnly));
    assert_eq!(pool.admits_both(0, 1, 2), Ok(()));
    assert_eq!(pool.admits_both(0, 4, 2), Err(E::PoolFull));
    for (ordinary, privileged) in [(1, 0), (2, 0), (0, 3), (0, 6), (1, 1)] {
        assert_eq!(
            pool.admits_both(ordinary, privileged, 0),
            pool.admits::<PositionKind>(ordinary, privileged)
        );
    }
    pool.set_limits(8, 1);
    assert_eq!(pool.admits_both(0, 0, 2), Err(E::PoolKindLimit));
    assert_eq!(
        pool.admits_both(1, 0, 0),
        Ok(()),
        "no exit claim, no exit limit"
    );
    exit(&mut pool, 1);
    pool.set_limits(8, 0);
    assert_eq!(
        pool.admits_both(1, 0, 0),
        Ok(()),
        "an exit limit below its live count stops only exit claims"
    );
}

/// A slot given a new handle keeps its body, owner and kind; its old handle names
/// nothing, and the new one releases it as usual.
#[test]
fn reissue_gives_a_live_slot_a_new_handle_and_the_old_one_names_nothing() {
    let mut storage = Storage::of_size(2);
    let mut pool = storage.pool();
    let old = exit(&mut pool, 3);
    pool.resolve_mut(old).unwrap().fill(0xAB);
    let new = pool.reissue(old).unwrap();
    assert_eq!((new.index, new.generation), (old.index, old.generation + 1));
    assert!(pool.resolve(old).is_none());
    assert_eq!(pool.resolve_owned(new, 3), Some(&[0xAB; POOL_BODY_SIZE]));
    assert_eq!(pool.header().live_exit, 1);
    assert_eq!(pool.reissue(old), Err(E::PoolStaleHandle));
    let other: PositionHandle = Handle::new(new.index, new.generation);
    assert_eq!(pool.reissue(other), Err(E::PoolStaleHandle));
    pool.release(new).unwrap();
    assert!(pool.resolve(new).is_none());
    assert_eq!(pool.reissue(new), Err(E::PoolStaleHandle));
    let again = exit(&mut pool, 3);
    assert_eq!(again.generation, new.generation + 1);
    storage.check().unwrap();
}

#[test]
fn release_raises_the_generation_and_only_the_new_handle_resolves() {
    let mut storage = Storage::of_size(2);
    let mut pool = storage.pool();
    let old = position(&mut pool, 1);
    pool.resolve_mut(old).unwrap().fill(0xEE);
    pool.release(old).unwrap();
    assert!(pool.resolve(old).is_none());
    let new = position(&mut pool, 2);
    assert_eq!(new.index, old.index);
    assert_eq!(new.generation, old.generation + 1);
    assert!(pool.resolve(old).is_none());
    assert_eq!(pool.resolve(new), Some(&[0u8; POOL_BODY_SIZE]));
    assert_eq!(pool.slots()[0].header.owner_seat, 2);
}

#[test]
fn the_free_list_hands_back_the_slot_released_last() {
    let mut storage = Storage::of_size(4);
    let mut pool = storage.pool();
    let a = position(&mut pool, 1);
    let b = position(&mut pool, 1);
    let c = exit(&mut pool, 1);
    pool.release(a).unwrap();
    pool.release(c).unwrap();
    pool.release(b).unwrap();
    assert_eq!(pool.claim::<ExitKind>(1, false).unwrap().index, b.index);
    assert_eq!(pool.claim::<ExitKind>(1, false).unwrap().index, c.index);
    assert_eq!(pool.claim::<ExitKind>(1, false).unwrap().index, a.index);
    assert_eq!(pool.claim::<ExitKind>(1, false).unwrap().index, 3);
    storage.check().unwrap();
}

#[test]
fn a_slot_at_the_top_generation_is_retired_instead_of_listed() {
    let mut storage = Storage::of_size(3);
    let mut pool = storage.pool();
    let doomed = position(&mut pool, 1);
    let kept = position(&mut pool, 1);
    pool.release(kept).unwrap();
    storage.slot_mut(0).header.generation = u32::MAX;
    let doomed = PositionHandle::new(doomed.index, u32::MAX);
    let before = storage.header();
    let mut pool = storage.pool();
    pool.release(doomed).unwrap();
    let after = *pool.header();
    assert_eq!(after.free_head, before.free_head);
    assert_eq!(after.free_len, before.free_len);
    assert_eq!(after.live_position, 0);
    assert_eq!(pool.slots()[0].header.tag, SLOT_UNUSED);
    assert!(pool.resolve(doomed).is_none());
    assert_eq!(pool.claim::<PositionKind>(1, false).unwrap().index, 1);
    assert_eq!(pool.claim::<PositionKind>(1, false).unwrap().index, 2);
    assert_eq!(pool.claim::<PositionKind>(1, false), Err(E::PoolFull));
    storage.check().unwrap();
}

#[test]
fn every_refusal_leaves_the_whole_slice_as_it_was() {
    let mut storage = Storage::with_capacity(6, 3, (2, 1), 1);
    let (p, e) = {
        let mut pool = storage.pool();
        (position(&mut pool, 1), exit(&mut pool, 2))
    };
    let stale = PositionHandle::new(5, 0);
    let before = storage.bytes().to_vec();
    let mut pool = storage.pool();
    assert_eq!(pool.claim::<ExitKind>(1, true), Err(E::PoolKindLimit));
    assert_eq!(
        pool.claim::<PositionKind>(1, false),
        Err(E::PoolReserveOnly)
    );
    assert_eq!(pool.release(stale), Err(E::PoolStaleHandle));
    assert_eq!(
        pool.release(ExitHandle::new(p.index, p.generation)),
        Err(E::PoolStaleHandle)
    );
    assert_eq!(pool.grow(2), Err(E::PoolCapacity));
    assert_eq!(pool.grow(7), Err(E::PoolCapacity));
    assert_eq!(storage.bytes(), before);
    let mut pool = storage.pool();
    pool.claim::<PositionKind>(1, true).unwrap();
    assert_eq!(pool.claim::<PositionKind>(1, true), Err(E::PoolKindLimit));
    assert!(pool.resolve(e).is_some());
}

#[test]
fn a_misaligned_or_short_slice_is_refused() {
    let mut words = vec![0u64; 8];
    let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut words);
    assert!(Pool::from_bytes(&mut bytes[1..]).is_err());
    assert!(Pool::from_bytes(&mut bytes[..POOL_HEADER_SIZE - 8]).is_err());
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fate {
    NeverUsed,
    Free(u64),
    Live,
    Retired,
}

struct ModelSlot {
    fate: Fate,
    generation: u32,
    first_body_byte: u8,
}

/// A pool written the obvious way: a vector of slots, the set of live handles, and the
/// order slots were freed in recorded as a counter instead of a linked list.
struct Model {
    slots: Vec<ModelSlot>,
    live: HashSet<(bool, u32, u32)>,
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    clock: u64,
}

impl Model {
    fn new(slots: usize, capacity: u32, limits: (u32, u32), reserve: u32) -> Self {
        Self {
            slots: (0..slots)
                .map(|_| ModelSlot {
                    fate: Fate::NeverUsed,
                    generation: 0,
                    first_body_byte: 0,
                })
                .collect(),
            live: HashSet::new(),
            capacity,
            limits,
            reserve,
            clock: 0,
        }
    }

    fn handed_out(&self) -> u32 {
        self.slots
            .iter()
            .filter(|slot| slot.fate != Fate::NeverUsed)
            .count() as u32
    }

    fn live_of(&self, exit: bool) -> u32 {
        self.live
            .iter()
            .filter(|(kind, _, _)| *kind == exit)
            .count() as u32
    }

    fn claim(&mut self, exit: bool, privileged: bool) -> Result<(u32, u32), E> {
        let limit = if exit { self.limits.1 } else { self.limits.0 };
        if self.live_of(exit) >= limit {
            return Err(E::PoolKindLimit);
        }
        let freed = self
            .slots
            .iter()
            .filter(|slot| matches!(slot.fate, Fate::Free(_)))
            .count() as u32;
        let available = freed + (self.capacity - self.handed_out());
        if available == 0 {
            return Err(E::PoolFull);
        }
        if !privileged && available <= self.reserve {
            return Err(E::PoolReserveOnly);
        }
        let latest_freed = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(at, slot)| match slot.fate {
                Fate::Free(stamp) => Some((stamp, at)),
                _ => None,
            })
            .max();
        let at = match latest_freed {
            Some((_, at)) => at,
            None => self.handed_out() as usize,
        };
        let slot = &mut self.slots[at];
        slot.fate = Fate::Live;
        slot.first_body_byte = 0;
        self.live.insert((exit, at as u32, slot.generation));
        Ok((at as u32, slot.generation))
    }

    fn release(&mut self, exit: bool, index: u32, generation: u32) -> Result<(), E> {
        if !self.live.remove(&(exit, index, generation)) {
            return Err(E::PoolStaleHandle);
        }
        self.clock += 1;
        let slot = &mut self.slots[index as usize];
        slot.first_body_byte = 0;
        match slot.generation.checked_add(1) {
            Some(next) => {
                slot.generation = next;
                slot.fate = Fate::Free(self.clock);
            }
            None => slot.fate = Fate::Retired,
        }
        Ok(())
    }

    fn resolve(&self, exit: bool, index: u32, generation: u32) -> Option<u8> {
        self.live
            .contains(&(exit, index, generation))
            .then(|| self.slots[index as usize].first_body_byte)
    }

    fn grow(&mut self, new_capacity: u32) -> Result<(), E> {
        if new_capacity < self.capacity || new_capacity as usize > self.slots.len() {
            return Err(E::PoolCapacity);
        }
        self.capacity = new_capacity;
        Ok(())
    }
}

#[derive(Clone, Debug)]
enum Op {
    Claim {
        exit: bool,
        owner: u32,
        privileged: bool,
    },
    ReleaseIssued {
        pick: usize,
        flip_kind: bool,
    },
    ReleaseAny {
        exit: bool,
        index: u32,
        generation: u32,
    },
    ResolveIssued {
        pick: usize,
        flip_kind: bool,
    },
    ResolveAny {
        exit: bool,
        index: u32,
        generation: u32,
    },
    Write {
        pick: usize,
        value: u8,
    },
    Grow(i32),
    SetLimits(u32, u32),
    SetReserve(u32),
}

fn limit() -> impl Strategy<Value = u32> {
    prop_oneof![3 => 0u32..=70, 2 => Just(1_000u32)]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (any::<bool>(), 0u32..8, any::<bool>()).prop_map(|(exit, owner, privileged)| {
            Op::Claim { exit, owner, privileged }
        }),
        5 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Op::ReleaseIssued { pick, flip_kind }),
        1 => (any::<bool>(), 0u32..70, 0u32..6).prop_map(|(exit, index, generation)| {
            Op::ReleaseAny { exit, index, generation }
        }),
        3 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Op::ResolveIssued { pick, flip_kind }),
        1 => (any::<bool>(), 0u32..70, 0u32..6).prop_map(|(exit, index, generation)| {
            Op::ResolveAny { exit, index, generation }
        }),
        2 => (any::<usize>(), any::<u8>()).prop_map(|(pick, value)| Op::Write { pick, value }),
        1 => (-3i32..=6).prop_map(Op::Grow),
        1 => (limit(), limit()).prop_map(|(p, e)| Op::SetLimits(p, e)),
        1 => (0u32..=10).prop_map(Op::SetReserve),
    ]
}

fn write_as(pool: &mut Pool, exit: bool, index: u32, generation: u32, value: u8) -> bool {
    let body = if exit {
        pool.resolve_mut(ExitHandle::new(index, generation))
    } else {
        pool.resolve_mut(PositionHandle::new(index, generation))
    };
    body.map(|body| body[0] = value).is_some()
}

fn issued_handle(issued: &[(bool, u32, u32)], pick: usize, flip_kind: bool) -> (bool, u32, u32) {
    match issued.get(pick.checked_rem(issued.len()).unwrap_or(0)) {
        Some((exit, index, generation)) => (*exit != flip_kind, *index, *generation),
        None => (flip_kind, 0, 0),
    }
}

fn run_against_model(
    slots: usize,
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    ops: &[Op],
) -> Result<(), TestCaseError> {
    let mut storage = Storage::with_capacity(slots, capacity, limits, reserve);
    let mut model = Model::new(slots, capacity, limits, reserve);
    let mut issued: Vec<(bool, u32, u32)> = Vec::new();
    for step in ops {
        let before = storage.bytes().to_vec();
        let mut pool = storage.pool();
        let refused = match step {
            Op::Claim {
                exit,
                owner,
                privileged,
            } => {
                let got = claim_as(&mut pool, *exit, *owner, *privileged);
                prop_assert_eq!(got, model.claim(*exit, *privileged));
                if let Ok((index, generation)) = got {
                    issued.push((*exit, index, generation));
                }
                got.is_err()
            }
            Op::ReleaseIssued { pick, flip_kind } => {
                let (exit, index, generation) = issued_handle(&issued, *pick, *flip_kind);
                let got = release_as(&mut pool, exit, index, generation);
                prop_assert_eq!(got, model.release(exit, index, generation));
                got.is_err()
            }
            Op::ReleaseAny {
                exit,
                index,
                generation,
            } => {
                let got = release_as(&mut pool, *exit, *index, *generation);
                prop_assert_eq!(got, model.release(*exit, *index, *generation));
                got.is_err()
            }
            Op::ResolveIssued { pick, flip_kind } => {
                let (exit, index, generation) = issued_handle(&issued, *pick, *flip_kind);
                prop_assert_eq!(
                    resolve_as(&pool, exit, index, generation),
                    model.resolve(exit, index, generation)
                );
                false
            }
            Op::ResolveAny {
                exit,
                index,
                generation,
            } => {
                prop_assert_eq!(
                    resolve_as(&pool, *exit, *index, *generation),
                    model.resolve(*exit, *index, *generation)
                );
                false
            }
            Op::Write { pick, value } => {
                let (exit, index, generation) = issued_handle(&issued, *pick, false);
                let wrote = write_as(&mut pool, exit, index, generation, *value);
                prop_assert_eq!(wrote, model.resolve(exit, index, generation).is_some());
                if wrote {
                    model.slots[index as usize].first_body_byte = *value;
                }
                false
            }
            Op::Grow(delta) => {
                let target = (i64::from(model.capacity) + i64::from(*delta)).max(0) as u32;
                let got = pool.grow(target);
                prop_assert_eq!(got, model.grow(target));
                got.is_err()
            }
            Op::SetLimits(position, exit) => {
                pool.set_limits(*position, *exit);
                model.limits = (*position, *exit);
                false
            }
            Op::SetReserve(value) => {
                pool.set_reserve(*value);
                model.reserve = *value;
                false
            }
        };
        let header = *pool.header();
        prop_assert_eq!(header.bump, model.handed_out());
        prop_assert_eq!(header.capacity, model.capacity);
        prop_assert_eq!(header.live_position, model.live_of(false));
        prop_assert_eq!(header.live_exit, model.live_of(true));
        prop_assert_eq!(check_invariants(&pool), Ok(()));
        if refused {
            prop_assert!(storage.bytes() == before.as_slice(), "a refused call wrote");
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn the_pool_agrees_with_the_model_and_keeps_its_invariants(
        capacity in 1u32..=64,
        spare in 0usize..=8,
        limits in (limit(), limit()),
        reserve in 0u32..=10,
        ops in prop::collection::vec(op(), 0..=200),
    ) {
        let slots = (capacity as usize + spare).min(64);
        run_against_model(slots, capacity, limits, reserve, &ops)?;
    }
}

/// Four slots handed out, two of them released: a free list of two, a never-used tail.
fn lived_in() -> Storage {
    let mut storage = Storage::with_capacity(8, 6, (6, 6), 0);
    let mut pool = storage.pool();
    let first = position(&mut pool, 1);
    position(&mut pool, 2);
    exit(&mut pool, 3);
    let third = position(&mut pool, 4);
    pool.release(first).unwrap();
    pool.release(third).unwrap();
    storage.check().unwrap();
    storage
}

type Corruption = (&'static str, fn(&mut Storage));

fn corruptions() -> Vec<Corruption> {
    vec![
        ("free_head names a live slot", |s| {
            s.header_mut().free_head = 2
        }),
        ("free_head names a never-used slot", |s| {
            s.header_mut().free_head = 6
        }),
        ("free_head past the table", |s| {
            s.header_mut().free_head = u32::MAX
        }),
        ("a cycle in next_free", |s| {
            s.slot_mut(0).header.next_free = 4
        }),
        ("a self loop in next_free", |s| {
            s.slot_mut(3).header.next_free = 4
        }),
        ("next_free names a live slot", |s| {
            s.slot_mut(3).header.next_free = 2
        }),
        ("free_len one too high", |s| s.header_mut().free_len += 1),
        ("free_len one too low", |s| s.header_mut().free_len -= 1),
        ("free_len zero with a list", |s| s.header_mut().free_len = 0),
        ("bump beyond capacity", |s| s.header_mut().bump = 7),
        ("bump below the slots in use", |s| s.header_mut().bump = 2),
        ("capacity beyond the slice", |s| {
            s.header_mut().capacity = 100
        }),
        ("a live slot with kind zero", |s| {
            s.slot_mut(1).header.kind = 0
        }),
        ("a live slot with an unknown kind", |s| {
            s.slot_mut(1).header.kind = 9
        }),
        ("a free slot marked live", |s| {
            s.slot_mut(3).header.tag = SLOT_LIVE
        }),
        ("an unknown tag", |s| s.slot_mut(1).header.tag = 7),
        ("live count too high", |s| s.header_mut().live_position += 1),
        ("live count too low", |s| s.header_mut().live_exit = 0),
        ("a never-used slot with a byte set", |s| {
            s.slot_mut(5).body[3] = 1
        }),
        ("a never-used slot tagged free", |s| {
            s.slot_mut(5).header.tag = SLOT_FREE
        }),
    ]
}

#[test]
fn the_checker_reports_every_hand_made_corruption() {
    for (name, corrupt) in corruptions() {
        let mut storage = lived_in();
        corrupt(&mut storage);
        assert!(storage.check().is_err(), "{name} was not reported");
    }
}

#[test]
fn claim_and_release_never_hand_out_a_live_slot_on_corrupt_bytes() {
    for (name, corrupt) in corruptions() {
        let mut storage = lived_in();
        corrupt(&mut storage);
        let mut pool = storage.pool();
        for round in 0..24u32 {
            let live_before: Vec<bool> = pool
                .slots()
                .iter()
                .map(|slot| slot.header.tag == SLOT_LIVE)
                .collect();
            let claimed = claim_as(&mut pool, round % 3 == 0, 5, true);
            if let Ok((index, _)) = claimed {
                let was_live = live_before.get(index as usize).copied().unwrap_or(false);
                assert!(!was_live, "{name}: claim returned the live slot {index}");
            }
            for index in 0..10 {
                for generation in 0..3 {
                    let _ = release_as(&mut pool, round % 2 == 0, index, generation);
                    let _ = resolve_as(&pool, round % 2 == 1, index, generation);
                }
            }
        }
    }
}

#[test]
fn a_claim_on_a_corrupt_free_list_is_refused_and_writes_nothing() {
    let refused = [
        "free_head names a live slot",
        "free_head names a never-used slot",
        "free_len zero with a list",
        "free_head past the table",
    ];
    let chosen: Vec<Corruption> = corruptions()
        .into_iter()
        .filter(|(name, _)| refused.contains(name))
        .collect();
    assert_eq!(chosen.len(), refused.len());
    for (name, corrupt) in chosen {
        let mut storage = lived_in();
        corrupt(&mut storage);
        let before = storage.bytes().to_vec();
        let got = storage.pool().claim::<PositionKind>(1, true);
        assert_eq!(got, Err(E::PoolCorrupt), "{name}");
        assert_eq!(storage.bytes(), before, "{name}");
    }
}

#[test]
fn a_claim_past_the_last_slot_with_a_phantom_free_slot_is_refused() {
    let mut storage = Storage::with_capacity(2, 2, (3, 3), 0);
    position(&mut storage.pool(), 1);
    position(&mut storage.pool(), 1);
    storage.header_mut().free_len = 1;
    let before = storage.bytes().to_vec();
    assert_eq!(
        storage.pool().claim::<PositionKind>(1, true),
        Err(E::PoolCorrupt)
    );
    assert_eq!(storage.bytes(), before);
}

fn assert_claim_refused_as_corrupt(mut storage: Storage, why: &str) {
    let before = storage.bytes().to_vec();
    assert_eq!(
        storage.pool().claim::<PositionKind>(1, true),
        Err(E::PoolCorrupt),
        "{why}"
    );
    assert_eq!(storage.bytes(), before, "{why}");
}

#[test]
fn each_check_on_the_free_list_head_refuses_a_claim_on_its_own() {
    let mut not_free = lived_in();
    not_free.header_mut().free_head = 2;
    not_free.header_mut().free_len = 1;
    assert_claim_refused_as_corrupt(not_free, "head is a live slot, list otherwise consistent");

    let mut link_past_bump = lived_in();
    link_past_bump.slot_mut(3).header.next_free = 7;
    assert_claim_refused_as_corrupt(
        link_past_bump,
        "link beyond bump, list otherwise consistent",
    );
}

#[test]
fn each_check_on_the_never_used_tail_refuses_a_claim_on_its_own() {
    let mut tagged = Storage::of_size(3);
    position(&mut tagged.pool(), 1);
    tagged.slot_mut(1).header.tag = SLOT_FREE;
    assert_claim_refused_as_corrupt(tagged, "next never-used slot is tagged");

    let mut phantom = Storage::of_size(3);
    position(&mut phantom.pool(), 1);
    phantom.header_mut().free_len = 1;
    assert_claim_refused_as_corrupt(phantom, "free_len counts a slot the list does not hold");
}

#[test]
fn a_release_into_a_free_list_of_the_largest_length_is_refused() {
    let mut storage = Storage::of_size(2);
    let handle = position(&mut storage.pool(), 1);
    storage.header_mut().free_len = u32::MAX;
    let before = storage.bytes().to_vec();
    assert_eq!(storage.pool().release(handle), Err(E::MathOverflow));
    assert_eq!(storage.bytes(), before);
}
