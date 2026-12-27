//! The deposit inbox: a ring of numbered deposit records on the base chain, and the
//! rollup cursor that decides each number exactly once (`docs/next-layout/03-deposits.md`).
//!
//! The base chain decides first. Its admin marks each pending record either bound for
//! credit (state 1, whose tokens only a sweep moves, to custody) or refundable (state 2,
//! whose tokens only a refund moves, to the depositor), and neither mark ever changes to
//! the other. The cursor then reads that mark: it credits only a record bound for credit
//! and passes a refundable one, crediting nothing. So a record is credited to a seat or
//! refunded to its depositor, never both, whatever the admin signs and however old the
//! rollup's read of the inbox is: an older read shows a record pending, which the cursor
//! waits for, or shows the same mark.
//!
//! Both machines are pure. They read and write byte slices laid out as the deposits
//! document says, take token balances, seat lookups and the custody cap as
//! plain inputs, and return plain outcomes: an amount to credit to a depositor, an amount
//! to transfer to someone. Moving tokens and checking accounts belong to the caller. A
//! refused call changes no byte.

use crate::bytes::{get_array, put};
use crate::state::BALANCE_CAP;

/// Records the ring holds.
pub const INBOX_CAPACITY: u64 = 128;
/// Bytes of one record: depositor, amount, time.
pub const INBOX_RECORD_LEN: usize = 48;
/// Bytes of the inbox account.
pub const INBOX_LEN: usize = 6_368;
/// Bytes of the cursor account.
pub const CURSOR_LEN: usize = 88;
/// Seconds a record must have aged on the rollup clock before it is credited.
pub const FINAL_SECONDS: i64 = 60;
/// Records one credit call decides at most.
pub const MAX_CREDITS_PER_CALL: usize = 8;

const STATES_AT: usize = 192;
const RECORDS_AT: usize = 224;
const NEXT_SEQ_AT: usize = 16;
const SWEPT_SEQ_AT: usize = 24;
const CREDIT_ACK_AT: usize = 32;
const RELEASED_AT: usize = 40;
const DEPOSITED_AT: usize = 48;
const CREDITED_AT: usize = 56;
const REFUNDED_AT: usize = 64;
const SWEPT_TOTAL_AT: usize = 72;
const MIN_DEPOSIT_AT: usize = 80;
const CAPACITY_AT: usize = 88;
const FLAGS_AT: usize = 92;
const FLAG_OPEN: u32 = 1;

const CURSOR_NEXT_SEQ_AT: usize = 16;
const CURSOR_CREDITED_AT: usize = 24;
const CURSOR_ACKED_AT: usize = 32;
const CURSOR_ACK_SEEN_AT: usize = 40;
const CURSOR_MODE_AT: usize = 48;
const CURSOR_RESERVED_AT: usize = 49;
const CURSOR_DISP_AT: usize = 56;

const STATE_PENDING: u8 = 0;
const STATE_CREDITED: u8 = 1;
const STATE_REFUNDABLE: u8 = 2;
const STATE_REFUNDED: u8 = 3;

const DISP_NONE: u8 = 0;
const DISP_CREDITED: u8 = 1;
const DISP_PARKED: u8 = 2;

const MODE_CLOSED: u8 = 0;
const MODE_READS_INBOX: u8 = 1;

/// Why a call was refused; the names match the deposits document's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxRefusal {
    /// `base_deposit` while the open flag is clear.
    Closed,
    /// The amount is below the inbox minimum.
    DepositTooSmall,
    /// The ring has no slot whose record is resolved.
    Full,
    /// The acknowledged range is not `(credit_ack, next_seq - 1]`.
    AckRange,
    /// A disposition is not 1 or 2, the bytes are the wrong length or padded, or a record is
    /// not pending.
    DispositionInvalid,
    /// The sweep range is not `(swept_seq, credit_ack]`.
    SweepRange,
    /// The record is outside the window or not refundable.
    RefundNotDue,
    /// The cursor is behind the ring window: records it never decided were overwritten.
    Gap,
    /// A mode other than 0 or 1, or a credit call outside mode 1.
    ModeInvalid,
    /// The view the caller resolved is not the depositor's.
    ViewMismatch,
    /// The sweep acknowledgment is not monotone, exceeds credited, differs from the base
    /// read, or custody does not cover it.
    SweepMismatch,
    /// A credit call must name between 1 and `MAX_CREDITS_PER_CALL` records.
    CallSize,
    /// A counter would pass `u64::MAX`.
    Overflow,
    /// The bytes contradict each other, or are not the length of the layout.
    Corrupt,
    /// A skip while the cursor is in the window and its next record is not one bound for
    /// credit that it cannot credit now.
    NotStuck,
}

type Refusal<T> = Result<T, InboxRefusal>;

fn read_u64(bytes: &[u8], at: usize) -> Refusal<u64> {
    get_array(bytes, at)
        .map(u64::from_le_bytes)
        .ok_or(InboxRefusal::Corrupt)
}

fn write_u64(bytes: &mut [u8], at: usize, value: u64) -> Refusal<()> {
    put(bytes, at, &value.to_le_bytes()).ok_or(InboxRefusal::Corrupt)
}

fn read_u32(bytes: &[u8], at: usize) -> Refusal<u32> {
    get_array(bytes, at)
        .map(u32::from_le_bytes)
        .ok_or(InboxRefusal::Corrupt)
}

