//! Bounded model checking (`make kani`) of what an exit is stored as and the order exits
//! fire in: a record's body read back after it is written, a record's handle as one number,
//! and the heap key of a trigger price, which orders a region by price then time.
//! Compiled only under `cfg(kani)`, so ordinary builds and `cargo test` see an empty file.
#![cfg(kani)]

use noirwire_orderbook_engine::*;

fn any_region() -> HeapRegion {
    let at: usize = kani::any();
    kani::assume(at < HEAP_REGIONS);
    HeapRegion::ALL[at]
}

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
        }
        _ => {
            assert!(written.is_ok());
            assert!(ExitRecord::read(&body) == Ok(record));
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
        }
        Err(error) => {
            assert!(handle.index == u32::MAX);
            assert!(error == EngineError::MathOverflow);
        }
    }
    let stored: u64 = kani::any();
    match handle_from_stored(stored) {
        Some(named) => assert!(stored_handle(named) == Ok(stored)),
        None => assert!(stored & u64::from(u32::MAX) == 0),
    }
}

/// A region's key and its value are one to one, and comparing keys then ties is a total
/// order that is exactly price then time: of two different entries one fires first, and it
/// is the one with the better price, or with the earlier tie at one price.
#[kani::proof]
fn the_heap_key_orders_a_region_by_price_then_time() {
    let region = any_region();
    let (price, tie, other, other_tie): (u64, u64, u64, u64) =
        (kani::any(), kani::any(), kani::any(), kani::any());
    assert!(region.value(region.key(price)) == price);
    kani::assume((price, tie) != (other, other_tie));
    let before = (region.key(price), tie) < (region.key(other), other_tie);
    let after = (region.key(other), other_tie) < (region.key(price), tie);
    assert!(before != after);
    assert!(before == fires_first(region, price, tie, other, other_tie));
}
