//! Bounded model checking of the slot pool with Kani (`make kani`). Compiled only under
//! `cfg(kani)`, so ordinary builds and `cargo test` see an empty file.
//!
//! The first proofs are an induction over every sequence of operations on a pool of four
//! slots, of any length. A pool is sound (`sound`) when its counters agree with its slots:
//! the capacity at most the slots, `bump` at most the capacity, every slot below `bump`
//! live with a kind, free or retired and every slot above it unused, the live counts and
//! the free count the slots', and the free list a simple path from `free_head` through
//! exactly the free slots. A handle is gone (`gone`) once released: its slot is below
//! `bump` and is retired or has a higher generation. An empty pool of any capacity, kind
//! limits and reserve is sound, and each operation on any sound pool, with any one gone
//! handle, leaves it sound with that handle still gone, never answers `PoolCorrupt` and
//! keeps the operation's own promises; so every pool the operations reach is sound and no
//! released handle ever resolves again. The last proofs hand the pool arbitrary bytes,
//! headers included.
//!
//! Every loop here runs over a constant range of indices, never over a slice's iterator:
//! the checker does not bound an iterator over the pool's slots by the slice's length, so
//! such a loop is unrolled to the whole unwind bound, and the proofs then grow past any
//! time they can be given.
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

fn live_tags<const N: usize>(pool: &Pool) -> [bool; N] {
    let slots = pool.slots();
    let mut live = [false; N];
    for at in 0..N {
        live[at] = slots[at].header.tag == SLOT_LIVE;
    }
    live
}

/// The pool's counters agree with its slots, as the file's header says.
fn sound(pool: &Pool) -> bool {
    let header = pool.header();
    let slots = pool.slots();
    if slots.len() != SLOTS || header.bump > header.capacity || header.capacity as usize > SLOTS {
        return false;
    }
    let (mut positions, mut exits, mut free) = (0u32, 0u32, 0u32);
    for at in 0..SLOTS {
        let used = at < header.bump as usize;
        match (slots[at].header.tag, slots[at].header.kind) {
            (SLOT_LIVE, POOL_KIND_POSITION) if used => positions += 1,
            (SLOT_LIVE, POOL_KIND_EXIT) if used => exits += 1,
            (SLOT_FREE, _) if used => free += 1,
            (SLOT_UNUSED, _) => {}
            _ => return false,
        }
    }
    let counted =
        positions == header.live_position && exits == header.live_exit && free == header.free_len;
    if !counted {
        return false;
    }
    let mut seen = [false; SLOTS];
    let mut next = header.free_head;
    let mut walked = 0u32;
    for _ in 0..SLOTS {
        let Some(at) = next.checked_sub(1) else {
            break;
        };
        let at = at as usize;
        if at >= header.bump as usize || slots[at].header.tag != SLOT_FREE || seen[at] {
            return false;
        }
        seen[at] = true;
        walked += 1;
        next = slots[at].header.next_free;
    }
    next == 0 && walked == free
}

/// The handle was released at some time: its slot was handed out, and since then it was
/// retired or its generation rose past the handle's.
fn gone(pool: &Pool, (_, index, generation): Triple) -> bool {
    if index as usize >= SLOTS || index >= pool.header().bump {
        return false;
    }
    let slot = &pool.slots()[index as usize];
    slot.header.tag == SLOT_UNUSED || slot.header.generation > generation
}

fn unchanged<const N: usize>(words: &[u32; N], before: &[u32; N]) -> bool {
    let mut same = true;
    for at in 0..N {
        same &= words[at] == before[at];
    }
    same
}

/// Any sound pool, and a handle the checker picks that is gone when `tracked`.
struct Step {
    words: [u32; WORDS],
    old: Triple,
    tracked: bool,
}

impl Step {
    fn any() -> Step {
        let mut words: [u32; WORDS] = kani::any();
        let old: Triple = (kani::any(), kani::any(), kani::any());
        let tracked: bool = kani::any();
        let pool = pool_over(&mut words);
        kani::assume(sound(&pool));
        kani::assume(!tracked || gone(&pool, old));
        Step {
            words,
            old,
            tracked,
        }
    }

    /// The pool after the step is sound, the gone handle is still gone and resolves as
    /// neither kind.
    fn check_after(&mut self) {
        let pool = pool_over(&mut self.words);
        assert!(sound(&pool));
        if self.tracked {
            assert!(gone(&pool, self.old));
            assert!(!resolves(&pool, self.old));
            assert!(!resolves(&pool, flipped(self.old)));
        }
    }
}

/// The base of the induction: an empty pool of any capacity the slots hold, with any kind
/// limits and reserve, is sound.
#[kani::proof]
#[kani::unwind(10)]
fn an_empty_pool_is_sound() {
    let mut words = [0u32; WORDS];
    let mut pool = pool_over(&mut words);
    let capacity: u32 = kani::any();
    kani::assume(capacity as usize <= SLOTS);
    assert!(pool.grow(capacity).is_ok());
    pool.set_limits(kani::any(), kani::any());
    pool.set_reserve(kani::any());
    assert!(sound(&pool));
    kani::cover!(capacity as usize == SLOTS, "a pool of every slot");
}

