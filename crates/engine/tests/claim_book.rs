//! The claim book: one entry a depositor, what parking a deposit adds to it and what
//! redeeming it takes out, checked on worked cases and against a map model.

use std::collections::BTreeMap;

use noirwire_orderbook_engine::*;
use proptest::prelude::*;

fn who(n: u8) -> [u8; 32] {
    [n; 32]
}

fn empty_book(entries: usize) -> Vec<u8> {
    vec![0u8; claim_book_len(entries)]
}

fn add(bytes: &mut [u8], depositor: u8, amount: u64) -> Result<(), ClaimBookRefusal> {
    ClaimBook::open(bytes)?
        .prepare_add(who(depositor), amount)?
        .apply();
    Ok(())
}

fn take(bytes: &mut [u8], depositor: u8) -> Result<u64, ClaimBookRefusal> {
    let mut book = ClaimBook::open(bytes)?;
    let plan = book.prepare_take(who(depositor))?;
    let amount = plan.amount();
    plan.apply();
    Ok(amount)
}

fn count(bytes: &[u8]) -> usize {
    ClaimBook::open(bytes).unwrap().count()
}

fn held(bytes: &[u8], depositor: u8) -> u64 {
    ClaimBook::open(bytes).unwrap().held(who(depositor))
}

fn row(bytes: &[u8], at: usize) -> &[u8] {
    &bytes[24 + 48 * at..24 + 48 * (at + 1)]
}

fn entry(depositor: u8, amount: u64, records: u64) -> Vec<u8> {
    let mut out = who(depositor).to_vec();
    out.extend_from_slice(&amount.to_le_bytes());
    out.extend_from_slice(&records.to_le_bytes());
    out
}

fn refused_unchanged<T: std::fmt::Debug + PartialEq>(
    bytes: &mut [u8],
    call: impl FnOnce(&mut [u8]) -> Result<T, ClaimBookRefusal>,
    refusal: ClaimBookRefusal,
) {
    let before = bytes.to_vec();
    assert_eq!(call(bytes), Err(refusal));
    assert_eq!(bytes, before);
}

#[test]
fn the_book_grows_from_its_first_size_to_its_largest_in_whole_entries() {
    assert_eq!(claim_book_len(CLAIM_CREATE_ENTRIES), 10_200);
    assert_eq!(CLAIM_GROW_ENTRIES * CLAIM_ENTRY_LEN, 10_224);
    assert_eq!(claim_book_len(CLAIM_BOOK_MAX_ENTRIES), 393_240);
    assert_eq!(
        CLAIM_CREATE_ENTRIES + 37 * CLAIM_GROW_ENTRIES + 99,
        CLAIM_BOOK_MAX_ENTRIES
    );
    let book = empty_book(CLAIM_CREATE_ENTRIES);
    let opened = ClaimBook::open(&book[..]).unwrap();
    assert_eq!(
        (opened.count(), opened.capacity()),
        (0, CLAIM_CREATE_ENTRIES)
    );
}

#[test]
fn a_depositor_holds_one_entry_and_each_record_adds_to_it() {
    let mut book = empty_book(4);
    add(&mut book, 1, 10).unwrap();
    add(&mut book, 2, 20).unwrap();
    add(&mut book, 1, 5).unwrap();
    assert_eq!(count(&book), 2);
    assert_eq!(row(&book, 0), entry(1, 15, 2));
    assert_eq!(row(&book, 1), entry(2, 20, 1));
    assert_eq!(held(&book, 3), 0);

    book[24 + 40..24 + 48].copy_from_slice(&u64::MAX.to_le_bytes());
    add(&mut book, 1, 1).unwrap();
    assert_eq!(row(&book, 0), entry(1, 16, 0));
}

#[test]
fn taking_a_middle_entry_moves_the_last_into_its_place_and_zeroes_the_vacated_row() {
    let mut book = empty_book(4);
    for n in 1..=3 {
        add(&mut book, n, u64::from(n) * 10).unwrap();
    }
    assert_eq!(take(&mut book, 1), Ok(10));
    assert_eq!(count(&book), 2);
    assert_eq!(row(&book, 0), entry(3, 30, 1));
    assert_eq!(row(&book, 1), entry(2, 20, 1));
    assert_eq!(row(&book, 2), [0u8; 48]);
    refused_unchanged(&mut book, |b| take(b, 1), ClaimBookRefusal::Empty);
}

#[test]
fn taking_the_last_entry_zeroes_it_and_moves_nothing() {
    let mut book = empty_book(4);
    add(&mut book, 1, 10).unwrap();
    add(&mut book, 2, 20).unwrap();
    assert_eq!(take(&mut book, 2), Ok(20));
    assert_eq!(count(&book), 1);
    assert_eq!(row(&book, 0), entry(1, 10, 1));
    assert_eq!(row(&book, 1), [0u8; 48]);
}

#[test]
fn a_full_book_refuses_a_new_depositor_writing_nothing_and_still_adds_to_one_it_holds() {
    let mut book = empty_book(2);
    add(&mut book, 1, 10).unwrap();
    add(&mut book, 2, 20).unwrap();
    refused_unchanged(&mut book, |b| add(b, 3, 1), ClaimBookRefusal::Full);
    add(&mut book, 2, 1).unwrap();
    assert_eq!(held(&book, 2), 21);

    book.resize(claim_book_len(3), 0);
    add(&mut book, 3, 1).unwrap();
    assert_eq!(count(&book), 3);
}

