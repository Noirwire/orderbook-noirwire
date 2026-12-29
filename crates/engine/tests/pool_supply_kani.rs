//! Bounded model checking (`make kani`) of the pool calls a page's supply rests on: the
//! open supply against the claims it allows, `admits` and `admits_both` against the claims
//! they answer for, the reserve mark, `reissue` and `release` at any generation, the
//! owner check of `resolve_owned`, and the home page of every seat. Compiled only under
//! `cfg(kani)`, so ordinary builds and `cargo test` see an empty file.
#![cfg(kani)]

mod common;

use common::pool::{claim_as, release_as, resolve_as};
use noirwire_orderbook_engine::*;

const SLOTS: usize = 3;
const WORDS: usize = (POOL_HEADER_SIZE + SLOTS * POOL_SLOT_SIZE) / 4;
/// The word of slot 0's generation: its header's second word.
const FIRST_GENERATION: usize = POOL_HEADER_SIZE / 4 + 1;
/// The most claims an `admits` or `admits_both` harness asks about, as many as the slots;
/// a page with fewer slots left answers that it is full. The harness loops run to this
/// fixed count, so the checker unrolls them no further.
const MOST_CLAIMS: u32 = SLOTS as u32;

type Triple = (bool, u32, u32);

fn pool_over(words: &mut [u32; WORDS]) -> Pool<'_> {
    match Pool::from_bytes(bytemuck::cast_slice_mut(words)) {
        Ok(pool) => pool,
        Err(_) => unreachable!(),
    }
}

/// A pool whose capacity, kind limits and reserve the checker picks, after up to two
/// claims or releases it picks too: every state a short history reaches.
fn lived_in() -> [u32; WORDS] {
    let mut words = [0u32; WORDS];
    let mut pool = pool_over(&mut words);
    let capacity: u32 = kani::any();
    kani::assume(capacity as usize <= SLOTS);
    assert!(pool.grow(capacity).is_ok());
    pool.set_limits(kani::any(), kani::any());
    pool.set_reserve(kani::any());
    let mut held: Option<Triple> = None;
    for _ in 0..2 {
        match held {
            Some((exit, index, generation)) if kani::any::<bool>() => {
                assert!(release_as(&mut pool, exit, index, generation).is_ok());
                kani::cover!(true, "the history releases a claim");
                held = None;
            }
            _ => {
                let exit: bool = kani::any();
                let privileged: bool = kani::any();
                if let Ok((index, generation)) = claim_as(&mut pool, exit, kani::any(), privileged)
                {
                    held = Some((exit, index, generation));
                }
            }
        }
    }
    words
}

/// Whether two pools hold the same words, compared one word at a time: comparing the
/// arrays whole goes through a byte loop longer than the harnesses unwind.
fn unchanged(words: &[u32; WORDS], before: &[u32; WORDS]) -> bool {
    words.iter().zip(before.iter()).all(|(now, was)| now == was)
}

/// Slots that can still be claimed, from the header: the free list and the unused tail.
fn available(header: &PoolHeader) -> u32 {
    header.free_len + header.capacity - header.bump
}

fn admits_as(pool: &Pool, exit: bool, ordinary: u32, privileged: u32) -> EngineResult<()> {
    if exit {
        pool.admits::<ExitKind>(ordinary, privileged)
    } else {
        pool.admits::<PositionKind>(ordinary, privileged)
    }
}

fn from_reserve_as(pool: &Pool, (exit, index, generation): Triple) -> Option<bool> {
    if exit {
        pool.from_reserve(ExitHandle::new(index, generation))
    } else {
        pool.from_reserve(PositionHandle::new(index, generation))
    }
}

fn reissue_as(pool: &mut Pool, (exit, index, generation): Triple) -> EngineResult<u32> {
    if exit {
        pool.reissue(ExitHandle::new(index, generation))
            .map(|handle| handle.generation)
    } else {
        pool.reissue(PositionHandle::new(index, generation))
            .map(|handle| handle.generation)
    }
}

fn resolves_owned(pool: &mut Pool, (exit, index, generation): Triple, owner: u32) -> bool {
    let (read, written) = if exit {
        let handle = ExitHandle::new(index, generation);
        (
            pool.resolve_owned(handle, owner).is_some(),
            pool.resolve_owned_mut(handle, owner).is_some(),
        )
    } else {
        let handle = PositionHandle::new(index, generation);
        (
            pool.resolve_owned(handle, owner).is_some(),
            pool.resolve_owned_mut(handle, owner).is_some(),
        )
    };
    assert!(read == written);
    read
}

fn resolves(pool: &Pool, (exit, index, generation): Triple) -> bool {
    resolve_as(pool, exit, index, generation).is_some()
}