fn slot_of(seq: u64) -> Refusal<usize> {
    seq.checked_sub(1)
        .and_then(|zero_based| zero_based.checked_rem(INBOX_CAPACITY))
        .and_then(|slot| usize::try_from(slot).ok())
        .ok_or(InboxRefusal::Corrupt)
}

fn pair_position(slot: usize) -> Option<(usize, u32)> {
    let byte = slot.checked_div(4)?;
    let shift = u32::try_from(slot.checked_rem(4)?.checked_mul(2)?).ok()?;
    Some((byte, shift))
}

fn read_pair(bytes: &[u8], base: usize, slot: usize) -> Refusal<u8> {
    let (byte, shift) = pair_position(slot).ok_or(InboxRefusal::Corrupt)?;
    let at = base.checked_add(byte).ok_or(InboxRefusal::Corrupt)?;
    let value = bytes.get(at).ok_or(InboxRefusal::Corrupt)?;
    Ok(value.checked_shr(shift).ok_or(InboxRefusal::Corrupt)? & 3)
}

fn write_pair(bytes: &mut [u8], base: usize, slot: usize, value: u8) -> Refusal<()> {
    let (byte, shift) = pair_position(slot).ok_or(InboxRefusal::Corrupt)?;
    let at = base.checked_add(byte).ok_or(InboxRefusal::Corrupt)?;
    let cell = bytes.get_mut(at).ok_or(InboxRefusal::Corrupt)?;
    let mask = 3u8.checked_shl(shift).ok_or(InboxRefusal::Corrupt)?;
    let placed = (value & 3)
        .checked_shl(shift)
        .ok_or(InboxRefusal::Corrupt)?;
    *cell = (*cell & !mask) | placed;
    Ok(())
}

fn record_at(slot: usize) -> Refusal<usize> {
    slot.checked_mul(INBOX_RECORD_LEN)
        .and_then(|offset| offset.checked_add(RECORDS_AT))
        .ok_or(InboxRefusal::Corrupt)
}

/// One deposit record: who paid, how much, and the base clock when it was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboxRecord {
    pub depositor: [u8; 32],
    pub amount: u64,
    pub time: i64,
}

fn read_record(bytes: &[u8], slot: usize) -> Refusal<InboxRecord> {
    let at = record_at(slot)?;
    let end = at
        .checked_add(INBOX_RECORD_LEN)
        .ok_or(InboxRefusal::Corrupt)?;
    let raw = bytes.get(at..end).ok_or(InboxRefusal::Corrupt)?;
    let depositor: [u8; 32] = raw
        .get(..32)
        .and_then(|part| part.try_into().ok())
        .ok_or(InboxRefusal::Corrupt)?;
    let time: [u8; 8] = raw
        .get(40..48)
        .and_then(|part| part.try_into().ok())
        .ok_or(InboxRefusal::Corrupt)?;
    Ok(InboxRecord {
        depositor,
        amount: read_u64(raw, 32)?,
        time: i64::from_le_bytes(time),
    })
}

fn validate_inbox(bytes: &[u8]) -> Refusal<()> {
    if bytes.len() != INBOX_LEN {
        return Err(InboxRefusal::Corrupt);
    }
    let next_seq = read_u64(bytes, NEXT_SEQ_AT)?;
    let swept_seq = read_u64(bytes, SWEPT_SEQ_AT)?;
    let credit_ack = read_u64(bytes, CREDIT_ACK_AT)?;
    let released = read_u64(bytes, RELEASED_AT)?;
    let last = next_seq.checked_sub(1).ok_or(InboxRefusal::Corrupt)?;
    let held = last.checked_sub(released).ok_or(InboxRefusal::Corrupt)?;
    let ordered = released <= swept_seq && swept_seq <= credit_ack && credit_ack <= last;
    let flags = read_u32(bytes, FLAGS_AT)?;
    if !ordered
        || held > INBOX_CAPACITY
        || read_u32(bytes, CAPACITY_AT)? != 128
        || flags > FLAG_OPEN
    {
        return Err(InboxRefusal::Corrupt);
    }
    Ok(())
}

/// A read-only look at an inbox: what the rollup sees of the base account.
#[derive(Clone, Copy, Debug)]
pub struct InboxView<'a> {
    bytes: &'a [u8],
}

impl<'a> InboxView<'a> {
    /// Reads an inbox of exactly `INBOX_LEN` bytes whose counters agree with each other.
    pub fn new(bytes: &'a [u8]) -> Refusal<Self> {
        validate_inbox(bytes)?;
        Ok(Self { bytes })
    }

    fn field(&self, at: usize) -> u64 {
        read_u64(self.bytes, at).unwrap_or(0)
    }

    /// The sequence number the next deposit takes.
    pub fn next_seq(&self) -> u64 {
        self.field(NEXT_SEQ_AT)
    }

    /// Every record at or below this is swept or refunded.
    pub fn swept_seq(&self) -> u64 {
        self.field(SWEPT_SEQ_AT)
    }

    /// Records at or below this have a disposition.
    pub fn credit_ack(&self) -> u64 {
        self.field(CREDIT_ACK_AT)
    }

    /// Every record at or below this is resolved and its slot may be reused.
    pub fn released(&self) -> u64 {
        self.field(RELEASED_AT)
    }

    pub fn deposited_total(&self) -> u64 {
        self.field(DEPOSITED_AT)
    }

