//! The indexed trigger heap: the byte layout, each rule and refusal, a plain sorted
//! list run against the heap on random histories, and heaps built from arbitrary bytes.

mod common;

use common::{le32, le64, put32, put64};
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

fn owner(n: u32) -> HeapOwner {
    HeapOwner {
        seat: n,
        slot: n + 1,
        generation: n.wrapping_mul(7),
    }
}

fn bytes_for(cap: u32) -> Vec<u8> {
    vec![0xAB; TriggerHeap::byte_len(cap).unwrap()]
}

fn heap_over(bytes: &mut [u8], cap: u32) -> TriggerHeap<'_> {
    TriggerHeap::init(bytes, cap).unwrap()
}

fn fill(heap: &mut TriggerHeap<'_>, region: HeapRegion, values: &[u64]) -> Vec<u32> {
    values
        .iter()
        .enumerate()
        .map(|(n, value)| {
            let tie = heap.take_tie().unwrap();
            heap.insert(region, *value, tie, owner(n as u32)).unwrap()
        })
        .collect()
}

fn drain(heap: &mut TriggerHeap<'_>, region: HeapRegion) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    while let Some(entry) = heap.pop(region).unwrap() {
        out.push((region.value(entry.key), entry.tie));
    }
    out
}

#[test]
fn the_heap_byte_length_follows_the_per_capacity_figures() {
    assert_eq!(HEAP_HEADER_SIZE, 64);
    assert_eq!(HEAP_ENTRY_SIZE, 32);
    assert_eq!(HEAP_BYTES_PER_CAP, 52);
    assert_eq!(TriggerHeap::byte_len(0).unwrap(), 64);
    assert_eq!(TriggerHeap::byte_len(195).unwrap(), 10_204);
    assert_eq!(TriggerHeap::byte_len(512).unwrap(), 26_688);
    assert_eq!(TriggerHeap::byte_len(587).unwrap(), 30_588);
    assert_eq!(TriggerHeap::byte_len(8_192).unwrap(), 426_048);
    assert_eq!(TIE_NEW_BASE, 1_125_899_906_842_624);
}

#[test]
fn init_writes_the_header_and_leaves_the_common_header_alone() {
    let mut bytes = bytes_for(10);
    bytes[..16].copy_from_slice(b"nwheap__\x01\x02\x03\x04\x05\x06\x07\x08");
    let before = bytes[..16].to_vec();
    heap_over(&mut bytes, 10);
    assert_eq!(&bytes[..16], &before[..]);
    assert_eq!(le32(&bytes, 16), 10);
    assert!(bytes[20..56].iter().all(|byte| *byte == 0));
    assert_eq!(le64(&bytes, 56), 1 << 50);
    assert!(bytes[64..].iter().all(|byte| *byte == 0));
}

#[test]
fn init_takes_a_tail_below_52_bytes_and_refuses_the_rest() {
    let mut exact = bytes_for(4);
    exact.extend([1; 51]);
    assert!(TriggerHeap::init(&mut exact, 4).is_ok());
    let mut too_long = bytes_for(4);
    too_long.extend([1; 52]);
    assert_eq!(
        TriggerHeap::init(&mut too_long, 4).err(),
        Some(E::HeapCapacity)
    );
    let mut too_short = bytes_for(4);
    too_short.pop();
    assert_eq!(
        TriggerHeap::init(&mut too_short, 4).err(),
        Some(E::HeapCapacity)
    );
    let mut tiny = vec![0u8; 63];
    assert_eq!(TriggerHeap::init(&mut tiny, 0).err(), Some(E::HeapCapacity));
}

#[test]
fn a_heap_of_no_capacity_is_empty_and_full() {
    let mut bytes = bytes_for(0);
    let mut heap = heap_over(&mut bytes, 0);
    assert_eq!(heap.peek(HeapRegion::Retry).unwrap(), None);
    assert_eq!(heap.pop(HeapRegion::ExitAbove).unwrap(), None);
    assert_eq!(heap.reserve(1), Err(E::HeapFull));
    assert_eq!(
        heap.insert(HeapRegion::StopAbove, 1, 1, owner(1)),
        Err(E::HeapFull)
    );
    heap.audit().unwrap();
}

#[test]
fn the_tie_counter_starts_at_the_new_base_and_rises_by_one() {
    let mut bytes = bytes_for(2);
    let mut heap = heap_over(&mut bytes, 2);
    assert_eq!(heap.take_tie().unwrap(), TIE_NEW_BASE);
    assert_eq!(heap.take_tie().unwrap(), TIE_NEW_BASE + 1);
    assert_eq!(le64(&bytes, 56), TIE_NEW_BASE + 2);
}

#[test]
fn the_tie_counter_at_its_top_refuses_instead_of_wrapping() {
    let mut bytes = bytes_for(2);
    heap_over(&mut bytes, 2);
    put64(&mut bytes, 56, u64::MAX);
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(heap.take_tie(), Err(E::MathOverflow));
}

