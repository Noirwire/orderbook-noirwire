//! The deposit inbox: every rule and refusal of the base-chain ring and the rollup cursor,
//! the worked vectors of `docs/next-layout/03-deposits.md`, and a plain-struct model run
//! against both machines on random interleavings that include replays, out-of-range
//! calls, stale reads and an admin who marks records without regard to the rollup. The
//! model checks after every step that no record is both credited in the rollup and
//! refunded, and at the end that every record was either swept to custody or refunded.

use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::strategy::ValueTree;

const UNIT: u64 = 1_000_000;
const MIN_SEAT: u64 = 5 * UNIT;
const BALANCE_CAP: u64 = 1 << 62;

fn who(n: u8) -> [u8; 32] {
    [n; 32]
}

fn fresh_inbox() -> Vec<u8> {
    let mut bytes = vec![0u8; INBOX_LEN];
    let mut inbox = Inbox::init(&mut bytes, UNIT).unwrap();
    inbox.configure(true, UNIT).unwrap();
    bytes
}

fn open(bytes: &mut [u8]) -> Inbox<'_> {
    Inbox::open(bytes).unwrap()
}

fn view(bytes: &[u8]) -> InboxView<'_> {
    InboxView::new(bytes).unwrap()
}

fn deposit(bytes: &mut [u8], depositor: u8, amount: u64, time: i64) -> Result<u64, InboxRefusal> {
    open(bytes).deposit(who(depositor), amount, time)
}

fn pack(values: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; values.len().div_ceil(4)];
    for (index, value) in values.iter().enumerate() {
        out[index / 4] |= value << (2 * (index % 4));
    }
    out
}

fn fill(bytes: &mut [u8], count: u64, amount: u64, time: i64) {
    for n in 0..count {
        deposit(bytes, (n % 200) as u8, amount, time).unwrap();
    }
}

fn ack_all(bytes: &mut [u8], to: u64, value: u8) -> u64 {
    let from = view(bytes).credit_ack();
    open(bytes)
        .acknowledge(to, &pack(&vec![value; (to - from) as usize]))
        .unwrap()
}

fn vault_of(bytes: &[u8]) -> u64 {
    let v = view(bytes);
    v.deposited_total() - v.refunded_total() - v.swept_total()
}

fn ctx(now: i64, booked: u64, cap: u64) -> CreditContext {
    CreditContext {
        now,
        booked,
        cap,
        min_seat_deposit: MIN_SEAT,
    }
}

fn open_cursor() -> Cursor {
    let mut cursor = Cursor::new();
    cursor.set_mode(1).unwrap();
    cursor
}

fn seated(_: &InboxRecord, _: &[CreditStep]) -> Result<SeatLookup, InboxRefusal> {
    Ok(SeatLookup::Seated)
}

fn kinds(batch: &CreditBatch) -> Vec<(u64, Decision)> {
    batch.steps().iter().map(|s| (s.seq, s.decision)).collect()
}

fn unchanged<T>(
    bytes: &[u8],
    call: impl FnOnce(&mut Vec<u8>) -> Result<T, InboxRefusal>,
) -> InboxRefusal {
    let mut copy = bytes.to_vec();
    let refusal = call(&mut copy).err().expect("the call must be refused");
    assert_eq!(copy, bytes, "a refused call changed bytes");
    refusal
}

#[test]
fn the_inbox_and_cursor_sizes_are_fixed() {
    assert_eq!(INBOX_LEN, 224 + 128 * INBOX_RECORD_LEN);
    assert_eq!(INBOX_RECORD_LEN, 48);
    assert_eq!(INBOX_CAPACITY, 128);
    assert_eq!(CURSOR_LEN, 16 + 24 + 8 + 8 + 32);
    assert_eq!((FINAL_SECONDS, MAX_CREDITS_PER_CALL), (60, 8));
}

#[test]
fn a_new_inbox_is_closed_with_the_first_sequence_number_one() {
    let mut bytes = vec![0u8; INBOX_LEN];
    Inbox::init(&mut bytes, UNIT).unwrap();
    let v = view(&bytes);
    assert_eq!(
        (v.next_seq(), v.credit_ack(), v.released(), v.swept_seq()),
        (1, 0, 0, 0)
    );
    assert!(!v.is_open());
    assert_eq!(v.min_deposit(), UNIT);
    assert_eq!(&bytes[88..92], &128u32.to_le_bytes());
    assert_eq!(
        Inbox::init(&mut bytes, UNIT).err(),
        Some(InboxRefusal::Corrupt),
        "an inbox that exists is not started again"
    );
    assert_eq!(
        Inbox::init(&mut vec![0u8; INBOX_LEN], 0).err(),
        Some(InboxRefusal::Corrupt)
    );
}

#[test]
fn bytes_that_contradict_each_other_are_not_an_inbox() {
    let good = fresh_inbox();
    let mut short = good[..INBOX_LEN - 1].to_vec();
    assert!(Inbox::open(&mut short).is_err());
    let corrupt = |at: usize, value: u64| {
        let mut bytes = good.clone();
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        InboxView::new(&bytes).err()
    };
    assert_eq!(corrupt(16, 0), Some(InboxRefusal::Corrupt));
    assert_eq!(
        corrupt(40, 1),
        Some(InboxRefusal::Corrupt),
        "released past what was decided"
    );
    assert_eq!(
        corrupt(16, 200),
        Some(InboxRefusal::Corrupt),
        "more records than slots"
    );
    let mut flags = good.clone();
    flags[92] = 2;
    assert_eq!(InboxView::new(&flags).err(), Some(InboxRefusal::Corrupt));
    let mut capacity = good;
    capacity[88] = 64;
    assert_eq!(InboxView::new(&capacity).err(), Some(InboxRefusal::Corrupt));
}

#[test]
fn a_deposit_writes_its_record_and_state_where_the_layout_says() {
    let mut bytes = fresh_inbox();
    assert_eq!(deposit(&mut bytes, 7, 3 * UNIT, 1_234).unwrap(), 1);
    assert_eq!(&bytes[224..256], &[7u8; 32]);
    assert_eq!(&bytes[256..264], &(3 * UNIT).to_le_bytes());
    assert_eq!(&bytes[264..272], &1_234i64.to_le_bytes());
    assert_eq!(&bytes[16..24], &2u64.to_le_bytes());
    assert_eq!(&bytes[48..56], &(3 * UNIT).to_le_bytes());
    assert_eq!(bytes[192], 0);
    let record = view(&bytes).record(1).unwrap();
    assert_eq!(
        record,
        InboxRecord {
            depositor: who(7),
            amount: 3 * UNIT,
            time: 1_234
        }
    );
    assert_eq!(view(&bytes).state(1), Some(0));
    assert_eq!(view(&bytes).record(2), None);
    assert_eq!(view(&bytes).record(0), None);
}

#[test]
fn a_deposit_is_refused_closed_then_small_then_full() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(false, UNIT).unwrap();
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, 1, 0)),
        InboxRefusal::Closed,
        "closed is tested before the amount"
    );
    open(&mut bytes).configure(true, UNIT).unwrap();
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, UNIT - 1, 0)),
        InboxRefusal::DepositTooSmall
    );
    deposit(&mut bytes, 1, UNIT, 0).unwrap();
    fill(&mut bytes, 127, UNIT, 0);
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, UNIT - 1, 0)),
        InboxRefusal::DepositTooSmall,
        "the amount is tested before the ring"
    );
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, UNIT, 0)),
        InboxRefusal::Full
    );
}

#[test]
fn configure_refuses_a_zero_minimum_and_touches_no_record() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, UNIT, 5).unwrap();
    let before = bytes.clone();
    assert_eq!(
        open(&mut bytes).configure(true, 0),
        Err(InboxRefusal::DepositTooSmall)
    );
    assert_eq!(bytes, before);
    open(&mut bytes).configure(false, 9).unwrap();
    assert!(!view(&bytes).is_open());
    assert_eq!(view(&bytes).min_deposit(), 9);
    assert_eq!(&bytes[224..], &before[224..]);
    assert_eq!(view(&bytes).deposited_total(), UNIT);
}

#[test]
fn state_positions_follow_the_packing_vector() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 128, UNIT, 0);
    let mut values = vec![STATE_CREDITED; 128];
    values[3] = STATE_REFUNDABLE;
    values[4] = STATE_REFUNDABLE;
    values[127] = STATE_REFUNDABLE;
    open(&mut bytes).acknowledge(128, &pack(&values)).unwrap();
    assert_eq!(bytes[192], 0b10_01_01_01);
    assert_eq!(bytes[192] >> 6, 2, "seq 4 sits at byte 0 shift 6");
    assert_eq!(bytes[193] & 3, 2, "seq 5 sits at byte 1 shift 0");
    assert_eq!(bytes[192 + 31] >> 6, 2, "seq 128 sits at byte 31 shift 6");
    assert_eq!(bytes[192 + 31] & 0b0011_1111, 0b01_01_01);
}

const STATE_CREDITED: u8 = 1;
const STATE_REFUNDABLE: u8 = 2;

#[test]
fn the_worked_ring_vectors() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    assert_eq!(view(&bytes).next_seq(), 129);
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, UNIT, 0)),
        InboxRefusal::Full,
        "released 0, next_seq 129"
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).sweep(128)),
        InboxRefusal::SweepRange,
        "credit_ack 0 and upto 128"
    );
    let mut values = vec![STATE_CREDITED; 128];
    values[1] = STATE_REFUNDABLE;
    open(&mut bytes).acknowledge(128, &pack(&values)).unwrap();
    open(&mut bytes).sweep(128).unwrap();
    let v = view(&bytes);
    assert_eq!((v.released(), v.swept_seq(), v.credit_ack()), (1, 128, 128));
    assert_eq!(
        deposit(&mut bytes, 9, 10, 0).unwrap(),
        129,
        "seq 129 replaces seq 1"
    );
    assert_eq!(view(&bytes).record(1), None);
    assert_eq!(view(&bytes).record(129).unwrap().depositor, who(9));
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, 10, 0)),
        InboxRefusal::Full,
        "released 1, next_seq 130, because seq 2 is refundable and unpaid"
    );
    open(&mut bytes).refund(2).unwrap();
    assert_eq!(view(&bytes).released(), 128);
    assert_eq!(deposit(&mut bytes, 9, 10, 0).unwrap(), 130);
}

#[test]
fn disposition_and_sweep_vector() {
    let mut bytes = fresh_inbox();
    for (n, amount) in [10, 20, 30, 40, 50].into_iter().enumerate() {
        deposit(&mut bytes, n as u8 + 1, amount * UNIT, 0).unwrap();
    }
    let packed = pack(&[1, 2, 1, 1, 2]);
    assert_eq!(packed, vec![0x59, 0x02]);
    assert_eq!(open(&mut bytes).acknowledge(5, &packed).unwrap(), 80 * UNIT);
    assert_eq!(vault_of(&bytes), 150 * UNIT);
    assert_eq!(open(&mut bytes).sweep(5).unwrap(), 80 * UNIT);
    assert_eq!(vault_of(&bytes), 70 * UNIT);
    assert_eq!(
        view(&bytes).released(),
        1,
        "seq 2 is refundable, not yet refunded"
    );
    let paid = open(&mut bytes).refund(2).unwrap();
    assert_eq!((paid.depositor, paid.amount), (who(2), 20 * UNIT));
    assert_eq!(view(&bytes).released(), 4);
    let paid = open(&mut bytes).refund(5).unwrap();
    assert_eq!((paid.depositor, paid.amount), (who(5), 50 * UNIT));
    assert_eq!(view(&bytes).released(), 5);
    assert_eq!(vault_of(&bytes), 0);
}