    pub fn credited_total(&self) -> u64 {
        self.field(CREDITED_AT)
    }

    pub fn refunded_total(&self) -> u64 {
        self.field(REFUNDED_AT)
    }

    pub fn swept_total(&self) -> u64 {
        self.field(SWEPT_TOTAL_AT)
    }

    pub fn min_deposit(&self) -> u64 {
        self.field(MIN_DEPOSIT_AT)
    }

    pub fn is_open(&self) -> bool {
        read_u32(self.bytes, FLAGS_AT).unwrap_or(0) & FLAG_OPEN != 0
    }

    /// The smallest sequence number whose slot still holds its own record.
    pub fn window_start(&self) -> u64 {
        self.next_seq().saturating_sub(INBOX_CAPACITY).max(1)
    }

    fn in_window(&self, seq: u64) -> bool {
        seq >= self.window_start() && seq < self.next_seq()
    }

    /// The state of record `seq` (0 pending, 1 credited, 2 refundable, 3 refunded), or
    /// `None` outside the window.
    pub fn state(&self, seq: u64) -> Option<u8> {
        if !self.in_window(seq) {
            return None;
        }
        read_pair(self.bytes, STATES_AT, slot_of(seq).ok()?).ok()
    }

    /// Record `seq`, or `None` outside the window.
    pub fn record(&self, seq: u64) -> Option<InboxRecord> {
        if !self.in_window(seq) {
            return None;
        }
        read_record(self.bytes, slot_of(seq).ok()?).ok()
    }
}

/// The base-chain inbox over its account bytes. The 16-byte header and the key fields are
/// the loader's and are never written here.
pub struct Inbox<'a> {
    bytes: &'a mut [u8],
}

impl<'a> Inbox<'a> {
    /// Starts an empty, closed inbox in zeroed counters: `next_seq` 1, capacity 128.
    pub fn init(bytes: &'a mut [u8], min_deposit: u64) -> Refusal<Self> {
        if bytes.len() != INBOX_LEN || min_deposit == 0 || read_u64(bytes, NEXT_SEQ_AT)? != 0 {
            return Err(InboxRefusal::Corrupt);
        }
        write_u64(bytes, NEXT_SEQ_AT, 1)?;
        write_u64(bytes, MIN_DEPOSIT_AT, min_deposit)?;
        bytes
            .get_mut(CAPACITY_AT..CAPACITY_AT.checked_add(4).ok_or(InboxRefusal::Corrupt)?)
            .ok_or(InboxRefusal::Corrupt)?
            .copy_from_slice(&128u32.to_le_bytes());
        Self::open(bytes)
    }

    /// Reads an inbox whose counters agree with each other.
    pub fn open(bytes: &'a mut [u8]) -> Refusal<Self> {
        validate_inbox(bytes)?;
        Ok(Self { bytes })
    }