#[test]
fn a_claim_of_two_places_needs_records_plus_two_within_the_capacity() {
    let mut bytes = bytes_for(5);
    let mut heap = heap_over(&mut bytes, 5);
    heap.reserve(2).unwrap();
    heap.reserve(2).unwrap();
    assert_eq!(heap.records().unwrap(), 4);
    assert_eq!(heap.reserve(2), Err(E::HeapFull));
    assert_eq!(heap.records().unwrap(), 4);
    heap.reserve(1).unwrap();
    assert_eq!(heap.reserve(1), Err(E::HeapFull));
    heap.release(2).unwrap();
    assert_eq!(heap.records().unwrap(), 3);
    heap.reserve(2).unwrap();
    assert_eq!(heap.records().unwrap(), 5);
}

#[test]
fn releasing_more_places_than_are_held_is_corruption() {
    let mut bytes = bytes_for(5);
    let mut heap = heap_over(&mut bytes, 5);
    heap.reserve(1).unwrap();
    assert_eq!(heap.release(2), Err(E::HeapCorrupt));
    assert_eq!(heap.records().unwrap(), 1);
}

#[test]
fn a_reservation_that_overflows_the_counter_is_refused() {
    let mut bytes = bytes_for(5);
    let mut heap = heap_over(&mut bytes, 5);
    heap.reserve(3).unwrap();
    assert_eq!(heap.reserve(u32::MAX), Err(E::MathOverflow));
    assert_eq!(heap.records().unwrap(), 3);
}

#[test]
fn regions_are_numbered_as_a_records_where_field_numbers_them() {
    for (number, region) in HeapRegion::ALL.iter().enumerate() {
        assert_eq!(region.number() as usize, number + 1);
        assert_eq!(HeapRegion::from_where(region.number()), Some(*region));
    }
    assert_eq!(HeapRegion::from_where(0), None);
    assert_eq!(HeapRegion::from_where(6), None);
}

#[test]
fn below_regions_key_on_the_bitwise_not_and_the_others_on_the_value() {
    assert_eq!(HeapRegion::ExitAbove.key(1_000), 1_000);
    assert_eq!(HeapRegion::StopAbove.key(1_000), 1_000);
    assert_eq!(HeapRegion::Retry.key(1_000), 1_000);
    assert_eq!(HeapRegion::ExitBelow.key(1_000), !1_000u64);
    assert_eq!(HeapRegion::StopBelow.key(1_000), !1_000u64);
    assert_eq!(HeapRegion::StopBelow.value(!1_000u64), 1_000);
}

#[test]
fn an_above_region_serves_the_lowest_trigger_price_first() {
    let mut bytes = bytes_for(8);
    let mut heap = heap_over(&mut bytes, 8);
    fill(&mut heap, HeapRegion::ExitAbove, &[50, 20, 90, 20, 70]);
    heap.audit().unwrap();
    let served: Vec<u64> = drain(&mut heap, HeapRegion::ExitAbove)
        .iter()
        .map(|(price, _)| *price)
        .collect();
    assert_eq!(served, vec![20, 20, 50, 70, 90]);
}

#[test]
fn a_below_region_serves_the_highest_trigger_price_first() {
    let mut bytes = bytes_for(8);
    let mut heap = heap_over(&mut bytes, 8);
    fill(&mut heap, HeapRegion::StopBelow, &[50, 20, 90, 70]);
    let served: Vec<u64> = drain(&mut heap, HeapRegion::StopBelow)
        .iter()
        .map(|(price, _)| *price)
        .collect();
    assert_eq!(served, vec![90, 70, 50, 20]);
}

#[test]
fn equal_prices_are_served_lower_tie_first() {
    let mut bytes = bytes_for(8);
    let mut heap = heap_over(&mut bytes, 8);
    for tie in [40u64, 10, 30, 20] {
        heap.insert(HeapRegion::StopAbove, 5, tie, owner(tie as u32))
            .unwrap();
    }
    let ties: Vec<u64> = drain(&mut heap, HeapRegion::StopAbove)
        .iter()
        .map(|(_, tie)| *tie)
        .collect();
    assert_eq!(ties, vec![10, 20, 30, 40]);
}

#[test]
fn a_converted_tie_is_served_before_a_new_one_at_the_same_price() {
    let mut bytes = bytes_for(4);
    let mut heap = heap_over(&mut bytes, 4);
    let fresh = heap.take_tie().unwrap();
    heap.insert(HeapRegion::ExitAbove, 7, fresh, owner(1))
        .unwrap();
    heap.insert(HeapRegion::ExitAbove, 7, 1_125_899_906_718_451, owner(2))
        .unwrap();
    assert_eq!(
        heap.pop(HeapRegion::ExitAbove).unwrap().unwrap().tie,
        1_125_899_906_718_451
    );
}