/// Makes `privileged` privileged and `ordinary` ordinary claims of one kind, in the order
/// `privileged_first` says, and tells whether every one was granted.
fn grants(
    words: &[u32; WORDS],
    exit: bool,
    ordinary: u32,
    privileged: u32,
    privileged_first: bool,
) -> bool {
    let mut copy = *words;
    let mut pool = pool_over(&mut copy);
    let mut all = true;
    for turn in 0..MOST_CLAIMS {
        if turn >= ordinary + privileged {
            break;
        }
        let is_privileged = if privileged_first {
            turn < privileged
        } else {
            turn >= ordinary
        };
        all &= claim_as(&mut pool, exit, 5, is_privileged).is_ok();
    }
    all
}

/// The open supply is exactly the ordinary claims a page grants, and the privileged
/// claims after them take exactly the rest of what can be claimed.
#[kani::proof]
#[kani::unwind(145)]
fn the_open_supply_is_what_ordinary_claims_take() {
    let mut words = lived_in();
    let mut pool = pool_over(&mut words);
    pool.set_limits(u32::MAX, u32::MAX);
    let header = *pool.header();
    let open = match header.open() {
        Ok(open) => open,
        Err(_) => unreachable!(),
    };
    assert!(open == available(&header).saturating_sub(header.reserve));
    let (mut ordinary, mut privileged) = (0u32, 0u32);
    for _ in 0..=SLOTS {
        if claim_as(&mut pool, kani::any(), 5, false).is_ok() {
            ordinary += 1;
        }
    }
    for _ in 0..=SLOTS {
        if claim_as(&mut pool, kani::any(), 5, true).is_ok() {
            privileged += 1;
        }
    }
    assert!(ordinary == open);
    assert!(privileged == available(&header) - open);
    kani::cover!(
        ordinary > 0 && privileged > 0,
        "ordinary claims take the open supply, then privileged ones the reserve"
    );
}

/// `admits` changes nothing, a yes holds in either order of the claims, and a no is a
/// claim refused when the privileged ones go first.
#[kani::proof]
#[kani::unwind(145)]
fn admits_answers_for_the_claims_in_any_order() {
    let mut words = lived_in();
    let exit: bool = kani::any();
    let ordinary: u32 = kani::any();
    let privileged: u32 = kani::any();
    kani::assume(ordinary <= 2 && privileged <= 2);
    kani::assume(ordinary + privileged <= MOST_CLAIMS);
    let before = words;
    let answer = admits_as(&pool_over(&mut words), exit, ordinary, privileged);
    assert!(unchanged(&words, &before));
    let privileged_first = grants(&words, exit, ordinary, privileged, true);
    if answer.is_ok() {
        assert!(privileged_first);
        assert!(grants(&words, exit, ordinary, privileged, false));
        kani::cover!(
            ordinary > 0 && privileged > 0,
            "a yes for claims of both kinds"
        );
    } else {
        assert!(!privileged_first);
        kani::cover!(true, "a no");
    }
}

/// `admits_both` changes nothing, and answers yes exactly when the privileged position
/// claims, then the ordinary position claims, then the exit claims are all granted.
#[kani::proof]
#[kani::unwind(145)]
fn admits_both_answers_for_both_kinds_together() {
    let mut words = lived_in();
    let positions: u32 = kani::any();
    let privileged: u32 = kani::any();
    let exits: u32 = kani::any();
    kani::assume(positions <= 2 && privileged <= 1 && exits <= 2);
    kani::assume(positions + privileged + exits <= MOST_CLAIMS);
    let before = words;
    let answer = pool_over(&mut words).admits_both(positions, privileged, exits);
    assert!(unchanged(&words, &before));
    let mut pool = pool_over(&mut words);
    let mut all = true;
    for turn in 0..MOST_CLAIMS {
        if turn >= privileged + positions + exits {
            break;
        }
        let (exit, is_privileged) = (turn >= privileged + positions, turn < privileged);
        all &= claim_as(&mut pool, exit, 5, is_privileged).is_ok();
    }
    assert!(answer.is_ok() == all);
    kani::cover!(
        all && positions > 0 && exits > 0,
        "a yes for positions and exits together"
    );
    kani::cover!(!all, "a no");
}

/// A claim is marked as taken from the reserve exactly when the reserve paid for it, the
/// mark answers only to the claim's own handle, and the release that frees the slot
/// clears it.
#[kani::proof]
#[kani::unwind(145)]
fn the_reserve_mark_lasts_as_long_as_the_claim() {
    let mut words = lived_in();
    let mut pool = pool_over(&mut words);
    let header = *pool.header();
    let exit: bool = kani::any();
    let privileged: bool = kani::any();
    if let Ok((index, generation)) = claim_as(&mut pool, exit, kani::any(), privileged) {
        let handle = (exit, index, generation);
        let from_reserve = available(&header) <= header.reserve;
        kani::cover!(from_reserve, "a claim the reserve paid for");
        kani::cover!(!from_reserve, "a claim the open supply paid for");
        assert!(from_reserve_as(&pool, handle) == Some(from_reserve));
        assert!(from_reserve_as(&pool, (!exit, index, generation)).is_none());
        assert!(release_as(&mut pool, exit, index, generation).is_ok());
        assert!(from_reserve_as(&pool, handle).is_none());
        assert!(pool.slots()[index as usize].header.flags == 0);
    }
}