    pub fn view(&self) -> InboxView<'_> {
        InboxView { bytes: self.bytes }
    }

    /// `configure_inbox`: sets the open flag and the minimum deposit (at least 1).
    pub fn configure(&mut self, open: bool, min_deposit: u64) -> Refusal<()> {
        if min_deposit == 0 {
            return Err(InboxRefusal::DepositTooSmall);
        }
        write_u64(self.bytes, MIN_DEPOSIT_AT, min_deposit)?;
        let flags: u32 = open.into();
        self.bytes
            .get_mut(FLAGS_AT..FLAGS_AT.checked_add(4).ok_or(InboxRefusal::Corrupt)?)
            .ok_or(InboxRefusal::Corrupt)?
            .copy_from_slice(&flags.to_le_bytes());
        Ok(())
    }

    /// `base_deposit`, after the caller has moved the tokens: appends a pending record and
    /// returns its sequence number. Refuses closed, below the minimum, then a full ring.
    pub fn deposit(&mut self, depositor: [u8; 32], amount: u64, time: i64) -> Refusal<u64> {
        let view = self.view();
        if !view.is_open() {
            return Err(InboxRefusal::Closed);
        }
        if amount < view.min_deposit() {
            return Err(InboxRefusal::DepositTooSmall);
        }
        let seq = view.next_seq();
        let occupied = seq
            .checked_sub(view.released())
            .ok_or(InboxRefusal::Corrupt)?;
        if occupied > INBOX_CAPACITY {
            return Err(InboxRefusal::Full);
        }
        let deposited = view
            .deposited_total()
            .checked_add(amount)
            .ok_or(InboxRefusal::Overflow)?;
        let next = seq.checked_add(1).ok_or(InboxRefusal::Overflow)?;
        let slot = slot_of(seq)?;
        let at = record_at(slot)?;
        let end = at
            .checked_add(INBOX_RECORD_LEN)
            .ok_or(InboxRefusal::Corrupt)?;
        let cell = self.bytes.get_mut(at..end).ok_or(InboxRefusal::Corrupt)?;
        let (who, rest) = cell.split_at_mut_checked(32).ok_or(InboxRefusal::Corrupt)?;
        let (paid, when) = rest.split_at_mut_checked(8).ok_or(InboxRefusal::Corrupt)?;
        who.copy_from_slice(&depositor);
        paid.copy_from_slice(&amount.to_le_bytes());
        when.copy_from_slice(&time.to_le_bytes());
        write_pair(self.bytes, STATES_AT, slot, STATE_PENDING)?;
        write_u64(self.bytes, DEPOSITED_AT, deposited)?;
        write_u64(self.bytes, NEXT_SEQ_AT, next)?;
        Ok(seq)
    }

    /// `ack_inbox`: records `credit_ack + 1 ..= to_seq` take the dispositions, two bits
    /// each, low pair first: 1 bound for credit, whose tokens only a sweep moves, or 2
    /// refundable, whose tokens only a refund moves. Returns the amount added to
    /// `credited_total`. A disposition is the admin's choice, made before the rollup
    /// decides the record; this checks the range, the shape and that every record was
    /// still pending, so no mark is ever changed.
    pub fn acknowledge(&mut self, to_seq: u64, dispositions: &[u8]) -> Refusal<u64> {
        let view = self.view();
        let credit_ack = view.credit_ack();
        let last = view
            .next_seq()
            .checked_sub(1)
            .ok_or(InboxRefusal::Corrupt)?;
        if to_seq <= credit_ack || to_seq > last {
            return Err(InboxRefusal::AckRange);
        }
        let span = to_seq
            .checked_sub(credit_ack)
            .and_then(|span| usize::try_from(span).ok())
            .ok_or(InboxRefusal::Corrupt)?;
        let expected = span
            .checked_add(3)
            .and_then(|padded| padded.checked_div(4))
            .ok_or(InboxRefusal::Corrupt)?;
        if dispositions.len() != expected {
            return Err(InboxRefusal::DispositionInvalid);
        }
        let padding_from = span;
        let padding_to = expected.checked_mul(4).ok_or(InboxRefusal::Corrupt)?;
        for pair in padding_from..padding_to {
            if read_pair(dispositions, 0, pair)? != 0 {
                return Err(InboxRefusal::DispositionInvalid);
            }
        }
        let mut added = 0u64;
        for (pair, seq) in
            (credit_ack.checked_add(1).ok_or(InboxRefusal::Corrupt)?..=to_seq).enumerate()
        {
            let value = read_pair(dispositions, 0, pair)?;
            let pending = view.state(seq) == Some(STATE_PENDING);
            if !pending || (value != STATE_CREDITED && value != STATE_REFUNDABLE) {
                return Err(InboxRefusal::DispositionInvalid);
            }
            if value == STATE_CREDITED {
                let amount = view.record(seq).ok_or(InboxRefusal::Corrupt)?.amount;
                added = added.checked_add(amount).ok_or(InboxRefusal::Corrupt)?;
            }
        }
        let credited = view
            .credited_total()
            .checked_add(added)
            .ok_or(InboxRefusal::Corrupt)?;
        for (pair, seq) in
            (credit_ack.checked_add(1).ok_or(InboxRefusal::Corrupt)?..=to_seq).enumerate()
        {
            let value = read_pair(dispositions, 0, pair)?;
            write_pair(self.bytes, STATES_AT, slot_of(seq)?, value)?;
        }
        write_u64(self.bytes, CREDITED_AT, credited)?;
        write_u64(self.bytes, CREDIT_ACK_AT, to_seq)?;
        Ok(added)
    }

    /// `sweep_inbox`: covers `swept_seq + 1 ..= upto_seq`, returns the sum of the credited
    /// records in it (the amount to move from the vault to the sweep destination), and
    /// advances `released`.
    pub fn sweep(&mut self, upto_seq: u64) -> Refusal<u64> {
        let view = self.view();
        let swept_seq = view.swept_seq();
        if upto_seq <= swept_seq || upto_seq > view.credit_ack() {
            return Err(InboxRefusal::SweepRange);
        }
        let mut amount = 0u64;
        for seq in swept_seq.checked_add(1).ok_or(InboxRefusal::Corrupt)?..=upto_seq {
            if view.state(seq).ok_or(InboxRefusal::Corrupt)? == STATE_CREDITED {
                let paid = view.record(seq).ok_or(InboxRefusal::Corrupt)?.amount;
                amount = amount.checked_add(paid).ok_or(InboxRefusal::Corrupt)?;
            }
        }
        let swept_total = view
            .swept_total()
            .checked_add(amount)
            .ok_or(InboxRefusal::Corrupt)?;
        write_u64(self.bytes, SWEPT_SEQ_AT, upto_seq)?;
        write_u64(self.bytes, SWEPT_TOTAL_AT, swept_total)?;
        self.advance_released()?;
        Ok(amount)
    }

    /// `refund_deposit`: record `seq` must be refundable. Returns the record, whose
    /// depositor is the payee and whose amount is the payment; the state becomes refunded
    /// so it can be paid once.
    pub fn refund(&mut self, seq: u64) -> Refusal<InboxRecord> {
        let view = self.view();
        if view.state(seq) != Some(STATE_REFUNDABLE) {
            return Err(InboxRefusal::RefundNotDue);
        }
        let record = view.record(seq).ok_or(InboxRefusal::Corrupt)?;
        let refunded = view
            .refunded_total()
            .checked_add(record.amount)
            .ok_or(InboxRefusal::Corrupt)?;
        write_pair(self.bytes, STATES_AT, slot_of(seq)?, STATE_REFUNDED)?;
        write_u64(self.bytes, REFUNDED_AT, refunded)?;
        self.advance_released()?;
        Ok(record)
    }

    fn resolved(&self, seq: u64) -> bool {
        let view = self.view();
        match view.state(seq) {
            Some(STATE_REFUNDED) => true,
            Some(STATE_CREDITED) => seq <= view.swept_seq(),
            _ => false,
        }
    }

    fn advance_released(&mut self) -> Refusal<()> {
        let credit_ack = self.view().credit_ack();
        let mut released = self.view().released();
        while released < credit_ack {
            let next = released.checked_add(1).ok_or(InboxRefusal::Corrupt)?;
            if !self.resolved(next) {
                break;
            }
            released = next;
        }
        write_u64(self.bytes, RELEASED_AT, released)?;
        let swept_seq = self.view().swept_seq();
        write_u64(self.bytes, SWEPT_SEQ_AT, swept_seq.max(released))
    }
}