#[test]
fn the_five_regions_do_not_see_each_others_entries() {
    let mut bytes = bytes_for(10);
    let mut heap = heap_over(&mut bytes, 10);
    for (n, region) in HeapRegion::ALL.iter().enumerate() {
        heap.insert(*region, 100 - n as u64, n as u64, owner(n as u32))
            .unwrap();
    }
    for region in HeapRegion::ALL {
        assert_eq!(heap.len(region).unwrap(), 1);
    }
    let root = heap.peek(HeapRegion::StopAbove).unwrap().unwrap();
    assert_eq!(root.owner, owner(2));
    assert_eq!(root.key, 98);
    heap.audit().unwrap();
}

#[test]
fn an_entry_is_written_at_the_fixed_offsets() {
    let mut bytes = bytes_for(3);
    let mut heap = heap_over(&mut bytes, 3);
    let id = heap
        .insert(
            HeapRegion::ExitBelow,
            0x0102,
            0x0A0B,
            HeapOwner {
                seat: 9,
                slot: 8,
                generation: 7,
            },
        )
        .unwrap();
    assert_eq!(id, 0);
    assert_eq!(le32(&bytes, 44), 1);
    assert_eq!(le32(&bytes, 24), 1);
    assert_eq!(le64(&bytes, 64), !0x0102u64);
    assert_eq!(le64(&bytes, 72), 0x0A0B);
    assert_eq!(le32(&bytes, 80), 9);
    assert_eq!(le32(&bytes, 84), 8);
    assert_eq!(le32(&bytes, 88), 7);
    assert_eq!(le32(&bytes, 92), 0);
    let region_two = 64 + 32 * 3 + 4 * 3;
    assert_eq!(le32(&bytes, region_two), 0);
}

#[test]
fn ids_are_handed_out_in_order_and_a_freed_one_comes_back_first() {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[10, 20, 30, 40]);
    assert_eq!(ids, vec![0, 1, 2, 3]);
    heap.remove(HeapRegion::ExitAbove, 1, owner(1)).unwrap();
    heap.remove(HeapRegion::ExitAbove, 2, owner(2)).unwrap();
    heap.audit().unwrap();
    let a = heap.insert(HeapRegion::StopBelow, 5, 5, owner(10)).unwrap();
    let b = heap.insert(HeapRegion::StopBelow, 6, 6, owner(11)).unwrap();
    let c = heap.insert(HeapRegion::StopBelow, 7, 7, owner(12)).unwrap();
    assert_eq!((a, b, c), (2, 1, 4));
    heap.audit().unwrap();
}

#[test]
fn removal_by_id_works_from_the_middle_and_keeps_every_other_id_valid() {
    let mut bytes = bytes_for(8);
    let mut heap = heap_over(&mut bytes, 8);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[5, 1, 8, 3, 9, 2, 7]);
    heap.remove(HeapRegion::ExitAbove, ids[3], owner(3))
        .unwrap();
    heap.audit().unwrap();
    heap.remove(HeapRegion::ExitAbove, ids[0], owner(0))
        .unwrap();
    heap.audit().unwrap();
    let served: Vec<u64> = drain(&mut heap, HeapRegion::ExitAbove)
        .iter()
        .map(|(price, _)| *price)
        .collect();
    assert_eq!(served, vec![1, 2, 7, 8, 9]);
}

#[test]
fn removing_the_last_position_needs_no_sift() {
    let mut bytes = bytes_for(4);
    let mut heap = heap_over(&mut bytes, 4);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[1, 2, 3]);
    heap.remove(HeapRegion::ExitAbove, ids[2], owner(2))
        .unwrap();
    assert_eq!(heap.len(HeapRegion::ExitAbove).unwrap(), 2);
    heap.audit().unwrap();
}

#[test]
fn removal_in_the_wrong_region_or_for_the_wrong_owner_is_corruption_and_changes_nothing() {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[1, 2]);
    fill(&mut heap, HeapRegion::StopAbove, &[1, 2]);
    let before = bytes.clone();
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(
        heap.remove(HeapRegion::StopAbove, ids[0], owner(0)),
        Err(E::HeapCorrupt)
    );
    for wrong in [
        HeapOwner {
            seat: 99,
            ..owner(0)
        },
        HeapOwner {
            slot: 99,
            ..owner(0)
        },
        HeapOwner {
            generation: 99,
            ..owner(0)
        },
        HeapOwner {
            slot: 0,
            ..owner(0)
        },
    ] {
        assert_eq!(
            heap.remove(HeapRegion::ExitAbove, ids[0], wrong),
            Err(E::HeapCorrupt)
        );
    }
    assert_eq!(
        heap.remove(HeapRegion::ExitAbove, 5, owner(0)),
        Err(E::HeapCorrupt)
    );
    assert_eq!(
        heap.remove(HeapRegion::ExitAbove, u32::MAX, owner(0)),
        Err(E::HeapCorrupt)
    );
    assert_eq!(bytes, before);
}

