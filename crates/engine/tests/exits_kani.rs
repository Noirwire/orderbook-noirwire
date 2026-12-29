//! Bounded model checking (`make kani`) of what an exit is stored as and the order exits
//! fire in: a record's body read back after it is written, a record's handle as one number,
//! and the trigger heap itself, whose own comparison puts first the entry that fires first.
//! Compiled only under `cfg(kani)`, so ordinary builds and `cargo test` see an empty file.
#![cfg(kani)]

use noirwire_orderbook_engine::*;

/// The capacity of the heap the order proof builds.
const HEAP_ENTRIES: u32 = 2;
/// The heap's bytes as whole words: the checker follows a buffer of a few dozen words
/// field by field, but not a byte array of a few hundred, whose every read after a write
/// then stays unknown and the proof grows past any time it can be given.
const HEAP_WORDS: usize = (HEAP_HEADER_SIZE + HEAP_BYTES_PER_CAP * HEAP_ENTRIES as usize) / 8;

fn any_handle() -> ExitHandle {
    ExitHandle::new(kani::any(), kani::any())
}

fn any_record(next: Option<ExitHandle>) -> ExitRecord {
    ExitRecord {
        trigger: kani::any(),
        worst: kani::any(),
        expiry: kani::any(),
        next_attempt: kani::any(),
        parent_seq: kani::any(),
        parent_price: kani::any(),
        tie: kani::any(),
        secret: kani::any(),
        next,
        size: kani::any(),
        cum: kani::any(),
        executed: kani::any(),
        economic_gen: kani::any(),
        key_epoch: kani::any(),
        ent_id: kani::any(),
        share_bps: kani::any(),
        exit_kind: kani::any(),
        flags: kani::any(),
        region: kani::any(),
        market: kani::any(),
    }
}

/// Whether an entry at `price` and `tie` fires before one at `other` and `other_tie` in
/// `region`: a region that fires as the mark falls takes the higher price first, every
/// other the lower price or the earlier retry time first, and one price goes by time.
fn fires_first(region: HeapRegion, price: u64, tie: u64, other: u64, other_tie: u64) -> bool {
    let falling = matches!(region, HeapRegion::ExitBelow | HeapRegion::StopBelow);
    let ahead = if falling {
        price > other
    } else {
        price < other
    };
    ahead || (price == other && tie < other_tie)
}

/// Every record whose link names a slot reads back from its body exactly as it was
/// written, every field over its whole range, whatever the body held before; a link to the
/// last slot index, which the stored form cannot name, is refused.
#[kani::proof]
#[kani::unwind(120)]
fn an_exit_record_reads_back_exactly_as_it_was_written() {
    let next = if kani::any() {
        Some(any_handle())
    } else {
        None
    };
    let record = any_record(next);
    let mut body: [u8; POOL_BODY_SIZE] = kani::any();
    let written = record.write(&mut body);
    match next {
        Some(handle) if handle.index == u32::MAX => {
            assert!(written == Err(EngineError::MathOverflow));
            kani::cover!(true, "a link to the last slot index is refused");
        }
        _ => {
            assert!(written.is_ok());
            assert!(ExitRecord::read(&body) == Ok(record));
            kani::cover!(next.is_some(), "a record with a link reads back");
            kani::cover!(next.is_none(), "a record with no link reads back");
        }
    }
}

/// A handle's stored number gives the handle back, and every number that names a slot is
/// the stored number of the handle it names; a number whose low half is zero names none.
#[kani::proof]
fn a_stored_handle_and_the_handle_it_names_are_one_to_one() {
    let handle = any_handle();
    match stored_handle(handle) {
        Ok(stored) => {
            assert!(handle.index < u32::MAX);
            assert!(handle_from_stored(stored) == Some(handle));
            kani::cover!(true, "a handle is stored");
        }
        Err(error) => {
            assert!(handle.index == u32::MAX);
            assert!(error == EngineError::MathOverflow);
            kani::cover!(true, "the last slot index has no stored form");
        }
    }
    let stored: u64 = kani::any();
    match handle_from_stored(stored) {
        Some(named) => {
            assert!(stored_handle(named) == Ok(stored));
            kani::cover!(true, "a stored number names a handle");
        }
        None => {
            assert!(stored & u64::from(u32::MAX) == 0);
            kani::cover!(true, "a stored number names none");
        }
    }
}

fn heap_owner(id: u32) -> HeapOwner {
    HeapOwner {
        seat: 0,
        slot: id + 1,
        generation: 0,
    }
}

/// In every region a key and its value are one to one, and the heap's own comparison of
/// stored entries orders the region by price then time: of any two different entries put
/// into the region of an empty heap, in either order, `peek` names the one that fires
/// first, the better price first and at one price the earlier tie, with its key, tie and
/// owner as they went in. The regions are taken one at a time: a region the checker may
/// pick freely makes every write land at an unknown place, and the proof outgrows memory.
#[kani::proof]
#[kani::unwind(6)]
fn the_heap_puts_the_entry_that_fires_first_on_top() {
    for at in 0..HEAP_REGIONS {
        two_entries_in(HeapRegion::ALL[at]);
    }
}

fn two_entries_in(region: HeapRegion) {
    let price: u64 = kani::any();
    assert!(region.value(region.key(price)) == price);
    let mut words = [0u64; HEAP_WORDS];
    let mut heap = match TriggerHeap::init(bytemuck::cast_slice_mut(&mut words), HEAP_ENTRIES) {
        Ok(heap) => heap,
        Err(_) => unreachable!(),
    };
    let entries: [(u64, u64); 2] = [(kani::any(), kani::any()), (kani::any(), kani::any())];
    kani::assume(entries[0] != entries[1]);
    for id in 0..2u32 {
        let (price, tie) = entries[id as usize];
        assert!(heap.insert(region, price, tie, heap_owner(id)) == Ok(id));
    }
    let Ok(Some(top)) = heap.peek(region) else {
        unreachable!()
    };
    let [(first, first_tie), (second, second_tie)] = entries;
    let earlier_fires = fires_first(region, first, first_tie, second, second_tie);
    assert!(top.id == if earlier_fires { 0 } else { 1 });
    let (price, tie) = entries[top.id as usize];
    assert!(top.key == region.key(price) && top.tie == tie);
    assert!(top.owner == heap_owner(top.id));
    kani::cover!(earlier_fires, "the entry put in first stays on top");
    kani::cover!(
        !earlier_fires,
        "the entry put in second rises above the first"
    );
    kani::cover!(first == second, "one price goes by time");
}