/// A claim on a sound pool takes a slot that was not live and makes it live with the
/// kind asked for, from the free list or the unused tail; a refusal is never
/// `PoolCorrupt` and changes no word.
#[kani::proof]
#[kani::unwind(145)]
fn a_claim_keeps_a_sound_pool_sound() {
    let mut step = Step::any();
    let before = step.words;
    let mut pool = pool_over(&mut step.words);
    let bump = pool.header().bump;
    let exit: bool = kani::any();
    let privileged: bool = kani::any();
    let live_before = live_tags::<SLOTS>(&pool);
    match claim_as(&mut pool, exit, kani::any(), privileged) {
        Ok((_, index, _)) => {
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
            kani::cover!(index < bump, "a claim from the free list");
            kani::cover!(index == bump, "a claim from the unused tail");
            step.check_after();
        }
        Err(error) => {
            assert!(error != EngineError::PoolCorrupt);
            assert!(unchanged(&step.words, &before));
            kani::cover!(bump > 0, "a claim refused on a pool in use");
        }
    }
}

/// A release on a sound pool succeeds exactly when the handle resolves, and the handle is
/// then gone and resolves as neither kind; a refusal is never `PoolCorrupt` and changes no
/// word.
#[kani::proof]
#[kani::unwind(145)]
fn a_release_keeps_a_sound_pool_sound() {
    let mut step = Step::any();
    let before = step.words;
    let mut pool = pool_over(&mut step.words);
    let handle: Triple = (kani::any(), kani::any(), kani::any());
    let could = resolves(&pool, handle);
    match release_as(&mut pool, handle) {
        Ok(()) => {
            assert!(could);
            assert!(gone(&pool, handle));
            assert!(!resolves(&pool, handle));
            assert!(!resolves(&pool, flipped(handle)));
            kani::cover!(
                handle.2 == u32::MAX,
                "a release at the top generation retires"
            );
            kani::cover!(step.tracked, "a release with a handle gone before");
            step.check_after();
        }
        Err(error) => {
            assert!(!could);
            assert!(error != EngineError::PoolCorrupt);
            assert!(unchanged(&step.words, &before));
            kani::cover!(
                step.tracked && handle == step.old,
                "a gone handle is refused"
            );
        }
    }
}

/// A handle resolves as at most one kind, `resolve_mut` agrees with `resolve`, and
/// neither changes a word.
#[kani::proof]
#[kani::unwind(145)]
fn a_resolve_names_one_kind_and_changes_nothing() {
    let mut step = Step::any();
    let before = step.words;
    let mut pool = pool_over(&mut step.words);
    let handle: Triple = (kani::any(), kani::any(), kani::any());
    let by_position = resolves(&pool, (false, handle.1, handle.2));
    let by_exit = resolves(&pool, (true, handle.1, handle.2));
    assert!(!(by_position && by_exit));
    kani::cover!(by_position || by_exit, "a handle resolves");
    assert!(resolves_mut(&mut pool, handle) == resolves(&pool, handle));
    assert!(unchanged(&step.words, &before));
}

/// A grow on a sound pool sets the capacity it asks for; a refusal changes no word.
/// New limits or a new reserve change nothing else.
#[kani::proof]
#[kani::unwind(145)]
fn a_grow_or_new_limits_keep_a_sound_pool_sound() {
    let mut step = Step::any();
    let before = step.words;
    let mut pool = pool_over(&mut step.words);
    match kani::any::<u8>() % 3 {
        0 => {
            let target: u32 = kani::any();
            match pool.grow(target) {
                Ok(()) => {
                    assert!(pool.header().capacity == target);
                    kani::cover!(pool.header().bump > 0, "a pool in use grows");
                }
                Err(_) => {
                    assert!(unchanged(&step.words, &before));
                    kani::cover!(true, "a grow is refused");
                }
            }
        }
        1 => pool.set_limits(kani::any(), kani::any()),
        _ => pool.set_reserve(kani::any()),
    }
    step.check_after();
}

/// Any bytes at all, headers included: a claim never takes a live slot.
#[kani::proof]
#[kani::unwind(145)]
fn arbitrary_bytes_never_let_a_claim_take_a_live_slot() {
    let mut words: [u32; RAW_WORDS] = kani::any();
    let mut pool = pool_over(&mut words);
    let live_before = live_tags::<RAW_SLOTS>(&pool);
    let exit: bool = kani::any();
    let privileged: bool = kani::any();
    if let Ok((_, index, _)) = claim_as(&mut pool, exit, kani::any(), privileged) {
        assert!((index as usize) < RAW_SLOTS);
        assert!(!live_before[index as usize]);
        kani::cover!(true, "a claim on arbitrary bytes is granted");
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
    let released = release_as(&mut pool, handle);
    kani::cover!(released.is_ok(), "a release on arbitrary bytes is granted");
    let grown = pool.grow(kani::any());
    kani::cover!(grown.is_ok(), "a grow on arbitrary bytes is granted");
    let privileged: bool = kani::any();
    let claimed = claim_as(&mut pool, kani::any(), kani::any(), privileged);
    kani::cover!(claimed.is_ok(), "a claim on arbitrary bytes is granted");
}