#[test]
fn a_removed_entry_cannot_be_removed_twice() {
    let mut bytes = bytes_for(4);
    let mut heap = heap_over(&mut bytes, 4);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[1, 2]);
    heap.remove(HeapRegion::ExitAbove, ids[0], owner(0))
        .unwrap();
    assert_eq!(
        heap.remove(HeapRegion::ExitAbove, ids[0], owner(0)),
        Err(E::HeapCorrupt)
    );
}

#[test]
fn an_insert_with_no_entry_left_is_heap_full_and_changes_nothing() {
    let mut bytes = bytes_for(3);
    let mut heap = heap_over(&mut bytes, 3);
    fill(&mut heap, HeapRegion::ExitAbove, &[1, 2]);
    fill(&mut heap, HeapRegion::StopAbove, &[1]);
    let before = bytes.clone();
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(
        heap.insert(HeapRegion::Retry, 1, 1, owner(9)),
        Err(E::HeapFull)
    );
    assert_eq!(bytes, before);
}

#[test]
fn an_insert_for_a_free_owner_slot_is_refused() {
    let mut bytes = bytes_for(3);
    let mut heap = heap_over(&mut bytes, 3);
    let no_slot = HeapOwner {
        seat: 1,
        slot: 0,
        generation: 1,
    };
    assert_eq!(
        heap.insert(HeapRegion::Retry, 1, 1, no_slot),
        Err(E::InvariantBroken)
    );
}

#[test]
fn a_full_heap_frees_a_place_with_a_pop() {
    let mut bytes = bytes_for(3);
    let mut heap = heap_over(&mut bytes, 3);
    fill(&mut heap, HeapRegion::ExitAbove, &[3, 2, 1]);
    assert_eq!(
        heap.insert(HeapRegion::ExitAbove, 0, 0, owner(9)),
        Err(E::HeapFull)
    );
    assert_eq!(heap.pop(HeapRegion::ExitAbove).unwrap().unwrap().key, 1);
    heap.insert(HeapRegion::ExitAbove, 0, 0, owner(9)).unwrap();
    heap.audit().unwrap();
}

#[test]
fn peek_leaves_the_heap_alone_and_pop_returns_what_peek_showed() {
    let mut bytes = bytes_for(4);
    let mut heap = heap_over(&mut bytes, 4);
    fill(&mut heap, HeapRegion::StopBelow, &[4, 9, 6]);
    let peeked = heap.peek(HeapRegion::StopBelow).unwrap().unwrap();
    assert_eq!(HeapRegion::StopBelow.value(peeked.key), 9);
    assert_eq!(heap.len(HeapRegion::StopBelow).unwrap(), 3);
    assert_eq!(heap.pop(HeapRegion::StopBelow).unwrap(), Some(peeked));
    assert_eq!(heap.len(HeapRegion::StopBelow).unwrap(), 2);
}

#[test]
fn moving_to_retry_keeps_the_id_and_the_tie_and_changes_the_key() {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    let ids = fill(&mut heap, HeapRegion::ExitBelow, &[10, 20, 30]);
    let root = heap.peek(HeapRegion::ExitBelow).unwrap().unwrap();
    assert_eq!(root.id, ids[2]);
    heap.move_to_retry(HeapRegion::ExitBelow, root.id, root.owner, 5_000)
        .unwrap();
    heap.audit().unwrap();
    assert_eq!(heap.len(HeapRegion::ExitBelow).unwrap(), 2);
    let moved = heap.peek(HeapRegion::Retry).unwrap().unwrap();
    assert_eq!(moved.id, root.id);
    assert_eq!(moved.tie, root.tie);
    assert_eq!(moved.key, 5_000);
    assert_eq!(moved.owner, root.owner);
    heap.remove(HeapRegion::Retry, moved.id, moved.owner)
        .unwrap();
    heap.audit().unwrap();
}

#[test]
fn an_entry_moves_back_out_of_retry_or_to_a_later_attempt_keeping_its_id_and_tie() {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    fill(&mut heap, HeapRegion::ExitBelow, &[10, 20]);
    fill(&mut heap, HeapRegion::Retry, &[7, 9]);
    let retried = heap.peek(HeapRegion::Retry).unwrap().unwrap();
    heap.move_entry(
        HeapRegion::Retry,
        HeapRegion::Retry,
        retried.id,
        retried.owner,
        11,
    )
    .unwrap();
    heap.audit().unwrap();
    assert_eq!(heap.len(HeapRegion::Retry).unwrap(), 2);
    let first = heap.peek(HeapRegion::Retry).unwrap().unwrap();
    assert_eq!(first.key, 9, "the later attempt goes behind");

    heap.move_entry(
        HeapRegion::Retry,
        HeapRegion::ExitBelow,
        retried.id,
        retried.owner,
        30,
    )
    .unwrap();
    heap.audit().unwrap();
    assert_eq!(heap.len(HeapRegion::Retry).unwrap(), 1);
    let back = heap.peek(HeapRegion::ExitBelow).unwrap().unwrap();
    assert_eq!(
        (back.id, back.tie, back.owner),
        (retried.id, retried.tie, retried.owner)
    );
    assert_eq!(HeapRegion::ExitBelow.value(back.key), 30);
    let before = bytes.clone();
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(
        heap.move_entry(
            HeapRegion::Retry,
            HeapRegion::ExitBelow,
            retried.id,
            retried.owner,
            1
        ),
        Err(E::HeapCorrupt),
        "no longer in retry"
    );
    assert_eq!(bytes, before);
}