/// What the caller found when it looked for the depositor's seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatLookup {
    /// No view, a schema-0 view, a malformed view, or one owned by someone else.
    Unusable,
    /// The depositor has a seat; it can be credited.
    Seated,
    /// A usable view without a seat. `seat_free` says whether taking one would succeed.
    Unseated { seat_free: bool },
}

/// Why a record is not credited. `Refundable` is a record the base chain marked for a
/// refund, which the cursor passes; every other reason holds a record bound for credit
/// that the cursor cannot credit now, where it waits. Logged by the caller, never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkReason {
    NoView,
    Cap,
    NoSeat,
    SeatTooSmall,
    Refundable,
}

impl ParkReason {
    /// Whether a record bound for credit that parks for this reason waits on its depositor
    /// or on a seat, not on the custody cap: no usable view, too small to take a seat, or
    /// no seat free. Such a record leaves the queue for its depositor's claim
    /// (`Cursor::claim`), so it never holds up the records behind it.
    pub fn claimable(self) -> bool {
        matches!(
            self,
            ParkReason::NoView | ParkReason::SeatTooSmall | ParkReason::NoSeat
        )
    }
}

/// The decision for one record. A parked record changes no seat, no meter and no total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Credit the record's amount to the depositor's seat, taking a seat first when
    /// `takes_seat`.
    Credit {
        takes_seat: bool,
    },
    Park(ParkReason),
}

/// One decided record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditStep {
    pub seq: u64,
    pub depositor: [u8; 32],
    pub amount: u64,
    pub decision: Decision,
}

const NO_STEP: CreditStep = CreditStep {
    seq: 0,
    depositor: [0; 32],
    amount: 0,
    decision: Decision::Park(ParkReason::NoView),
};

/// The records one `Cursor::credit` call decided, and the meter's `booked` after them.
/// `stalled` is why the call stopped at a record bound for credit, when it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditBatch {
    steps: [CreditStep; MAX_CREDITS_PER_CALL],
    len: usize,
    pub booked: u64,
    pub stalled: Option<ParkReason>,
}

impl CreditBatch {
    pub fn steps(&self) -> &[CreditStep] {
        self.steps.get(..self.len).unwrap_or(&[])
    }
}

/// What a credit call needs from the rollup besides the inbox: its clock, the meter and
/// the seat rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditContext {
    pub now: i64,
    pub booked: u64,
    pub cap: u64,
    pub min_seat_deposit: u64,
}

/// The rollup cursor: the one ledger that decides each inbox sequence number once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    next_seq: u64,
    credited_total: u64,
    swept_acked_total: u64,
    ack_seen: u64,
    mode: u8,
    disp: [u8; 32],
}

impl Default for Cursor {
    fn default() -> Self {
        Self::new()
    }
}

impl Cursor {
    /// A cursor that has decided nothing and is closed.
    pub const fn new() -> Self {
        Self {
            next_seq: 1,
            credited_total: 0,
            swept_acked_total: 0,
            ack_seen: 0,
            mode: MODE_CLOSED,
            disp: [0; 32],
        }
    }

    /// The closed cursor for `inbox`. No cursor decided a record before it, so it decides
    /// first record 1: a record the base chain marked bound for credit before the cursor
    /// existed is still credited to its seat, swept or not, and one marked refundable or
    /// refunded is passed; nothing is forfeit. Once the ring has lapped, a record whose
    /// slot holds a later one was released, refunded or swept: when every such record was
    /// refunded, nothing before the window is owed to a seat and the cursor starts at the
    /// window (`InboxView::window_start`); otherwise it starts at record 1, behind the
    /// window, where every credit is `Gap` until `skip` moves it past those records and
    /// counts what they were bound for. An inbox that has swept more than it credited is
    /// `Corrupt`.
    pub fn starting_at(inbox: &InboxView<'_>) -> Refusal<Self> {
        if inbox.swept_total() > inbox.credited_total() {
            return Err(InboxRefusal::Corrupt);
        }
        let start = inbox.window_start();
        if start == 1 || credited_before_window(inbox)? != 0 {
            return Ok(Self::new());
        }
        Ok(Self {
            next_seq: start,
            ..Self::new()
        })
    }