#[test]
fn an_amount_that_would_overflow_is_refused_writing_nothing() {
    let mut book = empty_book(2);
    add(&mut book, 1, u64::MAX).unwrap();
    refused_unchanged(&mut book, |b| add(b, 1, 1), ClaimBookRefusal::Overflow);
}

#[test]
fn nothing_is_added_for_no_amount_or_for_the_all_zero_key() {
    let mut book = empty_book(2);
    refused_unchanged(&mut book, |b| add(b, 1, 0), ClaimBookRefusal::Corrupt);
    refused_unchanged(&mut book, |b| add(b, 0, 1), ClaimBookRefusal::Corrupt);
}

#[test]
fn a_book_whose_length_count_or_reserved_bytes_contradict_it_is_corrupt() {
    let mut over_count = empty_book(2);
    over_count[16..20].copy_from_slice(&3u32.to_le_bytes());
    let mut reserved = empty_book(2);
    reserved[20] = 1;
    for mut book in [
        vec![0u8; 0],
        vec![0u8; 23],
        vec![0u8; claim_book_len(2) + 1],
        empty_book(CLAIM_BOOK_MAX_ENTRIES + 1),
        over_count,
        reserved,
    ] {
        refused_unchanged(&mut book, |b| add(b, 1, 1), ClaimBookRefusal::Corrupt);
    }
}

#[test]
fn a_dead_last_row_is_corrupt_before_any_move() {
    let mut sound = empty_book(3);
    add(&mut sound, 1, 10).unwrap();
    add(&mut sound, 2, 20).unwrap();

    let mut no_amount = sound.clone();
    no_amount[24 + 48 + 32..24 + 48 + 40].fill(0);
    refused_unchanged(&mut no_amount, |b| take(b, 1), ClaimBookRefusal::Corrupt);
    refused_unchanged(&mut no_amount, |b| take(b, 2), ClaimBookRefusal::Corrupt);
    refused_unchanged(&mut no_amount, |b| add(b, 2, 1), ClaimBookRefusal::Corrupt);

    let mut no_depositor = sound.clone();
    no_depositor[24 + 48..24 + 48 + 32].fill(0);
    refused_unchanged(&mut no_depositor, |b| take(b, 1), ClaimBookRefusal::Corrupt);

    let mut dirty_vacant = sound;
    dirty_vacant[24 + 96 + 47] = 1;
    refused_unchanged(
        &mut dirty_vacant,
        |b| add(b, 3, 1),
        ClaimBookRefusal::Corrupt,
    );
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Add { depositor: u8, amount: u64 },
    Take { depositor: u8 },
}

fn op() -> impl Strategy<Value = Op> {
    let amount = prop_oneof![1..1_000u64, (u64::MAX - 1_000)..=u64::MAX];
    prop_oneof![
        3 => (1..=8u8, amount).prop_map(|(depositor, amount)| Op::Add { depositor, amount }),
        2 => (1..=8u8).prop_map(|depositor| Op::Take { depositor }),
    ]
}

proptest! {
    #[test]
    fn the_book_holds_each_depositor_once_and_what_was_added_less_what_was_taken(
        capacity in 0..=6usize,
        ops in prop::collection::vec(op(), 0..200),
    ) {
        let mut book = empty_book(capacity);
        let mut model = BTreeMap::<u8, (u64, u64)>::new();
        for op in ops {
            let before = book.clone();
            let refused = match op {
                Op::Add { depositor, amount } => {
                    let expected = match model.get(&depositor) {
                        Some((held, records)) => held
                            .checked_add(amount)
                            .map(|sum| (sum, records + 1))
                            .ok_or(ClaimBookRefusal::Overflow),
                        None if model.len() < capacity => Ok((amount, 1)),
                        None => Err(ClaimBookRefusal::Full),
                    };
                    prop_assert_eq!(add(&mut book, depositor, amount), expected.map(|_| ()));
                    if let Ok(entry) = expected {
                        model.insert(depositor, entry);
                    }
                    expected.is_err()
                }
                Op::Take { depositor } => {
                    let expected = model
                        .remove(&depositor)
                        .map(|(held, _)| held)
                        .ok_or(ClaimBookRefusal::Empty);
                    prop_assert_eq!(take(&mut book, depositor), expected);
                    expected.is_err()
                }
            };
            if refused {
                prop_assert_eq!(&book, &before);
            }
            prop_assert_eq!(count(&book), model.len());
            let mut rows: Vec<&[u8]> = (0..model.len()).map(|at| row(&book, at)).collect();
            rows.sort_unstable();
            let expected: Vec<Vec<u8>> = model
                .iter()
                .map(|(&depositor, &(held, records))| entry(depositor, held, records))
                .collect();
            prop_assert_eq!(rows, expected);
            prop_assert!(book[24 + 48 * model.len()..].iter().all(|&byte| byte == 0));
        }
    }
}
