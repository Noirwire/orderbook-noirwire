//! A cursor left behind the records the inbox still keeps refuses a claim of a stuck
//! deposit, as it refuses a credit, and changes nothing.

use noirwire_orderbook_engine::*;

const UNIT: u64 = 1_000_000;
const FOUR_CREDITED: u8 = 0b0101_0101;

#[test]
fn a_cursor_behind_the_kept_records_claims_nothing() {
    let mut bytes = vec![0u8; INBOX_LEN];
    let mut inbox = Inbox::init(&mut bytes, UNIT).unwrap();
    inbox.configure(true, UNIT).unwrap();
    for _ in 0..INBOX_CAPACITY {
        inbox.deposit([1; 32], UNIT, 100).unwrap();
    }
    let credited = vec![FOUR_CREDITED; INBOX_CAPACITY as usize / 4];
    inbox.acknowledge(INBOX_CAPACITY, &credited).unwrap();
    inbox.sweep(INBOX_CAPACITY).unwrap();
    inbox.deposit([1; 32], UNIT, 100).unwrap();

    let mut cursor = Cursor::new();
    cursor.set_mode(1).unwrap();
    let before = cursor;
    let context = CreditContext {
        now: 1_000,
        booked: 0,
        cap: 1 << 40,
        min_seat_deposit: UNIT,
    };
    let view = InboxView::new(&bytes).unwrap();
    let claimed = cursor.claim(&view, context, |_| Ok(SeatLookup::Seated));
    assert_eq!(claimed.err(), Some(InboxRefusal::Gap));
    assert!(cursor == before);
}