    /// Reads the 88 bytes of a cursor account. The 16-byte header is not read.
    pub fn read(bytes: &[u8]) -> Refusal<Self> {
        if bytes.len() != CURSOR_LEN {
            return Err(InboxRefusal::Corrupt);
        }
        let reserved = bytes
            .get(CURSOR_RESERVED_AT..CURSOR_DISP_AT)
            .ok_or(InboxRefusal::Corrupt)?;
        let disp: [u8; 32] = bytes
            .get(CURSOR_DISP_AT..CURSOR_LEN)
            .and_then(|part| part.try_into().ok())
            .ok_or(InboxRefusal::Corrupt)?;
        let mode = *bytes.get(CURSOR_MODE_AT).ok_or(InboxRefusal::Corrupt)?;
        let cursor = Self {
            next_seq: read_u64(bytes, CURSOR_NEXT_SEQ_AT)?,
            credited_total: read_u64(bytes, CURSOR_CREDITED_AT)?,
            swept_acked_total: read_u64(bytes, CURSOR_ACKED_AT)?,
            ack_seen: read_u64(bytes, CURSOR_ACK_SEEN_AT)?,
            mode,
            disp,
        };
        let reserved_clear = reserved.iter().all(|byte| *byte == 0);
        if mode > MODE_READS_INBOX {
            return Err(InboxRefusal::ModeInvalid);
        }
        if cursor.next_seq == 0
            || cursor.swept_acked_total > cursor.credited_total
            || !reserved_clear
        {
            return Err(InboxRefusal::Corrupt);
        }
        Ok(cursor)
    }

    /// Writes the 72 bytes after the header and leaves the header alone.
    pub fn write(&self, bytes: &mut [u8]) -> Refusal<()> {
        if bytes.len() != CURSOR_LEN {
            return Err(InboxRefusal::Corrupt);
        }
        write_u64(bytes, CURSOR_NEXT_SEQ_AT, self.next_seq)?;
        write_u64(bytes, CURSOR_CREDITED_AT, self.credited_total)?;
        write_u64(bytes, CURSOR_ACKED_AT, self.swept_acked_total)?;
        write_u64(bytes, CURSOR_ACK_SEEN_AT, self.ack_seen)?;
        *bytes.get_mut(CURSOR_MODE_AT).ok_or(InboxRefusal::Corrupt)? = self.mode;
        bytes
            .get_mut(CURSOR_RESERVED_AT..CURSOR_DISP_AT)
            .ok_or(InboxRefusal::Corrupt)?
            .fill(0);
        bytes
            .get_mut(CURSOR_DISP_AT..CURSOR_LEN)
            .ok_or(InboxRefusal::Corrupt)?
            .copy_from_slice(&self.disp);
        Ok(())
    }

    /// The next sequence number to decide; every number below it has a disposition.
    pub const fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Sum of the amounts of the records bound for credit below `next_seq`: those credited
    /// to seats or to their depositors' claims, and those a move to the ring window's start
    /// passed unread.
    pub const fn credited_total(&self) -> u64 {
        self.credited_total
    }

    /// The part of `credited_total` whose tokens reached custody and were acknowledged.
    pub const fn swept_acked_total(&self) -> u64 {
        self.swept_acked_total
    }

    /// The highest `credit_ack` this cursor has seen.
    pub const fn ack_seen(&self) -> u64 {
        self.ack_seen
    }

    pub const fn mode(&self) -> u8 {
        self.mode
    }

    /// Credited and not yet acknowledged as swept.
    pub const fn unswept(&self) -> u64 {
        self.credited_total.saturating_sub(self.swept_acked_total)
    }

    /// The latest disposition written for the slot of `seq`: 0 none, 1 credited to a seat
    /// or to its depositor's claim, 2 passed as refundable. 3 reads as a disposition and
    /// no call writes it.
    pub fn disposition(&self, seq: u64) -> u8 {
        slot_of(seq)
            .and_then(|slot| read_pair(&self.disp, 0, slot))
            .unwrap_or(DISP_NONE)
    }

    /// `set_inbox_mode_v4`: 0 closed or 1 reads the inbox; 2 is reserved and refused.
    pub fn set_mode(&mut self, mode: u8) -> Refusal<()> {
        if mode > MODE_READS_INBOX {
            return Err(InboxRefusal::ModeInvalid);
        }
        self.mode = mode;
        Ok(())
    }