#[test]
fn a_deposit_after_a_full_ring_of_refunds_is_paid_once() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    ack_all(&mut bytes, 128, 2);
    for seq in 1..=128 {
        open(&mut bytes).refund(seq).unwrap();
    }
    let v = view(&bytes);
    assert_eq!((v.released(), v.swept_seq()), (128, 128));
    assert_eq!(deposit(&mut bytes, 9, 10, 0).unwrap(), 129);
    ack_all(&mut bytes, 129, 1);
    assert_eq!(
        open(&mut bytes).sweep(129).unwrap(),
        10,
        "one record, paid once"
    );
    assert_eq!(view(&bytes).swept_total(), 10);
}

#[test]
fn a_blocked_ring_waits_for_the_oldest_refund() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 128, UNIT, 0);
    let mut values = vec![STATE_CREDITED; 128];
    values[0] = STATE_REFUNDABLE;
    open(&mut bytes).acknowledge(128, &pack(&values)).unwrap();
    open(&mut bytes).sweep(128).unwrap();
    assert_eq!(view(&bytes).released(), 0);
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, UNIT, 0)),
        InboxRefusal::Full
    );
    open(&mut bytes).refund(1).unwrap();
    assert_eq!(view(&bytes).released(), 128);
    deposit(&mut bytes, 1, UNIT, 0).unwrap();
}

#[test]
fn acknowledge_refuses_each_bad_range() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 4, UNIT, 0);
    let ok = pack(&[1, 1]);
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(0, &[])),
        InboxRefusal::AckRange
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(5, &ok)),
        InboxRefusal::AckRange
    );
    open(&mut bytes).acknowledge(2, &ok).unwrap();
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(2, &ok)),
        InboxRefusal::AckRange,
        "a repeat of an earlier range"
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(1, &pack(&[1]))),
        InboxRefusal::AckRange
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(5, &ok)),
        InboxRefusal::AckRange
    );
    open(&mut bytes).acknowledge(3, &pack(&[2])).unwrap();
    assert_eq!(view(&bytes).credit_ack(), 3);
}

#[test]
fn acknowledge_refuses_each_bad_disposition_shape() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 5, UNIT, 0);
    let bad = |bytes: &[u8], data: &[u8]| unchanged(bytes, |b| open(b).acknowledge(5, data));
    assert_eq!(
        bad(&bytes, &[0x59]),
        InboxRefusal::DispositionInvalid,
        "too short"
    );
    assert_eq!(
        bad(&bytes, &[0x59, 0x02, 0x00]),
        InboxRefusal::DispositionInvalid,
        "too long"
    );
    assert_eq!(
        bad(&bytes, &[0x59, 0x0a]),
        InboxRefusal::DispositionInvalid,
        "padding set"
    );
    assert_eq!(
        bad(&bytes, &[0x59, 0x00]),
        InboxRefusal::DispositionInvalid,
        "pair 0"
    );
    assert_eq!(
        bad(&bytes, &[0x59, 0x03]),
        InboxRefusal::DispositionInvalid,
        "pair 3"
    );
    assert_eq!(
        bad(&bytes, &[0x39, 0x02]),
        InboxRefusal::DispositionInvalid,
        "pair 3 inside"
    );
    assert_eq!(
        bad(&bytes, &[0x58, 0x02]),
        InboxRefusal::DispositionInvalid,
        "pair 0 inside"
    );
    assert_eq!(bad(&bytes, &[]), InboxRefusal::DispositionInvalid);
    open(&mut bytes).acknowledge(5, &[0x59, 0x02]).unwrap();
}

#[test]
fn a_full_range_acknowledges_one_hundred_twenty_eight_records() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 128, UNIT, 0);
    assert_eq!(
        unchanged(&bytes, |b| open(b).acknowledge(128, &[0x55; 31])),
        InboxRefusal::DispositionInvalid
    );
    assert_eq!(ack_all(&mut bytes, 128, 1), 128 * UNIT);
    assert!(bytes[192..224].iter().all(|b| *b == 0x55));
}

#[test]
fn sweep_pays_credited_records_only_and_cannot_repeat() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 6, UNIT, 0);
    open(&mut bytes)
        .acknowledge(4, &pack(&[1, 2, 1, 2]))
        .unwrap();
    assert_eq!(
        unchanged(&bytes, |b| open(b).sweep(0)),
        InboxRefusal::SweepRange
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).sweep(5)),
        InboxRefusal::SweepRange
    );
    assert_eq!(open(&mut bytes).sweep(2).unwrap(), UNIT);
    assert_eq!(
        unchanged(&bytes, |b| open(b).sweep(2)),
        InboxRefusal::SweepRange
    );
    assert_eq!(
        unchanged(&bytes, |b| open(b).sweep(1)),
        InboxRefusal::SweepRange
    );
    assert_eq!(open(&mut bytes).sweep(4).unwrap(), UNIT);
    assert_eq!(view(&bytes).swept_total(), 2 * UNIT);
    assert_eq!(view(&bytes).swept_seq(), 4);
}

#[test]
fn sweeping_only_parked_records_pays_nothing_and_still_moves_the_pointer() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 2, UNIT, 0);
    ack_all(&mut bytes, 2, 2);
    assert_eq!(open(&mut bytes).sweep(2).unwrap(), 0);
    assert_eq!((view(&bytes).swept_seq(), view(&bytes).released()), (2, 0));
    open(&mut bytes).refund(1).unwrap();
    open(&mut bytes).refund(2).unwrap();
    assert_eq!(view(&bytes).released(), 2);
}

#[test]
fn refund_pays_the_recorded_depositor_once() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 4, UNIT, 0);
    open(&mut bytes).acknowledge(3, &pack(&[1, 2, 2])).unwrap();
    for seq in [0, 1, 4, 5, 1_000] {
        assert_eq!(
            unchanged(&bytes, |b| open(b).refund(seq)),
            InboxRefusal::RefundNotDue
        );
    }
    let paid = open(&mut bytes).refund(2).unwrap();
    assert_eq!((paid.depositor, paid.amount), (who(1), UNIT));
    assert_eq!(
        unchanged(&bytes, |b| open(b).refund(2)),
        InboxRefusal::RefundNotDue
    );
    assert_eq!(view(&bytes).refunded_total(), UNIT);
    assert_eq!(view(&bytes).state(2), Some(3));
}

#[test]
fn the_window_ends_where_the_ring_lap_ends() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    ack_all(&mut bytes, 128, 1);
    open(&mut bytes).sweep(128).unwrap();
    for _ in 0..3 {
        deposit(&mut bytes, 1, 10, 0).unwrap();
    }
    let v = view(&bytes);
    assert_eq!((v.next_seq(), v.window_start()), (132, 4));
    assert_eq!(v.record(3), None);
    assert!(v.record(4).is_some());
    assert_eq!(v.state(131), Some(0));
    assert_eq!(v.state(132), None);
}

#[test]
fn counters_that_would_overflow_refuse_the_deposit() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    deposit(&mut bytes, 1, u64::MAX, 0).unwrap();
    assert_eq!(
        unchanged(&bytes, |b| deposit(b, 1, 1, 0)),
        InboxRefusal::Overflow
    );
}

#[test]
fn a_new_cursor_is_closed_and_decides_from_one() {
    let cursor = Cursor::new();
    assert_eq!(
        (
            cursor.next_seq(),
            cursor.mode(),
            cursor.credited_total(),
            cursor.unswept()
        ),
        (1, 0, 0, 0)
    );
    assert_eq!(cursor.disposition(1), 0);
}

#[test]
fn the_cursor_codec_round_trips_and_leaves_the_header_alone() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 3, 10 * UNIT, 0);
    ack_all(&mut bytes, 3, 1);
    let mut cursor = open_cursor();
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 3, seated)
        .unwrap();
    let mut raw = [0xEEu8; CURSOR_LEN];
    cursor.write(&mut raw).unwrap();
    assert_eq!(&raw[..16], &[0xEE; 16]);
    assert_eq!(&raw[16..24], &4u64.to_le_bytes());
    assert_eq!(&raw[24..32], &(30 * UNIT).to_le_bytes());
    assert_eq!(raw[48], 1);
    assert_eq!(&raw[49..56], &[0; 7]);
    assert_eq!(raw[56], 0b01_01_01);
    assert_eq!(Cursor::read(&raw).unwrap(), cursor);
}

#[test]
fn a_cursor_with_contradicting_bytes_is_not_read() {
    let mut raw = [0u8; CURSOR_LEN];
    open_cursor().write(&mut raw).unwrap();
    assert!(Cursor::read(&raw).is_ok());
    assert_eq!(Cursor::read(&raw[..87]).err(), Some(InboxRefusal::Corrupt));
    let mutate = |at: usize, value: u8| {
        let mut copy = raw;
        copy[at] = value;
        Cursor::read(&copy).err()
    };
    assert_eq!(mutate(48, 2), Some(InboxRefusal::ModeInvalid));
    assert_eq!(mutate(50, 1), Some(InboxRefusal::Corrupt), "reserved bytes");
    assert_eq!(
        mutate(56, 0b11),
        None,
        "disposition 3 reads, though no call writes it"
    );
    assert_eq!(
        mutate(16, 0),
        Some(InboxRefusal::Corrupt),
        "sequence numbers start at 1"
    );
    let mut acked_past_credited = raw;
    acked_past_credited[32] = 1;
    assert_eq!(
        Cursor::read(&acked_past_credited).err(),
        Some(InboxRefusal::Corrupt)
    );
}

#[test]
fn the_mode_is_zero_or_one_and_two_is_refused() {
    let mut cursor = Cursor::new();
    assert_eq!(cursor.set_mode(2), Err(InboxRefusal::ModeInvalid));
    assert_eq!(cursor.set_mode(255), Err(InboxRefusal::ModeInvalid));
    cursor.set_mode(1).unwrap();
    assert_eq!(cursor.mode(), 1);
    cursor.set_mode(0).unwrap();
    assert_eq!(cursor.mode(), 0);
}

#[test]
fn credit_refuses_a_closed_cursor_and_a_bad_call_size() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 2, UNIT, 0);
    let mut closed = Cursor::new();
    assert_eq!(
        closed.credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated),
        Err(InboxRefusal::ModeInvalid)
    );
    let mut cursor = open_cursor();
    for count in [0, 9, 100] {
        assert_eq!(
            cursor.credit(&view(&bytes), ctx(100, 0, u64::MAX), count, seated),
            Err(InboxRefusal::CallSize)
        );
    }
    assert_eq!(cursor, open_cursor());
}

#[test]
fn a_record_is_final_sixty_seconds_after_its_time() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 1_000).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = open_cursor();
    let early = cursor
        .credit(&view(&bytes), ctx(1_059, 0, u64::MAX), 8, seated)
        .unwrap();
    assert!(early.steps().is_empty());
    assert_eq!(cursor.next_seq(), 1);
    let on_time = cursor
        .credit(&view(&bytes), ctx(1_060, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(
        kinds(&on_time),
        vec![(1, Decision::Credit { takes_seat: false })]
    );
    assert_eq!(on_time.booked, 10 * UNIT);
}

#[test]
fn a_call_stops_at_the_first_record_that_is_not_final() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, UNIT, 0).unwrap();
    deposit(&mut bytes, 1, UNIT, 500).unwrap();
    deposit(&mut bytes, 1, UNIT, 0).unwrap();
    ack_all(&mut bytes, 3, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(
        batch.steps().len(),
        1,
        "record 3 is old enough but waits behind record 2"
    );
    assert_eq!(cursor.next_seq(), 2);
}