#[test]
fn retry_serves_the_earliest_attempt_first_and_breaks_a_tie_by_tie() {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    let ids = fill(&mut heap, HeapRegion::StopAbove, &[1, 2, 3]);
    for (n, id) in ids.iter().enumerate() {
        heap.move_to_retry(
            HeapRegion::StopAbove,
            *id,
            owner(n as u32),
            100 - (n as u64 % 2) * 50,
        )
        .unwrap();
    }
    let served: Vec<(u64, u64)> = drain(&mut heap, HeapRegion::Retry);
    assert_eq!(
        served.iter().map(|s| s.0).collect::<Vec<_>>(),
        vec![50, 100, 100]
    );
    assert!(served[1].1 < served[2].1);
}

#[test]
fn moving_out_of_retry_or_with_a_wrong_handle_is_refused_and_changes_nothing() {
    let mut bytes = bytes_for(4);
    let mut heap = heap_over(&mut bytes, 4);
    let ids = fill(&mut heap, HeapRegion::ExitAbove, &[1, 2]);
    let before = bytes.clone();
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(
        heap.move_to_retry(HeapRegion::Retry, ids[0], owner(0), 1),
        Err(E::InvariantBroken)
    );
    assert_eq!(
        heap.move_to_retry(HeapRegion::ExitAbove, ids[0], owner(7), 1),
        Err(E::HeapCorrupt)
    );
    assert_eq!(
        heap.move_to_retry(HeapRegion::StopBelow, ids[0], owner(0), 1),
        Err(E::HeapCorrupt)
    );
    assert_eq!(bytes, before);
}

#[test]
fn growing_moves_the_arrays_and_keeps_every_entry_and_id() {
    let mut small = bytes_for(5);
    let mut heap = heap_over(&mut small, 5);
    for (n, region) in HeapRegion::ALL.iter().enumerate() {
        fill(&mut heap, *region, &[9 - n as u64]);
    }
    heap.reserve(2).unwrap();
    let mut big = small.clone();
    big.resize(TriggerHeap::byte_len(12).unwrap() + 20, 0xEE);
    TriggerHeap::grow(&mut big, 12).unwrap();
    let mut heap = TriggerHeap::open(&mut big).unwrap();
    assert_eq!(heap.capacity(), 12);
    assert_eq!(heap.records().unwrap(), 2);
    heap.audit().unwrap();
    for (n, region) in HeapRegion::ALL.iter().enumerate() {
        let root = heap.peek(*region).unwrap().unwrap();
        assert_eq!(root.id, n as u32);
        assert_eq!(root.owner, owner(0));
    }
    for n in 0..7 {
        heap.insert(HeapRegion::Retry, n, 100 + n, owner(50 + n as u32))
            .unwrap();
    }
    heap.audit().unwrap();
    assert_eq!(heap.len(HeapRegion::Retry).unwrap(), 8);
}

#[test]
fn growing_a_full_heap_makes_room_and_audits_clean() {
    let mut small = bytes_for(4);
    let mut heap = heap_over(&mut small, 4);
    for region in [HeapRegion::StopAbove, HeapRegion::StopBelow] {
        fill(&mut heap, region, &[3, 1]);
    }
    small.resize(TriggerHeap::byte_len(9).unwrap(), 0xCD);
    TriggerHeap::grow(&mut small, 9).unwrap();
    let mut heap = TriggerHeap::open(&mut small).unwrap();
    heap.audit().unwrap();
    heap.insert(HeapRegion::ExitAbove, 1, 1, owner(40)).unwrap();
    assert_eq!(
        drain(&mut heap, HeapRegion::StopAbove).first().map(|e| e.0),
        Some(1)
    );
}

#[test]
fn growing_refuses_a_smaller_capacity_and_a_slice_of_the_wrong_length() {
    let mut bytes = bytes_for(4);
    heap_over(&mut bytes, 4);
    let before = bytes.clone();
    assert_eq!(TriggerHeap::grow(&mut bytes, 3), Err(E::HeapCapacity));
    assert_eq!(TriggerHeap::grow(&mut bytes, 5), Err(E::HeapCapacity));
    assert_eq!(bytes, before);
    let mut long = bytes.clone();
    long.resize(TriggerHeap::byte_len(5).unwrap() + 52, 0);
    assert_eq!(TriggerHeap::grow(&mut long, 5), Err(E::HeapCapacity));
    let mut same = bytes.clone();
    TriggerHeap::grow(&mut same, 4).unwrap();
    assert_eq!(same, before);
}