    /// `inbox_credit_v4`: decides up to `count` records from `next_seq` in order, each
    /// exactly once, by the mark the base chain gave it. A record bound for credit is
    /// credited when `lookup` and the cap allow; a refundable or refunded one is passed,
    /// crediting nothing, without a lookup. `lookup` finds the seat for a record's
    /// depositor and is told the records already decided in this call, so the same owner
    /// twice sees the first credit. A lookup error fails the whole call. Nothing is
    /// written on any refusal.
    ///
    /// Stops without error at the first record the base chain has not marked, at the
    /// first that is not final on `ctx.now`, and at the first bound for credit that it
    /// cannot credit now, which waits there (`CreditBatch::stalled`) and is decided by a
    /// later call, by `claim` or by `skip`. A cursor behind the ring window is `Gap`.
    pub fn credit<F>(
        &mut self,
        inbox: &InboxView<'_>,
        ctx: CreditContext,
        count: usize,
        mut lookup: F,
    ) -> Refusal<CreditBatch>
    where
        F: FnMut(&InboxRecord, &[CreditStep]) -> Refusal<SeatLookup>,
    {
        if self.mode != MODE_READS_INBOX {
            return Err(InboxRefusal::ModeInvalid);
        }
        if count == 0 || count > MAX_CREDITS_PER_CALL {
            return Err(InboxRefusal::CallSize);
        }
        let mut next = *self;
        next.ack_seen = next.ack_seen.max(inbox.credit_ack());
        if next.next_seq < inbox.window_start() {
            return Err(InboxRefusal::Gap);
        }
        let mut batch = CreditBatch {
            steps: [NO_STEP; MAX_CREDITS_PER_CALL],
            len: 0,
            booked: ctx.booked,
            stalled: None,
        };
        for _ in 0..count {
            let Some((seq, record)) = next.marked(inbox, ctx.now)? else {
                break;
            };
            let decision = match inbox.state(seq) {
                Some(STATE_CREDITED) => {
                    let seat = lookup(&record, batch.steps())?;
                    decide(&record, seat, batch.booked, &ctx)
                }
                Some(STATE_REFUNDABLE | STATE_REFUNDED) => Decision::Park(ParkReason::Refundable),
                _ => return Err(InboxRefusal::Corrupt),
            };
            match decision {
                Decision::Credit { .. } => {
                    batch.booked = batch
                        .booked
                        .checked_add(record.amount)
                        .ok_or(InboxRefusal::Overflow)?;
                    next.pass_bound(seq, record.amount, DISP_CREDITED)?;
                }
                Decision::Park(ParkReason::Refundable) => next.pass(seq, DISP_PARKED)?,
                Decision::Park(reason) => {
                    batch.stalled = Some(reason);
                    break;
                }
            }
            let slot = batch
                .steps
                .get_mut(batch.len)
                .ok_or(InboxRefusal::CallSize)?;
            *slot = CreditStep {
                seq,
                depositor: record.depositor,
                amount: record.amount,
                decision,
            };
            batch.len = batch.len.checked_add(1).ok_or(InboxRefusal::CallSize)?;
        }
        *self = next;
        Ok(batch)
    }

    /// `inbox_claim_v4`, in mode 1 only (`ModeInvalid`): takes the next record off the
    /// queue when it is marked bound for credit, final on `ctx.now`, and parks only for a
    /// reason `ParkReason::claimable` names, as `lookup` and the cap find it now. Its
    /// amount goes to its depositor's claim instead of a seat: counted in `credited_total`
    /// as a credit is, so the caller books it in the meter, and returned with the reason.
    /// A record the cap stops, one that can be credited, and anything else is `NotStuck`;
    /// a cursor behind the ring window is `Gap`. Nothing is written on any refusal.
    pub fn claim<F>(
        &mut self,
        inbox: &InboxView<'_>,
        ctx: CreditContext,
        lookup: F,
    ) -> Refusal<(InboxRecord, ParkReason)>
    where
        F: FnOnce(&InboxRecord) -> Refusal<SeatLookup>,
    {
        if self.mode != MODE_READS_INBOX {
            return Err(InboxRefusal::ModeInvalid);
        }
        let mut next = *self;
        next.ack_seen = next.ack_seen.max(inbox.credit_ack());
        if next.next_seq < inbox.window_start() {
            return Err(InboxRefusal::Gap);
        }
        let Some((seq, record)) = next.marked(inbox, ctx.now)? else {
            return Err(InboxRefusal::NotStuck);
        };
        if inbox.state(seq) != Some(STATE_CREDITED) {
            return Err(InboxRefusal::NotStuck);
        }
        let seat = lookup(&record)?;
        let reason = match decide(&record, seat, ctx.booked, &ctx) {
            Decision::Park(reason) if reason.claimable() => reason,
            _ => return Err(InboxRefusal::NotStuck),
        };
        if past_cap(record.amount, ctx.booked, &ctx) {
            return Err(InboxRefusal::NotStuck);
        }
        next.pass_bound(seq, record.amount, DISP_CREDITED)?;
        *self = next;
        Ok((record, reason))
    }

    /// `inbox_skip_v4`, in mode 0 only (`ModeInvalid`), the way out of the two states no
    /// credit call leaves. A cursor behind the ring window moves to the window's start,
    /// counting the records bound for credit it never saw, whose bytes the ring no longer
    /// holds, as credited, and returns `None`. Otherwise the next record must be marked
    /// bound for credit, final on `ctx.now`, and still not creditable as `lookup` finds it
    /// now, for a reason that is the depositor's (`NoView`, `SeatTooSmall`): it leaves the
    /// queue for its depositor's claim as `claim` takes one, counted in `credited_total`
    /// for the caller to book, and is returned, so a skip never forfeits a deposit. A
    /// record that waits only on the cap or on a seat freeing clears without a skip, and
    /// one the cap would stop on its way to the claim waits for the cap to rise: both are
    /// `NotStuck`, as is anything else. Nothing is written on any refusal.
    pub fn skip<F>(
        &mut self,
        inbox: &InboxView<'_>,
        ctx: CreditContext,
        lookup: F,
    ) -> Refusal<Option<InboxRecord>>
    where
        F: FnOnce(&InboxRecord) -> Refusal<SeatLookup>,
    {
        if self.mode != MODE_CLOSED {
            return Err(InboxRefusal::ModeInvalid);
        }
        let mut next = *self;
        next.ack_seen = next.ack_seen.max(inbox.credit_ack());
        let window_start = inbox.window_start();
        if next.next_seq < window_start {
            let before_window = credited_before_window(inbox)?;
            if before_window < next.credited_total {
                return Err(InboxRefusal::Corrupt);
            }
            next.credited_total = before_window;
            next.next_seq = window_start;
            *self = next;
            return Ok(None);
        }
        let Some((seq, record)) = next.marked(inbox, ctx.now)? else {
            return Err(InboxRefusal::NotStuck);
        };
        if inbox.state(seq) != Some(STATE_CREDITED) {
            return Err(InboxRefusal::NotStuck);
        }
        let seat = lookup(&record)?;
        let depositors = matches!(
            decide(&record, seat, ctx.booked, &ctx),
            Decision::Park(ParkReason::NoView | ParkReason::SeatTooSmall)
        );
        if !depositors || past_cap(record.amount, ctx.booked, &ctx) {
            return Err(InboxRefusal::NotStuck);
        }
        next.pass_bound(seq, record.amount, DISP_CREDITED)?;
        *self = next;
        Ok(Some(record))
    }