#[test]
fn a_call_decides_at_most_the_records_it_names_and_at_most_eight() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 20, UNIT, 0);
    ack_all(&mut bytes, 20, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 3, seated)
        .unwrap();
    assert_eq!(batch.steps().len(), 3);
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(batch.steps().len(), 8);
    assert_eq!(cursor.next_seq(), 12);
    assert_eq!(batch.steps().first().map(|s| s.seq), Some(4));
}

#[test]
fn an_empty_or_stale_read_succeeds_and_writes_nothing() {
    let mut bytes = fresh_inbox();
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert!(batch.steps().is_empty());
    assert_eq!(cursor, open_cursor());
    fill(&mut bytes, 2, UNIT, 0);
    ack_all(&mut bytes, 2, 1);
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    let before = cursor;
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert!(batch.steps().is_empty());
    assert_eq!(cursor, before);
}

/// The one decision a call made on a single record: a step, or the reason it waits.
fn outcome(batch: &CreditBatch) -> Decision {
    match (batch.steps(), batch.stalled) {
        ([step], None) => step.decision,
        ([], Some(reason)) => Decision::Park(reason),
        other => panic!("one record, decided or waiting: {other:?}"),
    }
}

#[test]
fn a_record_bound_for_credit_with_no_view_waits_and_is_credited_once_one_exists() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 2, 10 * UNIT, 0);
    ack_all(&mut bytes, 2, 1);
    let mut cursor = open_cursor();
    let no_view = |record: &InboxRecord, _: &[CreditStep]| {
        Ok(if record.depositor == who(0) {
            SeatLookup::Unusable
        } else {
            SeatLookup::Seated
        })
    };
    let waiting = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, no_view)
        .unwrap();
    assert!(waiting.steps().is_empty(), "record 2 waits behind record 1");
    assert_eq!(waiting.stalled, Some(ParkReason::NoView));
    assert_eq!(
        (cursor.next_seq(), cursor.credited_total(), waiting.booked),
        (1, 0, 0)
    );
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(
        kinds(&batch),
        vec![
            (1, Decision::Credit { takes_seat: false }),
            (2, Decision::Credit { takes_seat: false })
        ]
    );
    assert_eq!((cursor.disposition(1), cursor.disposition(2)), (1, 1));
    assert_eq!(cursor.credited_total(), 20 * UNIT);
    assert_eq!(batch.stalled, None);
}

#[test]
fn a_refundable_record_is_passed_without_a_lookup_and_credits_nothing() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 3, 10 * UNIT, 0);
    open(&mut bytes).acknowledge(3, &pack(&[1, 2, 1])).unwrap();
    open(&mut bytes).refund(2).unwrap();
    let mut cursor = open_cursor();
    let mut looked_up = Vec::new();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 3, |record, _| {
            looked_up.push(record.depositor);
            Ok(SeatLookup::Seated)
        })
        .unwrap();
    assert_eq!(
        kinds(&batch),
        vec![
            (1, Decision::Credit { takes_seat: false }),
            (2, Decision::Park(ParkReason::Refundable)),
            (3, Decision::Credit { takes_seat: false })
        ]
    );
    assert_eq!(looked_up, vec![who(0), who(2)]);
    assert_eq!(cursor.disposition(2), 2);
    assert_eq!(
        (cursor.credited_total(), batch.booked),
        (20 * UNIT, 20 * UNIT)
    );
}

#[test]
fn the_cap_vector_credits_to_the_cap_and_waits_past_it() {
    for (amount, expected) in [
        (10, Decision::Credit { takes_seat: false }),
        (11, Decision::Park(ParkReason::Cap)),
    ] {
        let mut single = fresh_inbox();
        open(&mut single).configure(true, 1).unwrap();
        deposit(&mut single, 1, amount, 0).unwrap();
        ack_all(&mut single, 1, 1);
        let mut cursor = open_cursor();
        let batch = cursor
            .credit(&view(&single), ctx(100, 990, 1_000), 1, seated)
            .unwrap();
        assert_eq!(outcome(&batch), expected);
    }
}

#[test]
fn the_balance_cap_holds_a_record_even_with_a_huge_meter_cap() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 2 * UNIT, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(
            &view(&bytes),
            ctx(100, BALANCE_CAP - UNIT, u64::MAX),
            1,
            seated,
        )
        .unwrap();
    assert_eq!(outcome(&batch), Decision::Park(ParkReason::Cap));
    assert_eq!(cursor.next_seq(), 1, "it waits");
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(outcome(&batch), Decision::Credit { takes_seat: false });
}

#[test]
fn a_sum_that_overflows_u64_waits_and_never_wraps() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 2 * UNIT, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, u64::MAX, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(outcome(&batch), Decision::Park(ParkReason::Cap));
}

#[test]
fn the_seat_vector_takes_a_seat_only_at_the_minimum_and_with_room() {
    let cases = [
        (MIN_SEAT - 1, true, Decision::Park(ParkReason::SeatTooSmall)),
        (MIN_SEAT, true, Decision::Credit { takes_seat: true }),
        (MIN_SEAT, false, Decision::Park(ParkReason::NoSeat)),
        (
            MIN_SEAT - 1,
            false,
            Decision::Park(ParkReason::SeatTooSmall),
        ),
    ];
    for (amount, seat_free, expected) in cases {
        let mut bytes = fresh_inbox();
        deposit(&mut bytes, 1, amount, 0).unwrap();
        ack_all(&mut bytes, 1, 1);
        let mut cursor = open_cursor();
        let batch = cursor
            .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, |_, _| {
                Ok(SeatLookup::Unseated { seat_free })
            })
            .unwrap();
        assert_eq!(outcome(&batch), expected, "{amount} {seat_free}");
    }
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 1_000_000, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(
        batch.steps()[0].decision,
        Decision::Credit { takes_seat: false }
    );
}

#[test]
fn cap_is_tested_before_the_seat() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, UNIT), 1, |_, _| {
            Ok(SeatLookup::Unseated { seat_free: false })
        })
        .unwrap();
    assert_eq!(outcome(&batch), Decision::Park(ParkReason::Cap));
}

#[test]
fn the_same_owner_twice_sees_the_first_credit() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    ack_all(&mut bytes, 2, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 2, |record, prior| {
            let credited_before = prior.iter().any(|step| {
                step.depositor == record.depositor
                    && matches!(step.decision, Decision::Credit { .. })
            });
            Ok(if credited_before {
                SeatLookup::Seated
            } else {
                SeatLookup::Unseated { seat_free: true }
            })
        })
        .unwrap();
    assert_eq!(
        kinds(&batch),
        vec![
            (1, Decision::Credit { takes_seat: true }),
            (2, Decision::Credit { takes_seat: false })
        ]
    );
    assert_eq!(batch.booked, 20 * UNIT);
}

#[test]
fn a_wrong_view_fails_the_whole_call_and_writes_nothing() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 3, UNIT, 0);
    ack_all(&mut bytes, 3, 1);
    let mut cursor = open_cursor();
    let before = cursor;
    let result = cursor.credit(&view(&bytes), ctx(100, 0, u64::MAX), 3, |_, prior| {
        if prior.len() == 2 {
            Err(InboxRefusal::ViewMismatch)
        } else {
            Ok(SeatLookup::Seated)
        }
    });
    assert_eq!(result, Err(InboxRefusal::ViewMismatch));
    assert_eq!(cursor, before);
    let stops_first = cursor.credit(&view(&bytes), ctx(100, 0, u64::MAX), 2, |_, prior| {
        if prior.len() == 2 {
            Err(InboxRefusal::ViewMismatch)
        } else {
            Ok(SeatLookup::Seated)
        }
    });
    assert!(
        stops_first.is_ok(),
        "the lookup never ran for a third record"
    );
}

#[test]
fn the_saturating_window_vector() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 2, UNIT, 0);
    ack_all(&mut bytes, 2, 1);
    assert_eq!(view(&bytes).next_seq(), 3);
    let mut cursor = open_cursor();
    assert_eq!(cursor.next_seq(), 1);
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(batch.steps().len(), 2);
}

#[test]
fn the_cursor_decides_up_to_the_acknowledgment_and_never_past_it() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 8, 10, 0);
    ack_all(&mut bytes, 7, 1);
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(batch.steps().len(), 7, "record 8 is not marked");
    assert_eq!((cursor.next_seq(), cursor.credited_total()), (8, 70));
    let mut midway = Cursor::read(&{
        let mut raw = [0u8; CURSOR_LEN];
        raw[16..24].copy_from_slice(&5u64.to_le_bytes());
        raw[24..32].copy_from_slice(&40u64.to_le_bytes());
        raw[48] = 1;
        raw
    })
    .unwrap();
    let batch = midway
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(
        kinds(&batch).first().map(|step| step.0),
        Some(5),
        "a cursor decides from where it stands"
    );
    assert_eq!(
        (midway.next_seq(), midway.credited_total()),
        (cursor.next_seq(), cursor.credited_total())
    );
}

#[test]
fn a_cursor_behind_the_ring_window_is_a_gap() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    ack_all(&mut bytes, 128, 1);
    open(&mut bytes).sweep(128).unwrap();
    fill(&mut bytes, 3, 10, 0);
    let mut cursor = open_cursor();
    let before = cursor;
    assert_eq!(
        cursor.credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated),
        Err(InboxRefusal::Gap),
        "records 1 to 3 were swept and overwritten before the cursor decided them"
    );
    assert_eq!(cursor, before);
}

#[test]
fn a_cursor_ahead_of_a_shorter_inbox_decides_nothing() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    ack_all(&mut bytes, 128, 1);
    open(&mut bytes).sweep(128).unwrap();
    for _ in 0..5 {
        deposit(&mut bytes, 1, 10, 0).unwrap();
    }
    let mut raw = [0u8; CURSOR_LEN];
    raw[16..24].copy_from_slice(&200u64.to_le_bytes());
    let mut ahead = Cursor::read(&raw).unwrap();
    ahead.set_mode(1).unwrap();
    assert!(ahead
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap()
        .steps()
        .is_empty());
}

#[test]
fn ack_seen_only_rises_and_is_written_only_by_a_read() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 4, UNIT, 0);
    let mut cursor = open_cursor();
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 4, seated)
        .unwrap();
    assert_eq!(cursor.ack_seen(), 0);
    ack_all(&mut bytes, 3, 1);
    let stale = fresh_inbox();
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 4, seated)
        .unwrap();
    assert_eq!(cursor.ack_seen(), 3);
    cursor
        .credit(&view(&stale), ctx(100, 0, u64::MAX), 4, seated)
        .unwrap();
    assert_eq!(cursor.ack_seen(), 3, "a stale read never lowers it");
}

#[test]
fn a_cursor_lap_reuses_a_disposition_slot_only_for_a_marked_record() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    ack_all(&mut bytes, 128, 1);
    let mut cursor = open_cursor();
    for _ in 0..16 {
        cursor
            .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
            .unwrap();
    }
    assert_eq!(cursor.next_seq(), 129);
    open(&mut bytes).sweep(128).unwrap();
    deposit(&mut bytes, 7, 10, 0).unwrap();
    let unmarked = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert!(unmarked.steps().is_empty());
    assert_eq!(cursor.disposition(1), 1, "slot 0 still describes seq 1");
    ack_all(&mut bytes, 129, 2);
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(cursor.disposition(129), 2);
    assert_eq!(cursor.disposition(1), 2, "slot 0 now describes seq 129");
}

