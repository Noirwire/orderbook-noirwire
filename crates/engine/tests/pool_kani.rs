//! Bounded model checking of the slot pool with Kani (`make kani`). Compiled only under
//! `cfg(kani)`, so ordinary builds and `cargo test` see an empty file.
//!
//! The first proofs run every sequence of up to N operations over a pool of four slots
//! whose capacity, kind limits and reserve are chosen by the checker. The last proof
//! hands the pool arbitrary bytes, headers included.
#![cfg(kani)]

use noirwire_orderbook_engine::*;

const SLOTS: usize = 4;
const WORDS: usize = (POOL_HEADER_SIZE + SLOTS * POOL_SLOT_SIZE) / 4;
const RAW_SLOTS: usize = 2;
const RAW_WORDS: usize = (POOL_HEADER_SIZE + RAW_SLOTS * POOL_SLOT_SIZE) / 4;

type Triple = (bool, u32, u32);

fn pool_over<const N: usize>(words: &mut [u32; N]) -> Pool<'_> {
    match Pool::from_bytes(bytemuck::cast_slice_mut(words)) {
        Ok(pool) => pool,
        Err(_) => unreachable!(),
    }
}

fn claim_as(
    pool: &mut Pool,
    exit: bool,
    owner: u32,
    privileged: bool,
) -> Result<Triple, EngineError> {
    if exit {
        let handle = pool.claim::<ExitKind>(owner, privileged)?;
        Ok((true, handle.index, handle.generation))
    } else {
        let handle = pool.claim::<PositionKind>(owner, privileged)?;
        Ok((false, handle.index, handle.generation))
    }
}

fn release_as(pool: &mut Pool, (exit, index, generation): Triple) -> Result<(), EngineError> {
    if exit {
        pool.release(ExitHandle::new(index, generation))
    } else {
        pool.release(PositionHandle::new(index, generation))
    }
}

fn resolves(pool: &Pool, (exit, index, generation): Triple) -> bool {
    if exit {
        pool.resolve(ExitHandle::new(index, generation)).is_some()
    } else {
        pool.resolve(PositionHandle::new(index, generation))
            .is_some()
    }
}

fn resolves_mut(pool: &mut Pool, (exit, index, generation): Triple) -> bool {
    if exit {
        pool.resolve_mut(ExitHandle::new(index, generation))
            .is_some()
    } else {
        pool.resolve_mut(PositionHandle::new(index, generation))
            .is_some()
    }
}

fn flipped((exit, index, generation): Triple) -> Triple {
    (!exit, index, generation)
}

fn live_tags(pool: &Pool) -> [bool; SLOTS] {
    let mut live = [false; SLOTS];
    for (at, slot) in pool.slots().iter().enumerate().take(SLOTS) {
        live[at] = slot.header.tag == SLOT_LIVE;
    }
    live
}

/// Counts agree with the slots: live + free + retired = bump <= capacity <= slots.
fn assert_sound(pool: &Pool) {
    let header = pool.header();
    assert!(header.bump <= header.capacity);
    assert!(header.capacity as usize <= pool.slots().len());
    let (mut live, mut free, mut retired) = (0u64, 0u64, 0u64);
    for (at, slot) in pool.slots().iter().enumerate() {
        if at < header.bump as usize {
            match slot.header.tag {
                SLOT_LIVE => live += 1,
                SLOT_FREE => free += 1,
                SLOT_UNUSED => retired += 1,
                _ => assert!(false),
            }
        } else {
            assert!(slot.header.tag == SLOT_UNUSED);
        }
    }
    assert!(live + free + retired == u64::from(header.bump));
    assert!(live == u64::from(header.live_position) + u64::from(header.live_exit));
    assert!(free == u64::from(header.free_len));
}

fn picked(issued: &[Triple], len: usize) -> Triple {
    let reuse: bool = kani::any();
    if reuse && len > 0 {
        let at: usize = kani::any();
        kani::assume(at < len);
        let flip: bool = kani::any();
        if flip {
            flipped(issued[at])
        } else {
            issued[at]
        }
    } else {
        (kani::any(), kani::any(), kani::any())
    }
}