/// A one-slot pool whose live slot has a generation the checker picks, its body's first
/// byte and its owner too.
fn one_live_slot(words: &mut [u32; WORDS]) -> (Triple, u32, u8) {
    let exit: bool = kani::any();
    let owner: u32 = kani::any();
    let byte: u8 = kani::any();
    {
        let mut pool = pool_over(words);
        assert!(pool.grow(1).is_ok());
        pool.set_limits(1, 1);
        assert!(claim_as(&mut pool, exit, owner, false).is_ok());
    }
    let generation: u32 = kani::any();
    words[FIRST_GENERATION] = generation;
    let handle = (exit, 0, generation);
    let mut pool = pool_over(words);
    assert!(resolves_owned(&mut pool, handle, owner));
    let body = if exit {
        pool.resolve_mut(ExitHandle::new(0, generation))
    } else {
        pool.resolve_mut(PositionHandle::new(0, generation))
    };
    match body {
        Some(body) => body[0] = byte,
        None => unreachable!(),
    }
    (handle, owner, byte)
}

/// At any generation, a reissue moves the claim to a handle one generation up with the
/// same body, owner and counts, and the old handle names nothing; at the top generation
/// it is refused and writes nothing.
#[kani::proof]
#[kani::unwind(145)]
fn a_reissue_at_any_generation_retires_the_old_handle() {
    let mut words = [0u32; WORDS];
    let (handle, owner, byte) = one_live_slot(&mut words);
    let (exit, index, generation) = handle;
    let before = words;
    let mut pool = pool_over(&mut words);
    let header = *pool.header();
    let reissued = reissue_as(&mut pool, handle);
    match generation.checked_add(1) {
        None => {
            assert!(reissued == Err(EngineError::MathOverflow));
            assert!(unchanged(&words, &before));
            kani::cover!(true, "a reissue at the top generation");
        }
        Some(next) => {
            assert!(reissued == Ok(next));
            kani::cover!(generation > 0, "a reissue above generation zero");
            let fresh = (exit, index, next);
            assert!(!resolves(&pool, handle));
            assert!(resolve_as(&pool, exit, index, next) == Some(byte));
            assert!(resolves_owned(&mut pool, fresh, owner));
            assert!(bytemuck::bytes_of(pool.header()) == bytemuck::bytes_of(&header));
            assert!(release_as(&mut pool, exit, index, generation).is_err());
            assert!(release_as(&mut pool, exit, index, next).is_ok());
        }
    }
}

/// At any generation, a released handle never resolves again, and the slot comes back
/// only under a new generation: a slot at the top generation is retired instead.
#[kani::proof]
#[kani::unwind(145)]
fn a_release_at_any_generation_never_hands_the_old_handle_back() {
    let mut words = [0u32; WORDS];
    let (handle, _, _) = one_live_slot(&mut words);
    let (exit, index, generation) = handle;
    let mut pool = pool_over(&mut words);
    assert!(release_as(&mut pool, exit, index, generation).is_ok());
    assert!(!resolves(&pool, handle));
    assert!(pool.header().live_position + pool.header().live_exit == 0);
    let again: bool = kani::any();
    match claim_as(&mut pool, again, kani::any(), true) {
        Ok((at, fresh)) => {
            assert!(generation < u32::MAX);
            assert!(at == index && fresh == generation + 1);
            assert!(!resolves(&pool, handle));
            kani::cover!(again != exit, "the slot comes back as the other kind");
        }
        Err(error) => {
            assert!(generation == u32::MAX);
            assert!(error == EngineError::PoolFull);
            assert!(pool.slots()[0].header.tag == SLOT_UNUSED);
            kani::cover!(true, "a slot at the top generation is retired");
        }
    }
}

/// A live slot resolves through `resolve_owned` for the seat it was claimed for and for
/// no other, read or written.
#[kani::proof]
#[kani::unwind(145)]
fn a_slot_resolves_only_for_its_owner() {
    let mut words = lived_in();
    let mut pool = pool_over(&mut words);
    let exit: bool = kani::any();
    let owner: u32 = kani::any();
    let asker: u32 = kani::any();
    if let Ok((index, generation)) = claim_as(&mut pool, exit, owner, kani::any()) {
        let handle = (exit, index, generation);
        assert!(resolves_owned(&mut pool, handle, asker) == (asker == owner));
        kani::cover!(asker != owner, "another seat asks");
        let other_kind = (!exit, index, generation);
        assert!(!resolves_owned(&mut pool, other_kind, owner));
    }
}

/// Every seat has exactly one home page, among the pool's pages.
#[kani::proof]
fn every_seat_has_one_home_page_among_the_pages() {
    let seat: u32 = kani::any();
    let page = match home_page(seat) {
        Ok(page) => page,
        Err(_) => unreachable!(),
    };
    assert!((1..=HOME_PAGES as u32).contains(&page));
    assert!(page == 1 + seat % HOME_PAGES as u32);
    kani::cover!(page == HOME_PAGES as u32, "a seat homed on the last page");
}