#[test]
fn a_swapped_acknowledgment_pays_each_record_once() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    deposit(&mut bytes, 2, 10 * UNIT, 0).unwrap();
    assert_eq!(
        open(&mut bytes).acknowledge(2, &pack(&[2, 1])).unwrap(),
        10 * UNIT
    );
    let mut cursor = open_cursor();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 2, seated)
        .unwrap();
    assert_eq!(
        kinds(&batch),
        vec![
            (1, Decision::Park(ParkReason::Refundable)),
            (2, Decision::Credit { takes_seat: false })
        ]
    );
    assert_eq!(batch.steps()[1].depositor, who(2));
    assert_eq!(open(&mut bytes).sweep(2).unwrap(), 10 * UNIT);
    assert_eq!(open(&mut bytes).refund(1).unwrap().depositor, who(1));
    assert_eq!(
        open(&mut bytes).refund(2).err(),
        Some(InboxRefusal::RefundNotDue),
        "the credited record is never refundable"
    );
    let v = view(&bytes);
    assert_eq!(
        (cursor.credited_total(), v.refunded_total(), v.swept_total()),
        (10 * UNIT, 10 * UNIT, 10 * UNIT)
    );
}

#[test]
fn the_coverage_vector_of_the_sweep_acknowledgment() {
    let credited = |cursor: &mut Cursor| {
        let mut bytes = fresh_inbox();
        open(&mut bytes).configure(true, 1).unwrap();
        deposit(&mut bytes, 1, 60, 0).unwrap();
        ack_all(&mut bytes, 1, 1);
        cursor
            .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
            .unwrap();
    };
    let mut cursor = open_cursor();
    credited(&mut cursor);
    assert_eq!(cursor.credited_total(), 60);
    assert_eq!(
        cursor.acknowledge_sweep(50, Some(50), 100, 150),
        Err(InboxRefusal::SweepMismatch),
        "100 + 10 < 150"
    );
    assert_eq!(cursor.swept_acked_total(), 0);
    assert_eq!(
        cursor.acknowledge_sweep(50, Some(50), 110, 150),
        Err(InboxRefusal::SweepMismatch),
        "110 + 10 < 150"
    );
    cursor.acknowledge_sweep(50, Some(50), 140, 150).unwrap();
    assert_eq!((cursor.swept_acked_total(), cursor.unswept()), (50, 10));
}

#[test]
fn the_sweep_acknowledgment_rules_in_order() {
    let mut cursor = open_cursor();
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    deposit(&mut bytes, 1, 100, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(
        cursor.acknowledge_sweep(101, Some(101), u64::MAX, 0),
        Err(InboxRefusal::SweepMismatch)
    );
    assert_eq!(
        cursor.acknowledge_sweep(40, Some(30), u64::MAX, 0),
        Err(InboxRefusal::SweepMismatch)
    );
    assert_eq!(
        cursor.acknowledge_sweep(40, None, u64::MAX, 0),
        Err(InboxRefusal::SweepMismatch)
    );
    cursor.acknowledge_sweep(40, Some(40), 40, 100).unwrap();
    assert_eq!(
        cursor.acknowledge_sweep(30, Some(30), u64::MAX, 0),
        Err(InboxRefusal::SweepMismatch)
    );
    let before = cursor;
    cursor.acknowledge_sweep(40, Some(40), 0, u64::MAX).unwrap();
    assert_eq!(cursor, before, "equal is a no-op");
    cursor.set_mode(0).unwrap();
    cursor.acknowledge_sweep(100, None, 100, 100).unwrap();
    assert_eq!(cursor.swept_acked_total(), 100);
}

#[test]
fn coverage_is_computed_without_overflow() {
    let mut cursor = open_cursor();
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, UNIT, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    cursor
        .acknowledge_sweep(UNIT, Some(UNIT), u64::MAX, u64::MAX)
        .unwrap();
    assert_eq!(cursor.swept_acked_total(), UNIT);
}

fn unusable(_: &InboxRecord) -> Result<SeatLookup, InboxRefusal> {
    Ok(SeatLookup::Unusable)
}

#[test]
fn a_skip_needs_mode_zero_and_a_marked_final_record_that_cannot_be_credited_now() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    deposit(&mut bytes, 2, 10 * UNIT, 500).unwrap();
    deposit(&mut bytes, 3, 10 * UNIT, 0).unwrap();
    open(&mut bytes).acknowledge(2, &pack(&[1, 1])).unwrap();
    let mut cursor = open_cursor();
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(100, 0, u64::MAX), unusable),
        Err(InboxRefusal::ModeInvalid)
    );
    cursor.set_mode(0).unwrap();
    let before = cursor;
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(100, 0, u64::MAX), |_| Ok(
            SeatLookup::Seated
        )),
        Err(InboxRefusal::NotStuck),
        "a record that can be credited is credited, never skipped"
    );
    assert_eq!(cursor, before);
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(100, 0, 10 * UNIT - 1), |_| {
            Ok(SeatLookup::Unusable)
        }),
        Err(InboxRefusal::NotStuck),
        "a record the cap would stop on its way to the claim waits for the cap"
    );
    assert_eq!(cursor, before);
    let skipped = cursor
        .skip(&view(&bytes), ctx(100, 0, u64::MAX), unusable)
        .unwrap();
    assert_eq!(skipped.map(|record| record.depositor), Some(who(1)));
    assert_eq!(
        (
            cursor.next_seq(),
            cursor.credited_total(),
            cursor.disposition(1)
        ),
        (2, 10 * UNIT, 1),
        "the record left for its depositor's claim, counted as credited"
    );
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(100, 0, u64::MAX), unusable),
        Err(InboxRefusal::NotStuck),
        "record 2 is not final"
    );
    let before = cursor;
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(600, 0, u64::MAX), |_| {
            Ok(SeatLookup::Unseated { seat_free: false })
        }),
        Err(InboxRefusal::NotStuck),
        "a record that waits for a seat to free is never skipped"
    );
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(600, 10 * UNIT, 15 * UNIT), |_| {
            Ok(SeatLookup::Seated)
        }),
        Err(InboxRefusal::NotStuck),
        "nor one that waits for the cap"
    );
    assert_eq!(cursor, before);
    let small = CreditContext {
        min_seat_deposit: 20 * UNIT,
        ..ctx(600, 0, u64::MAX)
    };
    cursor
        .skip(&view(&bytes), small, |_| {
            Ok(SeatLookup::Unseated { seat_free: true })
        })
        .unwrap();
    assert_eq!(cursor.disposition(2), 1, "a deposit too small for a seat");
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(600, 0, u64::MAX), unusable),
        Err(InboxRefusal::NotStuck),
        "record 3 is not marked"
    );
    open(&mut bytes).acknowledge(3, &pack(&[2])).unwrap();
    assert_eq!(
        cursor.skip(&view(&bytes), ctx(600, 0, u64::MAX), unusable),
        Err(InboxRefusal::NotStuck),
        "a refundable record is passed by a credit call, never skipped"
    );
    assert_eq!(cursor.credited_total(), 20 * UNIT);
}

#[test]
fn a_record_whose_depositor_closed_its_view_after_the_mark_leaves_the_queue_for_its_claim() {
    let mut bytes = fresh_inbox();
    fill(&mut bytes, 3, 10 * UNIT, 0);
    ack_all(&mut bytes, 3, 1);
    let mut cursor = open_cursor();
    let closed = |record: &InboxRecord, _: &[CreditStep]| {
        Ok(if record.depositor == who(0) {
            SeatLookup::Unusable
        } else {
            SeatLookup::Seated
        })
    };
    let stalled = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 3, closed)
        .unwrap();
    assert_eq!(
        (stalled.steps().len(), stalled.stalled),
        (0, Some(ParkReason::NoView)),
        "the depositor's closed view holds every record behind it"
    );
    let (record, reason) = cursor
        .claim(&view(&bytes), ctx(100, 0, u64::MAX), unusable)
        .unwrap();
    assert_eq!(
        (record.depositor, record.amount, reason),
        (who(0), 10 * UNIT, ParkReason::NoView)
    );
    assert_eq!(
        (
            cursor.next_seq(),
            cursor.credited_total(),
            cursor.disposition(1)
        ),
        (2, 10 * UNIT, 1),
        "the claim counts as a credit, booked in the meter by the caller"
    );
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 10 * UNIT, u64::MAX), 2, closed)
        .unwrap();
    assert_eq!(batch.steps().len(), 2, "the records behind it are credited");
    assert_eq!(cursor.credited_total(), 30 * UNIT);
}

#[test]
fn a_claim_takes_only_a_record_that_waits_on_its_depositor_or_on_a_seat() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    deposit(&mut bytes, 2, 10 * UNIT, 0).unwrap();
    open(&mut bytes).acknowledge(2, &pack(&[1, 2])).unwrap();
    let mut closed = Cursor::new();
    assert_eq!(
        closed.claim(&view(&bytes), ctx(100, 0, u64::MAX), unusable),
        Err(InboxRefusal::ModeInvalid),
        "a closed cursor takes no claim"
    );
    let mut cursor = open_cursor();
    let before = cursor;
    let refused = [
        (ctx(30, 0, u64::MAX), SeatLookup::Unusable, "not final"),
        (ctx(100, 0, u64::MAX), SeatLookup::Seated, "creditable"),
        (
            ctx(100, 0, 15 * UNIT),
            SeatLookup::Unseated { seat_free: true },
            "creditable with a seat taken",
        ),
        (
            ctx(100, 10 * UNIT, 15 * UNIT),
            SeatLookup::Unusable,
            "the cap stops it first",
        ),
    ];
    for (context, lookup, why) in refused {
        assert_eq!(
            cursor.claim(&view(&bytes), context, |_| Ok(lookup)),
            Err(InboxRefusal::NotStuck),
            "{why}"
        );
        assert_eq!(cursor, before, "{why}");
    }
    let small = CreditContext {
        min_seat_deposit: 20 * UNIT,
        ..ctx(100, 0, u64::MAX)
    };
    for (context, lookup, reason) in [
        (
            ctx(100, 0, u64::MAX),
            SeatLookup::Unusable,
            ParkReason::NoView,
        ),
        (
            ctx(100, 0, u64::MAX),
            SeatLookup::Unseated { seat_free: false },
            ParkReason::NoSeat,
        ),
        (
            small,
            SeatLookup::Unseated { seat_free: true },
            ParkReason::SeatTooSmall,
        ),
    ] {
        let mut taken = cursor;
        let (_, why) = taken.claim(&view(&bytes), context, |_| Ok(lookup)).unwrap();
        assert_eq!((why, taken.next_seq()), (reason, 2));
    }
    cursor
        .claim(&view(&bytes), ctx(100, 0, u64::MAX), unusable)
        .unwrap();
    assert_eq!(
        cursor.claim(&view(&bytes), ctx(100, 0, u64::MAX), unusable),
        Err(InboxRefusal::NotStuck),
        "a refundable record is passed by a credit call, never claimed"
    );
}