fn operations<const OPS: usize>() {
    let mut words = [0u32; WORDS];
    {
        let mut pool = pool_over(&mut words);
        let capacity: u32 = kani::any();
        kani::assume(capacity as usize <= SLOTS);
        assert!(pool.grow(capacity).is_ok());
        pool.set_limits(kani::any(), kani::any());
        pool.set_reserve(kani::any());
    }
    let mut issued = [(false, 0u32, 0u32); OPS];
    let mut issued_len = 0;
    let mut released = [(false, 0u32, 0u32); OPS];
    let mut released_len = 0;

    for _ in 0..OPS {
        let before = words;
        let mut refused = false;
        let mut pool = pool_over(&mut words);
        let choice: u8 = kani::any();
        kani::assume(choice < 6);
        let handle = picked(&issued, issued_len);
        match choice {
            0 => {
                let exit: bool = kani::any();
                let privileged: bool = kani::any();
                let live_before = live_tags(&pool);
                match claim_as(&mut pool, exit, kani::any(), privileged) {
                    Ok((_, index, generation)) => {
                        assert!((index as usize) < SLOTS);
                        assert!(!live_before[index as usize]);
                        let slot = &pool.slots()[index as usize];
                        assert!(slot.header.tag == SLOT_LIVE);
                        let kind = if exit {
                            POOL_KIND_EXIT
                        } else {
                            POOL_KIND_POSITION
                        };
                        assert!(slot.header.kind == kind);
                        issued[issued_len] = (exit, index, generation);
                        issued_len += 1;
                    }
                    Err(_) => refused = true,
                }
            }
            1 => {
                let could = resolves(&pool, handle);
                match release_as(&mut pool, handle) {
                    Ok(()) => {
                        assert!(could);
                        assert!(!resolves(&pool, handle));
                        assert!(!resolves(&pool, flipped(handle)));
                        released[released_len] = handle;
                        released_len += 1;
                    }
                    Err(_) => {
                        assert!(!could);
                        refused = true;
                    }
                }
            }
            2 => {
                let by_position = resolves(&pool, (false, handle.1, handle.2));
                let by_exit = resolves(&pool, (true, handle.1, handle.2));
                assert!(!(by_position && by_exit));
                assert!(resolves_mut(&mut pool, handle) == resolves(&pool, handle));
            }
            3 => {
                let target: u32 = kani::any();
                match pool.grow(target) {
                    Ok(()) => assert!(pool.header().capacity == target),
                    Err(_) => refused = true,
                }
            }
            4 => pool.set_limits(kani::any(), kani::any()),
            _ => pool.set_reserve(kani::any()),
        }
        assert_sound(&pool);
        for gone in released.iter().take(released_len) {
            assert!(!resolves(&pool, *gone));
            assert!(!resolves(&pool, flipped(*gone)));
        }
        if refused {
            assert!(words == before);
        }
    }
}

#[kani::proof]
#[kani::unwind(145)]
fn four_operations_keep_the_pool_sound() {
    operations::<4>();
}

#[kani::proof]
#[kani::unwind(145)]
fn six_operations_keep_the_pool_sound() {
    operations::<6>();
}

/// Any bytes at all, headers included: a claim never takes a live slot.
#[kani::proof]
#[kani::unwind(145)]
fn arbitrary_bytes_never_let_a_claim_take_a_live_slot() {
    let mut words: [u32; RAW_WORDS] = kani::any();
    let mut pool = pool_over(&mut words);
    let mut live_before = [false; RAW_SLOTS];
    for (at, slot) in pool.slots().iter().enumerate().take(RAW_SLOTS) {
        live_before[at] = slot.header.tag == SLOT_LIVE;
    }
    let exit: bool = kani::any();
    let privileged: bool = kani::any();
    if let Ok((_, index, _)) = claim_as(&mut pool, exit, kani::any(), privileged) {
        assert!((index as usize) < RAW_SLOTS);
        assert!(!live_before[index as usize]);
    }
}

/// Any bytes at all: release, resolve and grow never panic. The pool is safe Rust over
/// a slice, so Kani's bounds checks on every index are the "never writes outside" proof.
#[kani::proof]
#[kani::unwind(145)]
fn arbitrary_bytes_never_panic() {
    let mut words: [u32; RAW_WORDS] = kani::any();
    let mut pool = pool_over(&mut words);
    let handle: Triple = (kani::any(), kani::any(), kani::any());
    let _ = resolves(&pool, handle);
    let _ = resolves_mut(&mut pool, handle);
    let _ = release_as(&mut pool, handle);
    let _ = pool.grow(kani::any());
    let privileged: bool = kani::any();
    let _ = claim_as(&mut pool, kani::any(), kani::any(), privileged);
}