    /// The next record, when the base chain has marked it and it is final on `now`.
    fn marked(&self, inbox: &InboxView<'_>, now: i64) -> Refusal<Option<(u64, InboxRecord)>> {
        let seq = self.next_seq;
        if seq > inbox.credit_ack() {
            return Ok(None);
        }
        let record = inbox.record(seq).ok_or(InboxRefusal::Corrupt)?;
        let final_at = i128::from(record.time)
            .checked_add(i128::from(FINAL_SECONDS))
            .ok_or(InboxRefusal::Overflow)?;
        Ok((i128::from(now) >= final_at).then_some((seq, record)))
    }

    /// Passes record `seq`, bound for credit, adding `amount` to `credited_total`.
    fn pass_bound(&mut self, seq: u64, amount: u64, disp: u8) -> Refusal<()> {
        self.credited_total = self
            .credited_total
            .checked_add(amount)
            .ok_or(InboxRefusal::Overflow)?;
        self.pass(seq, disp)
    }

    fn pass(&mut self, seq: u64, disp: u8) -> Refusal<()> {
        write_pair(&mut self.disp, 0, slot_of(seq)?, disp)?;
        self.next_seq = seq.checked_add(1).ok_or(InboxRefusal::Overflow)?;
        Ok(())
    }

    /// `acknowledge_sweep_v4`: records that the base chain's `swept_total` has reached
    /// custody. In mode 1 `inbox_swept_total` is the base read and must equal the value;
    /// in mode 0 it is ignored and the coverage check alone guards the statement. Equal
    /// to the stored value is a successful no-op.
    ///
    /// `custody` and `booked` are the meter's and custody's current figures. The check is
    /// `custody + (credited_total - swept_total) >= booked`: coverage, not a delivery
    /// receipt.
    pub fn acknowledge_sweep(
        &mut self,
        swept_total: u64,
        inbox_swept_total: Option<u64>,
        custody: u64,
        booked: u64,
    ) -> Refusal<()> {
        if swept_total < self.swept_acked_total || swept_total > self.credited_total {
            return Err(InboxRefusal::SweepMismatch);
        }
        if self.mode == MODE_READS_INBOX {
            let seen = inbox_swept_total.ok_or(InboxRefusal::SweepMismatch)?;
            if swept_total != seen {
                return Err(InboxRefusal::SweepMismatch);
            }
        }
        if swept_total == self.swept_acked_total {
            return Ok(());
        }
        let still_unswept = self
            .credited_total
            .checked_sub(swept_total)
            .ok_or(InboxRefusal::SweepMismatch)?;
        let covered = u128::from(custody)
            .checked_add(u128::from(still_unswept))
            .ok_or(InboxRefusal::Overflow)?;
        if covered < u128::from(booked) {
            return Err(InboxRefusal::SweepMismatch);
        }
        self.swept_acked_total = swept_total;
        Ok(())
    }
}

/// What the base chain marked bound for credit before the ring's window: its credited
/// total less the records bound for credit the window still holds.
fn credited_before_window(inbox: &InboxView<'_>) -> Refusal<u64> {
    let mut in_window = 0u64;
    for seq in inbox.window_start()..=inbox.credit_ack() {
        if inbox.state(seq) == Some(STATE_CREDITED) {
            let amount = inbox.record(seq).ok_or(InboxRefusal::Corrupt)?.amount;
            in_window = in_window.checked_add(amount).ok_or(InboxRefusal::Corrupt)?;
        }
    }
    inbox
        .credited_total()
        .checked_sub(in_window)
        .ok_or(InboxRefusal::Corrupt)
}

/// Whether booking `amount` on top of `booked` passes the custody cap or a balance's limit.
fn past_cap(amount: u64, booked: u64, ctx: &CreditContext) -> bool {
    let after = u128::from(booked).saturating_add(u128::from(amount));
    after > u128::from(ctx.cap) || after > u128::from(BALANCE_CAP)
}

fn decide(record: &InboxRecord, seat: SeatLookup, booked: u64, ctx: &CreditContext) -> Decision {
    if seat == SeatLookup::Unusable {
        return Decision::Park(ParkReason::NoView);
    }
    if past_cap(record.amount, booked, ctx) {
        return Decision::Park(ParkReason::Cap);
    }
    match seat {
        SeatLookup::Unusable => Decision::Park(ParkReason::NoView),
        SeatLookup::Seated => Decision::Credit { takes_seat: false },
        SeatLookup::Unseated { seat_free } => {
            if record.amount < ctx.min_seat_deposit {
                Decision::Park(ParkReason::SeatTooSmall)
            } else if !seat_free {
                Decision::Park(ParkReason::NoSeat)
            } else {
                Decision::Credit { takes_seat: true }
            }
        }
    }
}