#[test]
fn a_skip_moves_a_cursor_behind_the_window_to_its_start() {
    let mut bytes = fresh_inbox();
    open(&mut bytes).configure(true, 1).unwrap();
    fill(&mut bytes, 128, 10, 0);
    let mut marks = vec![1u8; 128];
    marks[1] = 2;
    open(&mut bytes).acknowledge(128, &pack(&marks)).unwrap();
    open(&mut bytes).refund(2).unwrap();
    open(&mut bytes).sweep(128).unwrap();
    fill(&mut bytes, 3, 10, 0);
    assert_eq!(view(&bytes).window_start(), 4);
    let mut cursor = Cursor::new();
    let skipped = cursor
        .skip(&view(&bytes), ctx(100, 0, u64::MAX), unusable)
        .unwrap();
    assert_eq!(skipped, None);
    assert_eq!(
        (
            cursor.next_seq(),
            cursor.credited_total(),
            cursor.ack_seen()
        ),
        (4, 20, 128),
        "records 1 and 3 were bound for credit and are skipped into custody"
    );
    cursor.set_mode(1).unwrap();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(batch.steps().first().map(|step| step.seq), Some(4));

    let mut ahead = Cursor::read(&{
        let mut raw = [0u8; CURSOR_LEN];
        raw[16..24].copy_from_slice(&2u64.to_le_bytes());
        raw[24..32].copy_from_slice(&30u64.to_le_bytes());
        raw
    })
    .unwrap();
    assert_eq!(
        ahead.skip(&view(&bytes), ctx(100, 0, u64::MAX), unusable),
        Err(InboxRefusal::Corrupt),
        "a cursor that counts more than the base chain marked before the window"
    );
}

#[test]
fn a_cursor_started_after_the_base_chain_marked_a_record_still_credits_it() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    ack_all(&mut bytes, 1, 1);
    let mut cursor = Cursor::starting_at(&view(&bytes)).unwrap();
    cursor.set_mode(1).unwrap();
    assert_eq!((cursor.next_seq(), cursor.credited_total()), (1, 0));
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(batch.steps().len(), 1, "record 1 is credited to its seat");
    assert_eq!(cursor.credited_total(), 10 * UNIT);
    assert_eq!(open(&mut bytes).sweep(1).unwrap(), 10 * UNIT);
    assert_eq!(
        open(&mut bytes).refund(1).err(),
        Some(InboxRefusal::RefundNotDue)
    );
}

#[test]
fn a_cursor_started_after_records_were_swept_and_refunded_decides_each_once() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    deposit(&mut bytes, 2, 7 * UNIT, 0).unwrap();
    open(&mut bytes)
        .acknowledge(2, &pack(&[STATE_CREDITED, STATE_REFUNDABLE]))
        .unwrap();
    assert_eq!(open(&mut bytes).sweep(1).unwrap(), 10 * UNIT);
    open(&mut bytes).refund(2).unwrap();
    assert_eq!(view(&bytes).released(), 2);
    let mut cursor = Cursor::starting_at(&view(&bytes)).unwrap();
    assert_eq!(
        cursor,
        Cursor::new(),
        "the ring still holds records 1 and 2"
    );
    cursor.set_mode(1).unwrap();
    let batch = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 8, seated)
        .unwrap();
    assert_eq!(
        kinds(&batch),
        vec![
            (1, Decision::Credit { takes_seat: false }),
            (2, Decision::Park(ParkReason::Refundable)),
        ],
        "the swept record is credited to its seat, the refunded one is passed"
    );
    assert_eq!(cursor.credited_total(), 10 * UNIT);
}