#[test]
fn opening_refuses_a_bad_length_and_inconsistent_counters() {
    let mut good = bytes_for(4);
    heap_over(&mut good, 4);
    let mut short = good.clone();
    short.pop();
    assert_eq!(TriggerHeap::open(&mut short).err(), Some(E::HeapCorrupt));
    let mut long = good.clone();
    long.extend([0; 52]);
    assert_eq!(TriggerHeap::open(&mut long).err(), Some(E::HeapCorrupt));
    let mut tiny = vec![0u8; 10];
    assert_eq!(TriggerHeap::open(&mut tiny).err(), Some(E::HeapCorrupt));
    for (at, value) in [(20, 5), (36, 5), (40, 5), (44, 5), (52, 1)] {
        let mut bad = good.clone();
        put32(&mut bad, at, value);
        assert_eq!(
            TriggerHeap::open(&mut bad).err(),
            Some(E::HeapCorrupt),
            "{at}"
        );
    }
}

fn two_regions() -> Vec<u8> {
    let mut bytes = bytes_for(6);
    let mut heap = heap_over(&mut bytes, 6);
    fill(&mut heap, HeapRegion::ExitAbove, &[1, 2, 3]);
    fill(&mut heap, HeapRegion::StopBelow, &[1, 2]);
    heap.remove(HeapRegion::ExitAbove, 1, owner(1)).unwrap();
    heap.audit().unwrap();
    bytes
}

fn audit_of(mut bytes: Vec<u8>) -> EngineResult<()> {
    TriggerHeap::open(&mut bytes)?.audit()
}

#[test]
fn the_audit_accepts_a_sound_heap() {
    assert_eq!(audit_of(two_regions()), Ok(()));
}

#[test]
fn the_audit_names_each_way_the_bytes_can_contradict_themselves() {
    let cap = 6;
    let entry = |id: usize, field: usize| 64 + 32 * id + field;
    let array = |region: usize, pos: usize| 64 + 32 * cap + 4 * cap * region + 4 * pos;
    type Corruption<'a> = Box<dyn Fn(&mut Vec<u8>) + 'a>;
    let cases: Vec<(&str, Corruption)> = vec![
        (
            "a parent above its child",
            Box::new(move |b| put64(b, entry(0, 0), 99)),
        ),
        (
            "a link that is not the position",
            Box::new(move |b| put32(b, entry(0, 28), 1)),
        ),
        (
            "an id array slot naming a free entry",
            Box::new(move |b| put32(b, array(0, 1), 1)),
        ),
        (
            "an id past the entries ever handed out",
            Box::new(move |b| put32(b, array(0, 1), 5)),
        ),
        (
            "a region longer than the entries it holds",
            Box::new(|b| put32(b, 20 + 8, 1)),
        ),
        (
            "an entry in two regions",
            Box::new(move |b| {
                put32(b, array(1, 0), 0);
                put32(b, array(3, 0), 0);
                put32(b, 20 + 12, 1);
                put32(b, 20, 2);
            }),
        ),
        (
            "a live entry in no region",
            Box::new(move |b| put32(b, 20, 1)),
        ),
        ("a free list that ends early", Box::new(|b| put32(b, 52, 2))),
        (
            "a free list that loops",
            Box::new(move |b| put32(b, entry(1, 28), 2)),
        ),
        (
            "a free entry that is still marked live",
            Box::new(move |b| put32(b, entry(1, 20), 4)),
        ),
        (
            "a free list length that is wrong",
            Box::new(|b| put32(b, 52, 0)),
        ),
        (
            "bytes left in an entry never handed out",
            Box::new(move |b| put32(b, entry(5, 4), 1)),
        ),
    ];
    for (name, corrupt) in cases {
        let mut bytes = two_regions();
        corrupt(&mut bytes);
        assert_eq!(audit_of(bytes), Err(E::HeapCorrupt), "{name}");
    }
}

#[test]
fn every_operation_on_a_corrupt_heap_returns_an_error_or_a_value_and_stays_inside_the_slice() {
    let mut bytes = two_regions();
    put32(&mut bytes, 64 + 32 * 6 + 4 * 6 * 3, u32::MAX);
    let length = bytes.len();
    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
    assert_eq!(heap.audit(), Err(E::HeapCorrupt));
    for region in HeapRegion::ALL {
        let _ = heap.peek(region);
        let _ = heap.pop(region);
        let _ = heap.insert(region, 1, 1, owner(1));
        let _ = heap.remove(region, 0, owner(0));
        let _ = heap.move_to_retry(region, 0, owner(0), 1);
    }
    assert_eq!(bytes.len(), length);
}

#[derive(Clone, Debug)]
struct Live {
    id: u32,
    region: usize,
    key: u64,
    tie: u64,
    owner: HeapOwner,
}

#[derive(Clone, Debug)]
enum Op {
    Insert { region: usize, value: u8, seed: u16 },
    Remove { pick: usize },
    RemoveWrongOwner { pick: usize },
    Pop { region: usize },
    Peek { region: usize },
    Retry { pick: usize, value: u8 },
    Reserve { places: u32 },
    Release { places: u32 },
    Grow { extra: u32 },
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (0usize..5, 0u8..6, any::<u16>())
            .prop_map(|(region, value, seed)| Op::Insert { region, value, seed }),
        3 => any::<usize>().prop_map(|pick| Op::Remove { pick }),
        1 => any::<usize>().prop_map(|pick| Op::RemoveWrongOwner { pick }),
        3 => (0usize..5).prop_map(|region| Op::Pop { region }),
        1 => (0usize..5).prop_map(|region| Op::Peek { region }),
        2 => (any::<usize>(), 0u8..6).prop_map(|(pick, value)| Op::Retry { pick, value }),
        1 => (0u32..4).prop_map(|places| Op::Reserve { places }),
        1 => (0u32..4).prop_map(|places| Op::Release { places }),
        1 => (0u32..4).prop_map(|extra| Op::Grow { extra }),
    ]
}

fn model_key(region: usize, value: u64) -> u64 {
    if region == 1 || region == 3 {
        u64::MAX - value
    } else {
        value
    }
}

fn model_root(live: &[Live], region: usize) -> Option<Live> {
    let mut members: Vec<Live> = live
        .iter()
        .filter(|entry| entry.region == region)
        .cloned()
        .collect();
    members.sort_by_key(|entry| (entry.key, entry.tie));
    members.first().cloned()
}

fn as_entry(entry: &Live) -> HeapEntry {
    HeapEntry {
        id: entry.id,
        key: entry.key,
        tie: entry.tie,
        owner: entry.owner,
    }
}