#[test]
fn a_cursor_starts_at_the_window_past_refunds_only_and_behind_it_past_a_record_bound_for_credit() {
    let mut refunded = fresh_inbox();
    fill(&mut refunded, 128, UNIT, 0);
    ack_all(&mut refunded, 128, STATE_REFUNDABLE);
    for seq in 1..=3 {
        open(&mut refunded).refund(seq).unwrap();
    }
    fill(&mut refunded, 3, UNIT, 0);
    assert_eq!(view(&refunded).window_start(), 4);
    let cursor = Cursor::starting_at(&view(&refunded)).unwrap();
    assert_eq!(
        (cursor.next_seq(), cursor.credited_total()),
        (4, 0),
        "records 1 to 3 were refunded and their slots hold later records"
    );

    let mut swept = fresh_inbox();
    fill(&mut swept, 128, UNIT, 0);
    let mut values = vec![STATE_REFUNDABLE; 128];
    values[1] = STATE_CREDITED;
    open(&mut swept).acknowledge(128, &pack(&values)).unwrap();
    open(&mut swept).refund(1).unwrap();
    assert_eq!(open(&mut swept).sweep(2).unwrap(), UNIT);
    open(&mut swept).refund(3).unwrap();
    fill(&mut swept, 2, UNIT, 0);
    assert_eq!(view(&swept).window_start(), 3);
    let mut behind = Cursor::starting_at(&view(&swept)).unwrap();
    assert_eq!(
        behind,
        Cursor::new(),
        "record 2 was bound for credit and no cursor credited it: the cursor does not pass it"
    );
    let mut reading = behind;
    reading.set_mode(1).unwrap();
    assert_eq!(
        reading.credit(&view(&swept), ctx(100, 0, u64::MAX), 8, seated),
        Err(InboxRefusal::Gap)
    );
    assert_eq!(
        behind.skip(&view(&swept), ctx(100, 0, u64::MAX), unusable),
        Ok(None)
    );
    assert_eq!(
        (behind.next_seq(), behind.credited_total()),
        (3, UNIT),
        "the skip moves it to the window and counts record 2's amount"
    );
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fate {
    Undecided,
    Credited,
    Parked,
    Skipped,
}

#[derive(Clone)]
struct Dep {
    who: usize,
    amount: u64,
    time: i64,
    rollup: Fate,
    acked: Fate,
    swept: bool,
    refunded: bool,
    credit_steps: u32,
    resynced: bool,
}

fn window_start(height: u64) -> u64 {
    height.saturating_sub(128).max(1)
}

/// The admin's mark for record `index` in an acknowledgment drawn from `pick`: mostly
/// bound for credit, one in four refundable, chosen without regard to the rollup.
fn mark_of(pick: u16, index: usize) -> u8 {
    let mixed = (u32::from(pick) ^ (index as u32).wrapping_mul(0x9E37_79B9))
        .wrapping_mul(0x85EB_CA6B)
        >> 30;
    if mixed == 0 {
        2
    } else {
        1
    }
}

const USERS: usize = 6;

#[derive(Clone)]
struct Model {
    deps: Vec<Dep>,
    open: bool,
    min_deposit: u64,
    acked_to: usize,
    cursor_to: usize,
    sweep_ptr: usize,
    ack_seen: u64,
    vault: u64,
    in_transit: u64,
    custody: u64,
    landed: u64,
    donated: u64,
    withdrawn: u64,
    booked: u64,
    acked_sweep: u64,
    base_swept: u64,
    refunded_paid: u64,
    mode: u8,
    cap: u64,
    seats_free: bool,
    usable: [bool; USERS],
    seated: [bool; USERS],
    now: i64,
    total_in: u64,
    released_mark: usize,
}

impl Model {
    fn new() -> Self {
        Self {
            deps: Vec::new(),
            open: true,
            min_deposit: UNIT,
            acked_to: 0,
            cursor_to: 0,
            sweep_ptr: 0,
            ack_seen: 0,
            vault: 0,
            in_transit: 0,
            custody: 0,
            landed: 0,
            donated: 0,
            withdrawn: 0,
            booked: 0,
            acked_sweep: 0,
            base_swept: 0,
            refunded_paid: 0,
            mode: 1,
            cap: 600 * UNIT,
            seats_free: true,
            usable: [true; USERS],
            seated: [false; USERS],
            now: 1_000,
            total_in: 0,
            released_mark: 0,
        }
    }

    fn resolved(dep: &Dep) -> bool {
        dep.refunded || (dep.acked == Fate::Credited && dep.swept)
    }

    fn released_from_scratch(&self) -> usize {
        self.deps.iter().take_while(|d| Self::resolved(d)).count()
    }

    fn released(&self) -> usize {
        self.released_mark
    }

    fn after_resolution(&mut self) {
        while self
            .deps
            .get(self.released_mark)
            .is_some_and(Self::resolved)
        {
            self.released_mark += 1;
        }
        self.sweep_ptr = self.sweep_ptr.max(self.released_mark);
    }

    fn passed_bound(&self) -> u64 {
        self.deps
            .iter()
            .filter(|d| matches!(d.rollup, Fate::Credited | Fate::Skipped))
            .map(|d| d.amount)
            .sum()
    }

    fn skipped(&self) -> u64 {
        self.deps
            .iter()
            .filter(|d| d.rollup == Fate::Skipped)
            .map(|d| d.amount)
            .sum()
    }

    fn base_state(dep: &Dep) -> u8 {
        match (dep.acked, dep.refunded) {
            (Fate::Undecided | Fate::Skipped, _) => 0,
            (Fate::Credited, _) => 1,
            (Fate::Parked, false) => 2,
            (Fate::Parked, true) => 3,
        }
    }

    fn user_bytes(user: usize) -> [u8; 32] {
        who(user as u8)
    }

    fn seat_of(&self, user: usize, credited_in_call: &[usize]) -> SeatLookup {
        if !self.usable[user] {
            SeatLookup::Unusable
        } else if self.seated[user] || credited_in_call.contains(&user) {
            SeatLookup::Seated
        } else {
            SeatLookup::Unseated {
                seat_free: self.seats_free,
            }
        }
    }

    fn expected_decision(&self, amount: u64, seat: SeatLookup, booked: u64) -> Decision {
        let over = booked + amount > self.cap || booked + amount > BALANCE_CAP;
        match seat {
            SeatLookup::Unusable => Decision::Park(ParkReason::NoView),
            _ if over => Decision::Park(ParkReason::Cap),
            SeatLookup::Seated => Decision::Credit { takes_seat: false },
            SeatLookup::Unseated { seat_free } => {
                if amount < MIN_SEAT {
                    Decision::Park(ParkReason::SeatTooSmall)
                } else if !seat_free {
                    Decision::Park(ParkReason::NoSeat)
                } else {
                    Decision::Credit { takes_seat: true }
                }
            }
        }
    }

    fn csur(&self) -> i128 {
        i128::from(self.donated) + i128::from(self.landed) + i128::from(self.skipped())
            - i128::from(self.acked_sweep)
    }
}

#[derive(Clone, Debug)]
enum Op {
    Deposit {
        who: u8,
        units: u8,
        repeat: u8,
    },
    Tick(u8),
    Credit {
        count: u8,
        stale: bool,
        bad_view: u8,
    },
    Snapshot,
    Ack {
        kind: u8,
        pick: u16,
    },
    Sweep {
        kind: u8,
        pick: u16,
    },
    Refund {
        kind: u8,
        pick: u16,
    },
    AckSweep {
        kind: u8,
        pick: u16,
    },
    Land(bool),
    Donate(u8),
    Withdraw(u8),
    View {
        who: u8,
        usable: bool,
    },
    SeatsFree(bool),
    Cap(u8),
    Configure {
        open: bool,
        units: u8,
    },
    Mode(u8),
    Skip {
        stale: bool,
        close: bool,
    },
}

const OP_WEIGHTS: [u32; 17] = [22, 9, 26, 3, 18, 16, 14, 6, 4, 2, 3, 4, 2, 2, 2, 3, 3];

fn op_from(word: u32) -> Op {
    let total: u32 = OP_WEIGHTS.iter().sum();
    let mut pick = word % total;
    let mut tag = 0;
    for (index, weight) in OP_WEIGHTS.iter().enumerate() {
        if pick < *weight {
            tag = index;
            break;
        }
        pick -= weight;
    }
    let a = ((word >> 8) & 0xff) as u8;
    let b = (word >> 16) as u16;
    match tag {
        0 => Op::Deposit {
            who: a % 6,
            units: (b % 25) as u8,
            repeat: (b >> 8) as u8 % 24,
        },
        1 => Op::Tick(a % 131),
        2 => Op::Credit {
            count: a % 10,
            stale: b % 4 == 0,
            bad_view: (b >> 4) as u8 % 40,
        },
        3 => Op::Snapshot,
        4 => Op::Ack { kind: a, pick: b },
        5 => Op::Sweep { kind: a, pick: b },
        6 => Op::Refund { kind: a, pick: b },
        7 => Op::AckSweep { kind: a, pick: b },
        8 => Op::Land(b % 2 == 0),
        9 => Op::Donate(a % 30),
        10 => Op::Withdraw(a % 30),
        11 => Op::View {
            who: a % 6,
            usable: b % 4 != 0,
        },
        12 => Op::SeatsFree(b % 2 == 0),
        13 => Op::Cap((a % 101).max(1)),
        14 => Op::Configure {
            open: b % 8 != 0,
            units: a % 4,
        },
        15 => Op::Mode([0, 1, 1, 1, 1, 1, 1, 2][usize::from(a % 8)]),
        _ => Op::Skip {
            stale: b % 4 == 0,
            close: (b >> 2) % 4 != 0,
        },
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Tally {
    full_refusals: u32,
    laps: u32,
    refunds: u32,
    paid_sweeps: u32,
    credits: u32,
    parks: u32,
    stale_reads: u32,
    refused_calls: u32,
    cap_stalls: u32,
    stalls: u32,
    gaps: u32,
    skips: u32,
    resyncs: u32,
}

impl Tally {
    fn add(&mut self, other: Tally) {
        self.full_refusals += other.full_refusals;
        self.laps += other.laps;
        self.refunds += other.refunds;
        self.paid_sweeps += other.paid_sweeps;
        self.credits += other.credits;
        self.parks += other.parks;
        self.stale_reads += other.stale_reads;
        self.refused_calls += other.refused_calls;
        self.cap_stalls += other.cap_stalls;
        self.stalls += other.stalls;
        self.gaps += other.gaps;
        self.skips += other.skips;
        self.resyncs += other.resyncs;
    }
}

struct Rig {
    tally: Tally,
    model: Model,
    inbox: Vec<u8>,
    cursor: Vec<u8>,
    stale: Vec<u8>,
    stale_next: u64,
    stale_ack: u64,
}

impl Rig {
    fn new() -> Self {
        let mut inbox = vec![0u8; INBOX_LEN];
        {
            let mut machine = Inbox::init(&mut inbox, UNIT).unwrap();
            machine.configure(true, UNIT).unwrap();
        }
        let mut cursor_bytes = vec![0u8; CURSOR_LEN];
        open_cursor().write(&mut cursor_bytes).unwrap();
        Self {
            tally: Tally::default(),
            stale: inbox.clone(),
            stale_next: 1,
            stale_ack: 0,
            model: Model::new(),
            inbox,
            cursor: cursor_bytes,
        }
    }

    fn deposit(&mut self, user: usize, amount: u64) {
        let m = &self.model;
        let released = m.released() as u64;
        let seq = m.deps.len() as u64 + 1;
        let expected = if !m.open {
            Err(InboxRefusal::Closed)
        } else if amount < m.min_deposit {
            Err(InboxRefusal::DepositTooSmall)
        } else if seq - released > 128 {
            Err(InboxRefusal::Full)
        } else {
            Ok(seq)
        };
        let before = self.inbox.clone();
        let got = open(&mut self.inbox).deposit(Model::user_bytes(user), amount, m.now);
        assert_eq!(got, expected);
        if expected.is_err() {
            assert_eq!(self.inbox, before);
            self.tally.refused_calls += 1;
            if expected == Err(InboxRefusal::Full) {
                self.tally.full_refusals += 1;
            }
            return;
        }
        let now = self.model.now;
        self.model.deps.push(Dep {
            who: user,
            amount,
            time: now,
            rollup: Fate::Undecided,
            acked: Fate::Undecided,
            swept: false,
            refunded: false,
            credit_steps: 0,
            resynced: false,
        });
        self.model.vault += amount;
        self.model.total_in += amount;
    }

    fn read(&self, stale: bool) -> (u64, u64, Vec<u8>) {
        if stale {
            (self.stale_next, self.stale_ack, self.stale.clone())
        } else {
            (
                self.model.deps.len() as u64 + 1,
                self.model.acked_to as u64,
                self.inbox.clone(),
            )
        }
    }

    fn credit(&mut self, count: usize, stale: bool, bad_view: usize) {
        let (height, ack, bytes) = self.read(stale);
        let m = &self.model;
        let next = m.cursor_to as u64 + 1;
        let mut steps: Vec<(u64, Decision, usize)> = Vec::new();
        let mut stall = None;
        let expected: Result<(), InboxRefusal> = if m.mode != 1 {
            Err(InboxRefusal::ModeInvalid)
        } else if count == 0 || count > 8 {
            Err(InboxRefusal::CallSize)
        } else if next < window_start(height) {
            Err(InboxRefusal::Gap)
        } else {
            let mut booked = m.booked;
            let mut seated_now: Vec<usize> = Vec::new();
            let mut s = next;
            let mut outcome = Ok(());
            for _ in 0..count {
                if s > ack {
                    break;
                }
                let dep = &m.deps[(s - 1) as usize];
                assert_ne!(dep.acked, Fate::Undecided);
                if m.now < dep.time + 60 {
                    break;
                }
                let decision = if dep.acked == Fate::Credited {
                    if steps.len() == bad_view {
                        outcome = Err(InboxRefusal::ViewMismatch);
                        break;
                    }
                    let seat = m.seat_of(dep.who, &seated_now);
                    m.expected_decision(dep.amount, seat, booked)
                } else {
                    Decision::Park(ParkReason::Refundable)
                };
                match decision {
                    Decision::Credit { .. } => {
                        booked += dep.amount;
                        seated_now.push(dep.who);
                    }
                    Decision::Park(ParkReason::Refundable) => {}
                    Decision::Park(reason) => {
                        stall = Some(reason);
                        break;
                    }
                }
                steps.push((s, decision, dep.who));
                s += 1;
            }
            outcome
        };
        let cursor_before = self.cursor.clone();
        let mut cursor = Cursor::read(&self.cursor).unwrap();
        let context = ctx(m.now, m.booked, m.cap);
        let got = cursor.credit(
            &InboxView::new(&bytes).unwrap(),
            context,
            count,
            |record, prior| {
                if prior.len() == bad_view {
                    return Err(InboxRefusal::ViewMismatch);
                }
                let user = usize::from(record.depositor[0]);
                let credited: Vec<usize> = prior
                    .iter()
                    .filter(|p| matches!(p.decision, Decision::Credit { .. }))
                    .map(|p| usize::from(p.depositor[0]))
                    .collect();
                Ok(m.seat_of(user, &credited))
            },
        );
        match (&expected, got) {
            (Err(want), Err(have)) => {
                assert_eq!(*want, have);
                assert_eq!(self.cursor, cursor_before);
                self.tally.refused_calls += 1;
                self.tally.gaps += u32::from(have == InboxRefusal::Gap);
            }
            (Ok(()), Ok(batch)) => {
                self.tally.stale_reads += u32::from(stale);
                for step in batch.steps() {
                    match step.decision {
                        Decision::Credit { .. } => self.tally.credits += 1,
                        Decision::Park(_) => self.tally.parks += 1,
                    }
                }
                assert_eq!(batch.stalled, stall);
                self.tally.stalls += u32::from(stall.is_some());
                self.tally.cap_stalls += u32::from(stall == Some(ParkReason::Cap));
                let have: Vec<(u64, Decision)> = kinds(&batch);
                let want: Vec<(u64, Decision)> = steps.iter().map(|s| (s.0, s.1)).collect();
                assert_eq!(have, want);
                cursor.write(&mut self.cursor).unwrap();
                let mut booked = self.model.booked;
                for (seq, decision, user) in &steps {
                    let dep = &mut self.model.deps[(*seq - 1) as usize];
                    assert_eq!(dep.rollup, Fate::Undecided, "a sequence decided twice");
                    match decision {
                        Decision::Credit { takes_seat } => {
                            assert_eq!(dep.acked, Fate::Credited);
                            dep.rollup = Fate::Credited;
                            dep.credit_steps += 1;
                            booked += dep.amount;
                            if *takes_seat {
                                self.model.seated[*user] = true;
                            }
                        }
                        Decision::Park(_) => {
                            assert_eq!(dep.acked, Fate::Parked);
                            dep.rollup = Fate::Parked;
                        }
                    }
                }
                assert_eq!(batch.booked, booked);
                self.model.booked = booked;
                self.model.cursor_to += steps.len();
                self.model.ack_seen = self.model.ack_seen.max(ack);
            }
            (want, have) => panic!("expected {want:?}, got {:?}", have.map(|b| kinds(&b))),
        }
    }

    fn skip(&mut self, stale: bool) {
        enum Want {
            Resync(u64, usize),
            One(usize),
        }
        let (height, ack, bytes) = self.read(stale);
        let m = &self.model;
        let next = m.cursor_to as u64 + 1;
        let start = window_start(height);
        let expected = if m.mode != 0 {
            Err(InboxRefusal::ModeInvalid)
        } else if next < start {
            let before_window: u64 = m.deps[..(start - 1) as usize]
                .iter()
                .filter(|d| d.acked == Fate::Credited)
                .map(|d| d.amount)
                .sum();
            assert!(before_window >= m.passed_bound());
            Ok(Want::Resync(before_window, (start - 1) as usize))
        } else if next > ack {
            Err(InboxRefusal::NotStuck)
        } else {
            let dep = &m.deps[(next - 1) as usize];
            let seat = m.seat_of(dep.who, &[]);
            let the_depositors = matches!(
                m.expected_decision(dep.amount, seat, m.booked),
                Decision::Park(ParkReason::NoView | ParkReason::SeatTooSmall)
            );
            let after = m.booked + dep.amount;
            let past_cap = after > m.cap || after > BALANCE_CAP;
            if m.now < dep.time + 60 || dep.acked != Fate::Credited || !the_depositors || past_cap {
                Err(InboxRefusal::NotStuck)
            } else {
                Ok(Want::One(dep.who))
            }
        };
        let before = self.cursor.clone();
        let mut cursor = Cursor::read(&self.cursor).unwrap();
        let got = cursor.skip(
            &InboxView::new(&bytes).unwrap(),
            ctx(m.now, m.booked, m.cap),
            |record| Ok(m.seat_of(usize::from(record.depositor[0]), &[])),
        );
        match (expected, got) {
            (Err(want), Err(have)) => {
                assert_eq!(want, have);
                assert_eq!(self.cursor, before);
                self.tally.refused_calls += 1;
                return;
            }
            (Ok(Want::Resync(credited, to)), Ok(None)) => {
                assert_eq!(cursor.credited_total(), credited);
                let m = &mut self.model;
                for dep in &mut m.deps[m.cursor_to..to] {
                    assert_eq!(dep.rollup, Fate::Undecided);
                    assert!(
                        Model::resolved(dep),
                        "only a resolved record leaves the window"
                    );
                    dep.rollup = if dep.acked == Fate::Credited {
                        Fate::Skipped
                    } else {
                        Fate::Parked
                    };
                    dep.resynced = true;
                }
                m.cursor_to = to;
                self.tally.resyncs += 1;
            }
            (Ok(Want::One(user)), Ok(Some(record))) => {
                assert_eq!(record.depositor, Model::user_bytes(user));
                let m = &mut self.model;
                let dep = &mut m.deps[m.cursor_to];
                dep.rollup = Fate::Credited;
                dep.credit_steps += 1;
                m.booked += dep.amount;
                m.cursor_to += 1;
                self.tally.skips += 1;
            }
            (Ok(_), have) => panic!("unexpected skip {have:?}"),
            (Err(want), Ok(have)) => panic!("expected {want:?}, got {have:?}"),
        }
        cursor.write(&mut self.cursor).unwrap();
        self.model.ack_seen = self.model.ack_seen.max(ack);
    }

    /// An acknowledgment of a span of pending records. Kind 0 marks them as the admin
    /// likes, kind 1 as an honest admin would (refundable when the depositor has no view),
    /// kind 4 is malformed, and the rest are out of range.
    fn ack(&mut self, kind: u8, pick: u16) {
        let m = &self.model;
        let len = m.deps.len();
        let pending = len - m.acked_to;
        let span_to = (pending > 0).then(|| m.acked_to + 1 + usize::from(pick) % pending);
        let honest = kind % 5 == 1;
        let marks = |from: usize, to: usize| -> Vec<u8> {
            (from..to)
                .map(|i| {
                    if !honest {
                        mark_of(pick, i)
                    } else if m.usable[m.deps[i].who] {
                        1
                    } else {
                        2
                    }
                })
                .collect()
        };
        let (to, data, expect_invalid) = match (kind % 5, span_to) {
            (0 | 1, Some(to)) => (to, pack(&marks(m.acked_to, to)), false),
            (4, Some(to)) => {
                let mut values = marks(m.acked_to, to);
                let mut data = pack(&values);
                match (pick / 8) % 4 {
                    0 => data.push(0),
                    1 => {
                        data.pop();
                    }
                    2 => {
                        let at = usize::from(pick / 32) % values.len();
                        values[at] = if pick % 2 == 0 { 0 } else { 3 };
                        data = pack(&values);
                    }
                    _ => {
                        if values.len() % 4 == 0 {
                            values[0] = 3;
                            data = pack(&values);
                        } else {
                            let last = data.len() - 1;
                            data[last] |= 0b11 << (2 * (values.len() % 4));
                        }
                    }
                }
                (to, data, true)
            }
            (2, _) => (usize::from(pick) % (m.acked_to + 1), pack(&[1, 2]), false),
            (3, _) => (len + 1 + usize::from(pick) % 3, pack(&[1, 2, 1]), false),
            _ => (m.acked_to, Vec::new(), false),
        };
        let in_range = to > m.acked_to && to <= len;
        let values = if in_range {
            marks(m.acked_to, to)
        } else {
            Vec::new()
        };
        let expected: Result<u64, InboxRefusal> = if !in_range {
            Err(InboxRefusal::AckRange)
        } else if expect_invalid || data.len() != (to - m.acked_to).div_ceil(4) {
            Err(InboxRefusal::DispositionInvalid)
        } else {
            let sum = (m.acked_to..to)
                .zip(&values)
                .filter(|(_, value)| **value == 1)
                .map(|(i, _)| m.deps[i].amount)
                .sum();
            Ok(sum)
        };
        if expect_invalid && in_range {
            assert!(data != pack(&values), "the malformed ack must differ");
        }
        let before = self.inbox.clone();
        let got = open(&mut self.inbox).acknowledge(to as u64, &data);
        assert_eq!(got, expected);
        if expected.is_err() {
            assert_eq!(self.inbox, before);
            self.tally.refused_calls += 1;
            return;
        }
        let from = self.model.acked_to;
        for (dep, value) in self.model.deps[from..to].iter_mut().zip(&values) {
            dep.acked = if *value == 1 {
                Fate::Credited
            } else {
                Fate::Parked
            };
        }
        self.model.acked_to = to;
    }

    fn sweep(&mut self, kind: u8, pick: u16) {
        let m = &self.model;
        let open_span = m.acked_to.saturating_sub(m.sweep_ptr);
        let upto = match kind % 4 {
            0 if open_span > 0 => m.sweep_ptr + 1 + usize::from(pick) % open_span,
            1 => m.acked_to,
            2 => usize::from(pick) % (m.sweep_ptr + 1),
            3 => m.acked_to + 1 + usize::from(pick) % 3,
            _ => m.sweep_ptr,
        };
        let expected: Result<u64, InboxRefusal> = if upto <= m.sweep_ptr || upto > m.acked_to {
            Err(InboxRefusal::SweepRange)
        } else {
            Ok((m.sweep_ptr..upto)
                .filter(|i| m.deps[*i].acked == Fate::Credited && !m.deps[*i].swept)
                .map(|i| m.deps[i].amount)
                .sum())
        };
        let before = self.inbox.clone();
        let got = open(&mut self.inbox).sweep(upto as u64);
        assert_eq!(got, expected);
        let Ok(amount) = expected else {
            assert_eq!(self.inbox, before);
            self.tally.refused_calls += 1;
            return;
        };
        self.tally.paid_sweeps += u32::from(amount > 0);
        let m = &mut self.model;
        for i in m.sweep_ptr..upto {
            if m.deps[i].acked == Fate::Credited {
                assert!(!m.deps[i].swept, "paid twice");
                m.deps[i].swept = true;
            }
        }
        m.sweep_ptr = upto;
        m.after_resolution();
        m.vault -= amount;
        m.in_transit += amount;
        m.base_swept += amount;
    }

    fn refund(&mut self, kind: u8, pick: u16) {
        let m = &self.model;
        let due: Vec<usize> = (0..m.deps.len())
            .filter(|i| m.deps[*i].acked == Fate::Parked && !m.deps[*i].refunded)
            .collect();
        let seq = match kind % 4 {
            0 | 1 if !due.is_empty() => due[usize::from(pick) % due.len()] + 1,
            3 if !m.deps.is_empty() => usize::from(pick) % m.deps.len() + 1,
            _ => usize::from(pick) % (m.deps.len() + 4),
        };
        let expected: Result<(usize, u64), InboxRefusal> =
            match seq.checked_sub(1).and_then(|i| m.deps.get(i)) {
                Some(d) if d.acked == Fate::Parked && !d.refunded => Ok((d.who, d.amount)),
                _ => Err(InboxRefusal::RefundNotDue),
            };
        let before = self.inbox.clone();
        let got = open(&mut self.inbox).refund(seq as u64);
        match (expected, got) {
            (Ok((user, amount)), Ok(record)) => {
                assert_eq!(
                    (record.depositor, record.amount),
                    (Model::user_bytes(user), amount)
                );
                let m = &mut self.model;
                m.deps[seq - 1].refunded = true;
                m.vault -= amount;
                m.refunded_paid += amount;
                m.after_resolution();
                self.tally.refunds += 1;
            }
            (Err(want), Err(have)) => {
                assert_eq!(want, have);
                assert_eq!(self.inbox, before);
                self.tally.refused_calls += 1;
            }
            (want, have) => panic!("expected {want:?}, got {have:?}"),
        }
    }

    fn ack_sweep(&mut self, kind: u8, pick: u16) {
        let m = &self.model;
        let credited = m.passed_bound();
        let proposed = match kind % 5 {
            0 | 1 => m.base_swept,
            2 => m.acked_sweep,
            3 => u64::from(pick) % (credited + 3) * UNIT.min(credited.max(1) / 3 + 1),
            _ => u64::from(pick) % (m.acked_sweep + 1),
        };
        let seen = Some(m.base_swept);
        let outside = proposed < m.acked_sweep || proposed > credited;
        let differs_from_base = m.mode == 1 && proposed != m.base_swept;
        let expected: Result<(), InboxRefusal> = if outside || differs_from_base {
            Err(InboxRefusal::SweepMismatch)
        } else if proposed == m.acked_sweep {
            Ok(())
        } else if u128::from(m.custody) + u128::from(credited - proposed) < u128::from(m.booked) {
            Err(InboxRefusal::SweepMismatch)
        } else {
            Ok(())
        };
        let before = self.cursor.clone();
        let mut cursor = Cursor::read(&self.cursor).unwrap();
        let got = cursor.acknowledge_sweep(proposed, seen, m.custody, m.booked);
        assert_eq!(got, expected);
        if expected.is_err() {
            assert_eq!(self.cursor, before);
            self.tally.refused_calls += 1;
            return;
        }
        cursor.write(&mut self.cursor).unwrap();
        self.model.acked_sweep = proposed;
    }

    fn apply(&mut self, op: &Op) {
        match *op {
            Op::Deposit { who, units, repeat } => {
                for _ in 0..=repeat {
                    self.deposit(usize::from(who), u64::from(units) * 500_000);
                }
            }
            Op::Tick(seconds) => self.model.now += i64::from(seconds),
            Op::Credit {
                count,
                stale,
                bad_view,
            } => self.credit(usize::from(count), stale, usize::from(bad_view)),
            Op::Snapshot => {
                self.stale = self.inbox.clone();
                self.stale_next = self.model.deps.len() as u64 + 1;
                self.stale_ack = self.model.acked_to as u64;
            }
            Op::Ack { kind, pick } => self.ack(kind, pick),
            Op::Sweep { kind, pick } => self.sweep(kind, pick),
            Op::Refund { kind, pick } => self.refund(kind, pick),
            Op::AckSweep { kind, pick } => self.ack_sweep(kind, pick),
            Op::Land(all) => {
                let moved = if all {
                    self.model.in_transit
                } else {
                    self.model.in_transit / 2
                };
                self.model.in_transit -= moved;
                self.model.custody += moved;
                self.model.landed += moved;
            }
            Op::Donate(units) => {
                let amount = u64::from(units) * 500_000;
                self.model.custody += amount;
                self.model.donated += amount;
                self.model.total_in += amount;
            }
            Op::Withdraw(units) => {
                let m = &mut self.model;
                let amount = (u64::from(units) * 500_000).min(m.custody).min(m.booked);
                m.custody -= amount;
                m.booked -= amount;
                m.withdrawn += amount;
            }
            Op::View { who, usable } => self.model.usable[usize::from(who)] = usable,
            Op::SeatsFree(free) => self.model.seats_free = free,
            Op::Cap(units) => {
                let m = &mut self.model;
                m.cap = (u64::from(units) * 10 * UNIT).max(m.booked);
            }
            Op::Configure { open: flag, units } => {
                let min = u64::from(units) * 500_000;
                let before = self.inbox.clone();
                let got = open(&mut self.inbox).configure(flag, min);
                if min == 0 {
                    assert_eq!(got, Err(InboxRefusal::DepositTooSmall));
                    assert_eq!(self.inbox, before);
                } else {
                    got.unwrap();
                    self.model.open = flag;
                    self.model.min_deposit = min;
                }
            }
            Op::Mode(mode) => {
                let mut cursor = Cursor::read(&self.cursor).unwrap();
                let got = cursor.set_mode(mode);
                if mode > 1 {
                    assert_eq!(got, Err(InboxRefusal::ModeInvalid));
                } else {
                    got.unwrap();
                    cursor.write(&mut self.cursor).unwrap();
                    self.model.mode = mode;
                }
            }
            Op::Skip { stale, close } => {
                if close {
                    let mode = self.model.mode;
                    self.apply(&Op::Mode(0));
                    self.skip(stale);
                    self.apply(&Op::Mode(mode));
                } else {
                    self.skip(stale);
                }
            }
        }
    }

    fn check(&self, full: bool) {
        let m = &self.model;
        let v = InboxView::new(&self.inbox).unwrap();
        let c = Cursor::read(&self.cursor).unwrap();
        let len = m.deps.len() as u64;
        let released = v.released();
        if full {
            let (mut deposited_sum, mut base_credited, mut refunded_sum, mut cursor_credited) =
                (0u64, 0u64, 0u64, 0u64);
            for d in &m.deps {
                deposited_sum += d.amount;
                base_credited += if d.acked == Fate::Credited {
                    d.amount
                } else {
                    0
                };
                refunded_sum += if d.refunded { d.amount } else { 0 };
                cursor_credited += if matches!(d.rollup, Fate::Credited | Fate::Skipped) {
                    d.amount
                } else {
                    0
                };
                assert!(d.credit_steps <= 1);
                assert!(
                    !(d.rollup == Fate::Credited && d.refunded),
                    "credited in the rollup and refunded"
                );
                match d.rollup {
                    Fate::Credited | Fate::Skipped => assert_eq!(d.acked, Fate::Credited),
                    Fate::Parked => assert_eq!(d.acked, Fate::Parked),
                    Fate::Undecided => {}
                }
                assert!(!d.refunded || d.acked == Fate::Parked);
                assert!(!d.swept || d.acked == Fate::Credited);
            }
            let bound_below_cursor: u64 = m.deps[..m.cursor_to]
                .iter()
                .filter(|d| d.acked == Fate::Credited)
                .map(|d| d.amount)
                .sum();
            assert_eq!(released, m.released_from_scratch() as u64);
            assert_eq!(m.released(), m.released_from_scratch());
            assert_eq!(v.deposited_total(), deposited_sum);
            assert_eq!(v.credited_total(), base_credited);
            assert_eq!(v.refunded_total(), refunded_sum);
            assert_eq!(c.credited_total(), cursor_credited);
            assert_eq!(c.credited_total(), bound_below_cursor);
        }
        assert_eq!(v.next_seq(), len + 1);
        assert_eq!(v.credit_ack(), m.acked_to as u64);
        assert_eq!(v.swept_seq(), m.sweep_ptr as u64);
        assert_eq!(v.swept_total(), m.base_swept);
        assert_eq!(c.next_seq(), m.cursor_to as u64 + 1);
        assert_eq!(c.swept_acked_total(), m.acked_sweep);
        assert_eq!(c.ack_seen(), m.ack_seen);
        assert_eq!(c.mode(), m.mode);
        assert_eq!(v.is_open(), m.open);

        assert!(released <= v.credit_ack() && c.next_seq() <= v.credit_ack() + 1);
        assert!(v.swept_seq() >= released && v.swept_seq() <= v.credit_ack());
        assert!(len + 1 - released <= 129, "ring bound");

        let deposited = v.deposited_total();
        let liability =
            i128::from(deposited) - i128::from(c.credited_total()) - i128::from(v.refunded_total());
        assert!(liability >= 0, "DI3");
        let vault = deposited - v.refunded_total() - v.swept_total();
        assert_eq!(vault, m.vault, "DI1 with no surplus");
        assert_eq!(
            i128::from(vault) - liability,
            i128::from(c.credited_total()) - i128::from(v.swept_total()),
            "DI5"
        );
        assert!(c.credited_total() <= deposited, "DI7");
        assert!(c.credited_total() >= c.swept_acked_total(), "DI2");
        let left = i128::from(m.custody)
            + (i128::from(vault) - liability)
            + (i128::from(v.swept_total()) - i128::from(c.swept_acked_total()));
        let right = i128::from(m.booked) + m.csur();
        assert_eq!(left, right, "DI6, the reconciliation identity");
        assert!(m.csur() >= 0, "custody surplus is never negative");
        assert_eq!(
            m.total_in,
            m.vault + m.in_transit + m.custody + m.withdrawn + m.refunded_paid,
            "tokens are conserved"
        );
        assert!(m.booked <= m.cap, "DI8");

        if !full {
            return;
        }
        let start = v.window_start();
        for seq in start..=len {
            let dep = &m.deps[(seq - 1) as usize];
            let record = v.record(seq).expect("a record in the window");
            assert_eq!(
                (record.depositor, record.amount, record.time),
                (Model::user_bytes(dep.who), dep.amount, dep.time),
                "record {seq} overwritten"
            );
            assert_eq!(v.state(seq), Some(Model::base_state(dep)), "state of {seq}");
        }
        for seq in 1..=released.min(len) {
            assert!(Model::resolved(&m.deps[(seq - 1) as usize]));
        }
        for seq in released + 1..=len {
            assert!(seq >= start, "unresolved record {seq} left the window");
        }
        let decided_from = (m.cursor_to as u64 + 1).saturating_sub(128).max(1);
        for seq in decided_from..=m.cursor_to as u64 {
            let dep = &m.deps[(seq - 1) as usize];
            if dep.resynced {
                continue;
            }
            let want = match dep.rollup {
                Fate::Credited => 1,
                Fate::Parked => 2,
                Fate::Skipped => 3,
                Fate::Undecided => panic!("decided {seq} has no fate"),
            };
            assert_eq!(c.disposition(seq), want, "disposition of {seq}");
        }
    }

    fn drain(&mut self) {
        self.model.cap = BALANCE_CAP;
        self.model.now += 1_000;
        self.model.seats_free = true;
        self.model.usable = [true; USERS];
        self.apply(&Op::Mode(0));
        if (self.model.cursor_to as u64 + 1) < window_start(self.model.deps.len() as u64 + 1) {
            self.skip(false);
        }
        self.apply(&Op::Mode(1));
        while self.model.acked_to < self.model.deps.len() {
            let before = self.model.acked_to;
            self.ack(1, u16::MAX);
            assert!(self.model.acked_to > before);
        }
        let mut guard = 0;
        while self.model.cursor_to < self.model.deps.len() {
            let before = self.model.cursor_to;
            self.credit(8, false, 99);
            if self.model.cursor_to == before {
                self.apply(&Op::Mode(0));
                self.skip(false);
                self.apply(&Op::Mode(1));
                assert!(self.model.cursor_to > before, "the cursor stalled");
            }
            guard += 1;
            assert!(guard < 5_000, "the cursor stalled");
        }
        self.sweep(1, 0);
        self.model.in_transit = 0;
        self.model.custody += self.model.base_swept - self.model.landed;
        self.model.landed = self.model.base_swept;
        self.ack_sweep(0, 0);
        loop {
            let due = self
                .model
                .deps
                .iter()
                .position(|d| d.acked == Fate::Parked && !d.refunded);
            let Some(index) = due else { break };
            self.refund(0, 0);
            assert!(self.model.deps[index].refunded);
        }
        self.check(true);
        let m = &self.model;
        for (i, dep) in m.deps.iter().enumerate() {
            let swept_to_custody = matches!(dep.rollup, Fate::Credited | Fate::Skipped)
                && dep.acked == Fate::Credited
                && dep.swept
                && !dep.refunded;
            let refunded = dep.rollup == Fate::Parked
                && dep.acked == Fate::Parked
                && dep.refunded
                && !dep.swept;
            assert!(
                swept_to_custody || refunded,
                "deposit {} has no terminal fate",
                i + 1
            );
        }
        assert_eq!(m.released(), m.deps.len());
        assert_eq!(m.vault, 0);
        assert_eq!(m.in_transit, 0);
        assert_eq!(m.acked_sweep, m.passed_bound());
        assert_eq!(m.base_swept, m.passed_bound());
        assert_eq!(m.csur(), i128::from(m.donated) + i128::from(m.skipped()));
    }
}

fn run(ops: &[Op]) -> Tally {
    let mut rig = Rig::new();
    rig.check(true);
    for (n, op) in ops.iter().enumerate() {
        rig.apply(op);
        rig.check(n % 25 == 24);
    }
    rig.check(true);
    rig.tally.laps = u32::from(rig.model.deps.len() > 128);
    let before_drain = rig.tally;
    rig.drain();
    before_drain
}

fn decode(words: &[u32]) -> Vec<Op> {
    words.iter().map(|word| op_from(*word)).collect()
}

#[test]
fn the_random_runs_reach_the_hard_cases_often() {
    let strategy = prop::collection::vec(any::<u32>(), 1..=150);
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let mut total = Tally::default();
    let cases = 300;
    for _ in 0..cases {
        let words = strategy.new_tree(&mut runner).unwrap().current();
        total.add(run(&decode(&words)));
    }
    assert!(total.laps >= cases / 5, "{total:?}");
    assert!(total.full_refusals >= cases, "{total:?}");
    assert!(total.refunds >= cases, "{total:?}");
    assert!(total.paid_sweeps >= cases, "{total:?}");
    assert!(total.credits >= 3 * cases, "{total:?}");
    assert!(total.parks >= cases / 2, "{total:?}");
    assert!(total.stalls >= cases, "{total:?}");
    assert!(total.cap_stalls >= cases / 10, "{total:?}");
    assert!(total.gaps >= cases / 2, "{total:?}");
    assert!(total.skips >= cases / 6, "{total:?}");
    assert!(total.resyncs >= cases / 20, "{total:?}");
    assert!(total.stale_reads >= cases, "{total:?}");
    assert!(total.refused_calls >= 10 * cases, "{total:?}");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 5000, max_shrink_iters: 2000, ..ProptestConfig::default() })]

    #[test]
    fn random_interleavings_match_the_plain_struct_model(words in prop::collection::vec(any::<u32>(), 1..=150)) {
        run(&decode(&words));
    }
}

#[test]
fn a_hand_driven_run_fills_the_ring_laps_it_and_drains() {
    let mut rig = Rig::new();
    let mut ops = vec![Op::View {
        who: 2,
        usable: false,
    }];
    for _ in 0..4 {
        ops.push(Op::Deposit {
            who: 1,
            units: 4,
            repeat: 23,
        });
        ops.push(Op::Tick(100));
        for _ in 0..3 {
            ops.push(Op::Ack {
                kind: 1,
                pick: u16::MAX,
            });
        }
        for _ in 0..6 {
            ops.push(Op::Credit {
                count: 8,
                stale: false,
                bad_view: 99,
            });
        }
        ops.push(Op::Sweep { kind: 1, pick: 0 });
        for _ in 0..24 {
            ops.push(Op::Refund { kind: 0, pick: 0 });
        }
        ops.push(Op::Deposit {
            who: 2,
            units: 6,
            repeat: 23,
        });
    }
    for op in &ops {
        rig.apply(op);
        rig.check(true);
    }
    assert!(rig.model.deps.len() > 128, "the ring went around");
    rig.drain();
}

#[test]
fn a_record_the_base_chain_has_not_decided_is_never_credited_and_a_refundable_one_never() {
    let mut bytes = fresh_inbox();
    deposit(&mut bytes, 1, 10 * UNIT, 0).unwrap();
    let mut cursor = open_cursor();
    let early = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert!(early.steps().is_empty(), "record 1 is still pending");
    assert_eq!(cursor.next_seq(), 1);
    ack_all(&mut bytes, 1, 2);
    let parked = cursor
        .credit(&view(&bytes), ctx(100, 0, u64::MAX), 1, seated)
        .unwrap();
    assert_eq!(
        kinds(&parked),
        vec![(1, Decision::Park(ParkReason::Refundable))]
    );
    assert_eq!((cursor.credited_total(), parked.booked), (0, 0));
    assert_eq!(open(&mut bytes).refund(1).unwrap().depositor, who(1));
}