fn run_history(cap: u32, ops: Vec<Op>) -> Result<(), TestCaseError> {
    let mut cap = cap;
    let mut bytes = bytes_for(cap);
    TriggerHeap::init(&mut bytes, cap).unwrap();
    let mut live: Vec<Live> = Vec::new();
    let mut free: Vec<u32> = Vec::new();
    let mut bump: u32 = 0;
    let mut records: u32 = 0;
    for (step, op) in ops.into_iter().enumerate() {
        let step = step as u32;
        if let Op::Grow { extra } = op {
            let new_cap = cap + extra;
            bytes.resize(
                TriggerHeap::byte_len(new_cap).unwrap() + (step as usize % 40),
                0x5A,
            );
            TriggerHeap::grow(&mut bytes, new_cap).unwrap();
            cap = new_cap;
        }
        let mut heap = TriggerHeap::open(&mut bytes).unwrap();
        match op {
            Op::Insert {
                region,
                value,
                seed,
            } => {
                let tie = u64::from(seed) * 1_000 + u64::from(step);
                let who = owner(step);
                let got = heap.insert(HeapRegion::ALL[region], u64::from(value), tie, who);
                if live.len() as u32 >= cap {
                    prop_assert_eq!(got, Err(E::HeapFull));
                } else {
                    let id = free.pop().unwrap_or_else(|| {
                        bump += 1;
                        bump - 1
                    });
                    prop_assert_eq!(got, Ok(id));
                    live.push(Live {
                        id,
                        region,
                        key: model_key(region, u64::from(value)),
                        tie,
                        owner: who,
                    });
                }
            }
            Op::Remove { pick } => {
                if !live.is_empty() {
                    let target = live.remove(pick % live.len());
                    let got = heap.remove(HeapRegion::ALL[target.region], target.id, target.owner);
                    prop_assert_eq!(got, Ok(()));
                    free.push(target.id);
                }
            }
            Op::RemoveWrongOwner { pick } => {
                if !live.is_empty() {
                    let target = &live[pick % live.len()];
                    let wrong = HeapOwner {
                        generation: target.owner.generation.wrapping_add(1),
                        ..target.owner
                    };
                    let wrong_region = HeapRegion::ALL[(target.region + 1) % 5];
                    let before = bytes.clone();
                    let mut heap = TriggerHeap::open(&mut bytes).unwrap();
                    prop_assert_eq!(
                        heap.remove(HeapRegion::ALL[target.region], target.id, wrong),
                        Err(E::HeapCorrupt)
                    );
                    prop_assert_eq!(
                        heap.remove(wrong_region, target.id, target.owner),
                        Err(E::HeapCorrupt)
                    );
                    prop_assert_eq!(&bytes, &before);
                    continue;
                }
            }
            Op::Pop { region } => {
                let expected = model_root(&live, region);
                let got = heap.pop(HeapRegion::ALL[region]);
                prop_assert_eq!(got, Ok(expected.as_ref().map(as_entry)));
                if let Some(root) = expected {
                    live.retain(|entry| entry.id != root.id);
                    free.push(root.id);
                }
            }
            Op::Peek { region } => {
                let expected = model_root(&live, region);
                prop_assert_eq!(
                    heap.peek(HeapRegion::ALL[region]),
                    Ok(expected.as_ref().map(as_entry))
                );
            }
            Op::Retry { pick, value } => {
                if !live.is_empty() {
                    let at = pick % live.len();
                    if live[at].region == 4 {
                        let got = heap.move_to_retry(
                            HeapRegion::Retry,
                            live[at].id,
                            live[at].owner,
                            u64::from(value),
                        );
                        prop_assert_eq!(got, Err(E::InvariantBroken));
                    } else {
                        let got = heap.move_to_retry(
                            HeapRegion::ALL[live[at].region],
                            live[at].id,
                            live[at].owner,
                            u64::from(value),
                        );
                        prop_assert_eq!(got, Ok(()));
                        live[at].region = 4;
                        live[at].key = u64::from(value);
                    }
                }
            }
            Op::Reserve { places } => {
                let got = heap.reserve(places);
                if records + places > cap {
                    prop_assert_eq!(got, Err(E::HeapFull));
                } else {
                    prop_assert_eq!(got, Ok(()));
                    records += places;
                }
            }
            Op::Release { places } => {
                let got = heap.release(places);
                if places > records {
                    prop_assert_eq!(got, Err(E::HeapCorrupt));
                } else {
                    prop_assert_eq!(got, Ok(()));
                    records -= places;
                }
            }
            Op::Grow { .. } => {}
        }
        prop_assert_eq!(heap.audit(), Ok(()));
        prop_assert_eq!(heap.records(), Ok(records));
        prop_assert_eq!(heap.capacity(), cap);
        for region in 0..5 {
            let count = live.iter().filter(|entry| entry.region == region).count();
            prop_assert_eq!(heap.len(HeapRegion::ALL[region]), Ok(count as u32));
            prop_assert_eq!(
                heap.peek(HeapRegion::ALL[region]),
                Ok(model_root(&live, region).as_ref().map(as_entry))
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn the_heap_agrees_with_a_sorted_list_on_random_histories(
        cap in 0u32..=16,
        ops in proptest::collection::vec(op_strategy(), 0..=120),
    ) {
        run_history(cap, ops)?;
    }
}

fn poke_everything(bytes: &mut [u8]) {
    let top = HeapOwner {
        seat: u32::MAX,
        slot: u32::MAX,
        generation: u32::MAX,
    };
    if let Ok(mut heap) = TriggerHeap::open(bytes) {
        let _ = heap.audit();
        let _ = heap.capacity();
        let _ = heap.records();
        let _ = heap.take_tie();
        let _ = heap.reserve(2);
        let _ = heap.release(2);
        for region in HeapRegion::ALL {
            let _ = heap.len(region);
            let _ = heap.is_empty(region);
            let _ = heap.peek(region);
            let _ = heap.insert(region, 5, 5, top);
            let _ = heap.insert(region, u64::MAX, 0, owner(1));
            let _ = heap.remove(region, 0, owner(0));
            let _ = heap.remove(region, u32::MAX, top);
            let _ = heap.move_to_retry(region, 0, owner(0), 3);
            let _ = heap.pop(region);
            let _ = heap.pop(region);
            let _ = heap.audit();
        }
    }
    let _ = TriggerHeap::grow(bytes, 1);
    let _ = TriggerHeap::grow(bytes, 40);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]

    #[test]
    fn arbitrary_bytes_never_panic_or_change_the_common_header(
        mut bytes in proptest::collection::vec(any::<u8>(), 0..700),
    ) {
        let head: Vec<u8> = bytes.iter().take(16).copied().collect();
        let length = bytes.len();
        poke_everything(&mut bytes);
        prop_assert_eq!(bytes.len(), length);
        prop_assert_eq!(&bytes[..head.len()], &head[..]);
    }

    #[test]
    fn arbitrary_contents_under_a_valid_length_never_panic(
        cap in 0u32..12,
        tail in 0usize..52,
        noise in proptest::collection::vec(any::<u8>(), 800),
        counters in proptest::collection::vec(0u32..14, 10),
    ) {
        let length = TriggerHeap::byte_len(cap).unwrap() + tail;
        let mut bytes: Vec<u8> = noise.iter().cycle().take(length).copied().collect();
        put32(&mut bytes, 16, cap);
        for (n, value) in counters.iter().enumerate() {
            put32(&mut bytes, 20 + 4 * n, *value % (cap + 1));
        }
        let head: Vec<u8> = bytes[..16].to_vec();
        poke_everything(&mut bytes);
        prop_assert_eq!(bytes.len(), length);
        prop_assert_eq!(&bytes[..16], &head[..]);
    }
}
