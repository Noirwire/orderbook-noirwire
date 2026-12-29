//! Take profits and stop losses on the next layout
//! (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, sections 6, 7, 10 and 12).
//!
//! A record is a slot of kind exit on the seat's home page. It sits on its position's
//! list, which an inline slot's bucket in the sidecar row heads, and an overflow
//! position's body, and while it is armed it has one entry in the market's trigger heap.
//! A record that covers an order's fills and has nothing to close yet is parked instead:
//! it keeps its heap place and its tie but holds no entry, so no pass ever spends work on
//! it, and a fill of its order that gives it lots arms it. The heap names a record by its
//! handle and never owns it, so every heap entry is checked against its record before it
//! is acted on.
//!
//! A position, inline or in the pool, carries at most `EXIT_LIMIT` exits of any mix of
//! kinds, each on the whole position, on a fixed number of its lots, or on a share of
//! what an order it rode on fills. Its first take profit and its first stop loss take the
//! position's two places, which are always there for them; every other exit is best
//! effort, and needs a free slot on the home page and a heap entry beyond the two each
//! ledger seat keeps (`TriggerHeap::best_effort_room`). An overflow position that lists an
//! exit keeps its pool slot however empty it is, and gives it back with its last record.
//! Everything that depends on the seat's position or records is a refusal the caller
//! reports privately; only a spec that contradicts itself, or bytes that contradict each
//! other, are errors.

use crate::book::{crosses, parent_rests};
use crate::bytes::{get_array, put};
use crate::error::{EngineError, EngineResult};
use crate::journal::Journal;
use crate::margin::MarketRisk;
use crate::math::increment;
use crate::orders::{
    attempt_place, place_journal_entries, Fill, Fills, MinimumNotional, NewOrder, OrderType,
    PlaceOutcome, Trading, FILL_UNITS, HOLD_UNITS, STEP_UNITS,
};
use crate::overflow::{
    read_handle, wide_of, write_handle, At, ExitList, ListHead, OverflowStore, MAX_POSITIONS,
};
use crate::pool::{
    ExitHandle, ExitKind, Handle, PoolHeader, PoolSlot, POOL_BODY_SIZE, POOL_HEADER_SIZE,
    POOL_KIND_EXIT, POOL_SLOT_SIZE, SLOT_LIVE,
};
use crate::seats::{owned_seat, Env};
use crate::snapshot::SeatSnapshot;
use crate::state::{
    Book, BookHeader, LedgerMut, MarketKind, MarketMut, MarketParams, Order, Seat, Side, Trader,
    MAX_FILLS, MAX_OPEN_ORDERS, MAX_PRICE, MAX_SKIPS, STATUS_PAUSED,
};
use crate::trigger_heap::{
    HeapAudited, HeapEntry, HeapOwner, HeapReader, HeapRegion, TriggerHeap, PLACES_PER_SEAT,
};
use crate::triggers::fire::{
    clip_worst, is_permanent, smallest_order, FireRules, MAX_FIRES_PER_PASS,
};

/// Bytes of one `ExitSpec` on the wire.
pub const EXIT_SPEC_LEN: usize = 48;
/// `ExitSpec::kind` and the record's `exit_kind`.
pub const EXIT_TAKE_PROFIT: u8 = 1;
pub const EXIT_STOP_LOSS: u8 = 2;
/// `ExitSpec::flags` bit 0: the exit closes the whole position.
pub const SPEC_WHOLE: u8 = 1;
/// The protection places of a market slot in use, a take profit's and a stop loss's, and
/// so the heap entries each ledger seat keeps for them (`PLACES_PER_SEAT`).
pub const EXITS_PER_POSITION: u8 = 2;
/// The most exits one position carries at once, of any mix of kinds, those that wait for
/// their order's fills counted.
pub const EXIT_LIMIT: u8 = 8;
/// The specs one set, or one order, may carry.
pub const EXITS_PER_CALL: usize = 8;
/// The most nodes one position's list is walked over.
pub const MAX_LIST: usize = 66;
/// The records a pass releases at most beside those its steps fire or pop: the others on
/// a position's list that no longer protect it once the position ended. The rest stay,
/// dead by their generation, until a reap or until they come due and are popped.
pub const COMPANIONS_PER_PASS: usize = 12;
/// The records a pass moves or releases at most beside the ones it fires, every kind
/// counted together: stale records popped, records released with them, retried records
/// moved back, and records found waiting in the heap parked out of it. Each costs about
/// 15,350 compute units at twelve positions in the pool, so twelve keep a one-fire pass
/// within the measured costliest pass (`docs/next-layout/README.md`, 5.1), whatever mix of
/// them the heap holds.
pub const CHORES_PER_PASS: usize = 12;
/// `Order.flags` bit 1: exits name the resting order as the parent whose fills they
/// cover.
pub const ORDER_FLAG_ATTACHED: u8 = 2;

const _: () = assert!(EXITS_PER_CALL == EXIT_LIMIT as usize);
const _: () = assert!(EXIT_LIMIT as usize + EXITS_PER_POSITION as usize <= MAX_LIST);
const _: () = assert!(EXITS_PER_POSITION as u32 == PLACES_PER_SEAT);
const _: () = assert!(MAX_LIST <= u128::BITS as usize);
/// Stale records a pass releases at most, on top of the ones it fires.
pub const STALE_POPS_PER_PASS: usize = 8;
/// Retried records a pass moves back to their exit region at most, on top of the ones it
/// fires: those whose trigger the mark no longer crosses once their retry time comes.
pub const PROMOTE_PER_PASS: usize = 4;
/// The steps an order a fire places may take, below the step limit the caller gives. The
/// costliest single fire, every step spent on fills against makers at twelve positions,
/// fits one transaction with room to spare. A fire that stops on it is a partial fill.
pub const FIRED_ORDER_STEPS: u32 = 10;
/// Under a stop, the resting orders whose maker a fill could only grow that a reduce-only
/// order, whatever placed it, holds back to remove for one of its steps: each costs a
/// quarter of one (`HOLD_UNITS`). The first `FIRED_ORDER_REMOVALS` it holds back are
/// removed once its budget ends on them, so an attempt removes only what stood between it
/// and the rest of the book: one that fills behind them leaves them, one that walks every
/// order it crosses and fills nothing removes nothing, and one resting under a shared
/// budget is held back as any other. A wall of such orders deeper than
/// `FIRED_ORDER_PASSES` thus loses `FIRED_ORDER_REMOVALS` at each attempt, and nobody can
/// rest it again while the stop holds; a shallower one leaves the attempt at least one
/// fill. Every other such order the attempt passes it leaves, as an ordinary order skips
/// one, at `SKIP_UNITS` each.
pub const HOLDS_PER_STEP: u32 = 4;
/// The held-back orders one reduce-only order under a stop removes at most, a fired one
/// or a trader's alike, each a journal entry.
pub const FIRED_ORDER_REMOVALS: usize = FIRED_ORDER_STEPS as usize;
/// The units an order a fire places spends, of the unit table every metered call shares
/// (`STEP_UNITS` a step): 120.
const FIRED_UNITS: u32 = FIRED_ORDER_STEPS * STEP_UNITS;
/// The fills an order a fire places makes at most, whatever exits its makers' orders carry:
/// 5, at `FILL_UNITS` (24) each of its 120 units.
pub const FIRED_ORDER_FILLS: u32 = FIRED_UNITS / FILL_UNITS;
/// The resting orders a fired order passes under a stop, whose makers a fill could only
/// grow, and still fills the one behind them: its removals and as many skips as its units
/// allow beside one fill. 76, more than the 64 two seats may rest on a market.
pub const FIRED_ORDER_PASSES: usize = FIRED_ORDER_REMOVALS + (FIRED_UNITS - FILL_UNITS) as usize
    - FIRED_ORDER_REMOVALS * HOLD_UNITS as usize;

const _: () = assert!(FIRED_ORDER_STEPS as usize <= MAX_FILLS);
const _: () = assert!(HOLD_UNITS * HOLDS_PER_STEP == STEP_UNITS);
const _: () = assert!(FIRED_ORDER_PASSES <= MAX_SKIPS);

/// The record's subtype at body byte 111, and its flag bits at byte 108.
pub const SUBTYPE_EXIT: u8 = 1;
/// A placeholder: a slot that keeps a position's place for an exit of its kind.
pub const SUBTYPE_PLACE: u8 = 3;
pub const RECORD_WHOLE: u8 = 1;
pub const RECORD_BELOW: u8 = 2;
/// The exit holds its kind's place on its position's list, and gives it back to a
/// placeholder when it goes.
pub const RECORD_PLACE: u8 = 4;
/// The exit is its position's first of its kind on a slot that holds no place: it claimed
/// a slot of its own, and its heap record is one of the two its seat keeps, not best
/// effort. An exit with `RECORD_PLACE` is its kind's first as well.
pub const RECORD_GUARANTEED: u8 = 8;
/// A parent-bound record's order has left the book: its entitlement is final.
pub const RECORD_PARENT_DONE: u8 = 32;
/// The last attempt placed nothing for want of size.
pub const RECORD_UNFILLABLE: u8 = 64;
/// The last attempt was refused for want of margin.
pub const RECORD_BLOCKED: u8 = 128;

/// A default take profit or stop loss closes no worse than this far past its trigger.
const DEFAULT_TAKE_PROFIT_WORST_BPS: u64 = 25;
const DEFAULT_STOP_WORST_BPS: u64 = 1_000;
/// A trigger lies within this share of the mark.
const TRIGGER_REACH_BPS: u64 = 8_000;
const BPS: u64 = 10_000;

const TRIGGER_AT: usize = 0;
const WORST_AT: usize = 8;
const EXPIRY_AT: usize = 16;
const NEXT_ATTEMPT_AT: usize = 24;
const PARENT_AT: usize = 32;
const TIE_AT: usize = 40;
const SECRET_AT: usize = 48;
const NEXT_AT: usize = 64;
const SIZE_AT: usize = 72;
const CUM_AT: usize = 76;
const EXECUTED_AT: usize = 80;
const ECONOMIC_GEN_AT: usize = 84;
const KEY_EPOCH_AT: usize = 88;
const ENT_ID_AT: usize = 92;
const SHARE_AT: usize = 96;
const EXIT_KIND_AT: usize = 98;
/// Body bytes 99..=106 of a record: the price of the resting order a parent-bound record
/// covers the fills of, by which that order is found on its side of the book; zero for any
/// other record, and for one whose order did not rest.
pub const RECORD_PARENT_PRICE: usize = 99;
const FLAGS_AT: usize = 108;
const WHERE_AT: usize = 109;
const MARKET_AT: usize = 110;
const SUBTYPE_AT: usize = 111;

/// One exit as a trader asks for it (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, 12.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitSpec {
    pub kind: u8,
    pub flags: u8,
    pub share_bps: u16,
    pub size: u32,
    pub trigger: u64,
    /// The worst price the close may fill at; zero asks for the default.
    pub worst: u64,
    /// Unix seconds after which the exit is dead; zero never.
    pub expiry: i64,
    /// The receipt secret of the order the exit places when it fires.
    pub secret: [u8; 16],
}

impl ExitSpec {
    /// Refuses with `ExitInvalid` a spec that contradicts itself: an unknown kind or flag
    /// bit, a whole spec with a size, or an order's share on a standalone exit. None of it
    /// depends on any seat, so it is an error and not a refusal the caller keeps private.
    pub fn check_form(&self) -> EngineResult<()> {
        let kind_known = matches!(self.kind, EXIT_TAKE_PROFIT | EXIT_STOP_LOSS);
        let flags_known = self.flags & !SPEC_WHOLE == 0;
        let whole_with_size = self.is_whole() && self.size != 0;
        if !kind_known || !flags_known || whole_with_size || self.share_bps != 0 {
            return Err(EngineError::ExitInvalid);
        }
        Ok(())
    }

    /// `check_form` for a spec that rides on an order (12.2): it covers a share of what the
    /// order fills, `share_bps` of 1 to 10,000, or all of it when whole, and carries no
    /// size of its own.
    pub fn check_attached_form(&self) -> EngineResult<()> {
        let kind_known = matches!(self.kind, EXIT_TAKE_PROFIT | EXIT_STOP_LOSS);
        let flags_known = self.flags & !SPEC_WHOLE == 0;
        let share_ok = if self.is_whole() {
            self.share_bps == 0
        } else {
            (1..=BPS).contains(&u64::from(self.share_bps))
        };
        if !kind_known || !flags_known || self.size != 0 || !share_ok {
            return Err(EngineError::ExitInvalid);
        }
        Ok(())
    }

    fn is_whole(&self) -> bool {
        self.flags & SPEC_WHOLE != 0
    }

    /// The share of its order's fills an attached spec covers, in basis points.
    fn attached_share(&self) -> u16 {
        if self.is_whole() {
            10_000
        } else {
            self.share_bps
        }
    }

    /// Whether the exit fires when the mark falls to its trigger: a stop loss of a long or
    /// a take profit of a short. The others fire when it rises to it.
    fn fires_below(&self, long: bool) -> bool {
        (self.kind == EXIT_STOP_LOSS) == long
    }
}

/// Refuses with `ExitInvalid` a list of no spec or of more than `EXITS_PER_CALL`, or one
/// with a spec that contradicts itself (`ExitSpec::check_form`).
pub fn check_specs(specs: &[ExitSpec]) -> EngineResult<()> {
    if specs.is_empty() || specs.len() > EXITS_PER_CALL {
        return Err(EngineError::ExitInvalid);
    }
    specs.iter().try_for_each(ExitSpec::check_form)
}

/// `check_specs` for the specs an order carries (`ExitSpec::check_attached_form`), whose
/// take profits together cover at most all of what the order fills. Stop losses are each
/// judged alone: any one of them may close it all. A list longer than `EXITS_PER_CALL` is
/// `ExitLimit` (file 07 3.3, P5).
pub fn check_attached_specs(specs: &[ExitSpec]) -> EngineResult<()> {
    if specs.len() > EXITS_PER_CALL {
        return Err(EngineError::ExitLimit);
    }
    if specs.is_empty() {
        return Err(EngineError::ExitInvalid);
    }
    specs.iter().try_for_each(ExitSpec::check_attached_form)?;
    let taken = specs
        .iter()
        .filter(|spec| spec.kind == EXIT_TAKE_PROFIT)
        .try_fold(0u64, |sum, spec| {
            sum.checked_add(u64::from(spec.attached_share()))
        })
        .ok_or(EngineError::MathOverflow)?;
    if taken > BPS {
        return Err(EngineError::ExitInvalid);
    }
    Ok(())
}

/// A record's body as stored (section 6.3). `next` is the next record of the same list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitRecord {
    pub trigger: u64,
    pub worst: u64,
    pub expiry: i64,
    /// When a record in the retry region is tried again; zero in an exit region.
    pub next_attempt: i64,
    /// The sequence of the resting order a parent-bound record covers the fills of; zero
    /// for any other record.
    pub parent_seq: u64,
    /// That order's price, by which it is found on its side of the book; zero for any other
    /// record, and for one whose order did not rest (`RECORD_PARENT_PRICE`).
    pub parent_price: u64,
    /// The record's place among records of equal trigger, taken when it was made and kept
    /// while it lives, parked or armed.
    pub tie: u64,
    pub secret: [u8; 16],
    pub next: Option<ExitHandle>,
    pub size: u32,
    /// A parent-bound record's opening fills of its order since it was bound.
    pub cum: u32,
    pub executed: u32,
    /// The generation of the position the record protects.
    pub economic_gen: u32,
    /// The seat's epoch when the record was made.
    pub key_epoch: u32,
    /// The heap entry's id plus one; zero while the record has none.
    pub ent_id: u32,
    pub share_bps: u16,
    pub exit_kind: u8,
    pub flags: u8,
    /// The heap region the entry is in; zero while the record is parked and has none.
    pub region: u8,
    pub market: u8,
}

impl ExitRecord {
    /// Reads an exit's body. Bytes that are not an exit, or a list link that names no
    /// slot while carrying a generation, are `ChainIncomplete`.
    pub fn read(body: &[u8; POOL_BODY_SIZE]) -> EngineResult<ExitRecord> {
        if body.get(SUBTYPE_AT).copied() != Some(SUBTYPE_EXIT) {
            return Err(EngineError::ChainIncomplete);
        }
        let byte = |at: usize| body.get(at).copied().ok_or(EngineError::ChainIncomplete);
        Ok(ExitRecord {
            trigger: u64_at(body, TRIGGER_AT)?,
            worst: u64_at(body, WORST_AT)?,
            expiry: i64::from_le_bytes(array_at(body, EXPIRY_AT)?),
            next_attempt: i64::from_le_bytes(array_at(body, NEXT_ATTEMPT_AT)?),
            parent_seq: u64_at(body, PARENT_AT)?,
            parent_price: u64_at(body, RECORD_PARENT_PRICE)?,
            tie: u64_at(body, TIE_AT)?,
            secret: array_at(body, SECRET_AT)?,
            next: read_handle(body, NEXT_AT)?,
            size: u32_at(body, SIZE_AT)?,
            cum: u32_at(body, CUM_AT)?,
            executed: u32_at(body, EXECUTED_AT)?,
            economic_gen: u32_at(body, ECONOMIC_GEN_AT)?,
            key_epoch: u32_at(body, KEY_EPOCH_AT)?,
            ent_id: u32_at(body, ENT_ID_AT)?,
            share_bps: u16::from_le_bytes(array_at(body, SHARE_AT)?),
            exit_kind: byte(EXIT_KIND_AT)?,
            flags: byte(FLAGS_AT)?,
            region: byte(WHERE_AT)?,
            market: byte(MARKET_AT)?,
        })
    }

    /// Writes the whole body: every field above, the subtype, and zero everywhere else.
    pub fn write(&self, body: &mut [u8; POOL_BODY_SIZE]) -> EngineResult<()> {
        *body = [0; POOL_BODY_SIZE];
        let fail = || EngineError::ChainIncomplete;
        put(body, TRIGGER_AT, &self.trigger.to_le_bytes()).ok_or_else(fail)?;
        put(body, WORST_AT, &self.worst.to_le_bytes()).ok_or_else(fail)?;
        put(body, EXPIRY_AT, &self.expiry.to_le_bytes()).ok_or_else(fail)?;
        put(body, NEXT_ATTEMPT_AT, &self.next_attempt.to_le_bytes()).ok_or_else(fail)?;
        put(body, PARENT_AT, &self.parent_seq.to_le_bytes()).ok_or_else(fail)?;
        put(body, TIE_AT, &self.tie.to_le_bytes()).ok_or_else(fail)?;
        put(body, SECRET_AT, &self.secret).ok_or_else(fail)?;
        write_handle(body, NEXT_AT, self.next)?;
        put(body, SIZE_AT, &self.size.to_le_bytes()).ok_or_else(fail)?;
        put(body, CUM_AT, &self.cum.to_le_bytes()).ok_or_else(fail)?;
        put(body, EXECUTED_AT, &self.executed.to_le_bytes()).ok_or_else(fail)?;
        put(body, ECONOMIC_GEN_AT, &self.economic_gen.to_le_bytes()).ok_or_else(fail)?;
        put(body, KEY_EPOCH_AT, &self.key_epoch.to_le_bytes()).ok_or_else(fail)?;
        put(body, ENT_ID_AT, &self.ent_id.to_le_bytes()).ok_or_else(fail)?;
        put(body, SHARE_AT, &self.share_bps.to_le_bytes()).ok_or_else(fail)?;
        put(body, EXIT_KIND_AT, &[self.exit_kind]).ok_or_else(fail)?;
        put(body, RECORD_PARENT_PRICE, &self.parent_price.to_le_bytes()).ok_or_else(fail)?;
        put(
            body,
            FLAGS_AT,
            &[self.flags, self.region, self.market, SUBTYPE_EXIT],
        )
        .ok_or_else(fail)
    }

    fn fires_below(&self) -> bool {
        self.flags & RECORD_BELOW != 0
    }

    fn is_whole(&self) -> bool {
        self.flags & RECORD_WHOLE != 0
    }

    /// Whether the position the record closes is a long: a stop loss that fires below, or
    /// a take profit that fires above.
    fn closes_long(&self) -> bool {
        (self.exit_kind == EXIT_STOP_LOSS) == self.fires_below()
    }

    /// Whether a position of `base` lots is open on the side the record closes.
    fn closes_side_of(&self, base: i64) -> bool {
        base != 0 && (base > 0) == self.closes_long()
    }

    /// A record that covers a share of a resting order's fills (`share_bps` set).
    fn is_parent_bound(&self) -> bool {
        self.share_bps != 0
    }

    fn parent_done(&self) -> bool {
        self.flags & RECORD_PARENT_DONE != 0
    }

    /// The lots a record that is not whole may close in all (10.1): its size, or for a
    /// parent-bound one its share of the opening fills, rounded down on the total.
    fn entitlement(&self) -> u64 {
        if self.is_parent_bound() {
            u64::from(self.cum)
                .saturating_mul(u64::from(self.share_bps))
                .checked_div(BPS)
                .unwrap_or(0)
        } else {
            u64::from(self.size)
        }
    }

    /// A record that is not whole and has closed all the lots it ever may (10.2): a
    /// parent-bound one only once its order has left the book. A whole one never is.
    fn spent(&self) -> bool {
        let closed = !self.is_whole() && u64::from(self.executed) >= self.entitlement();
        closed && (!self.is_parent_bound() || self.parent_done())
    }

    /// A parent-bound record with nothing left to close while its order still rests: it
    /// waits for more fills.
    fn waiting(&self) -> bool {
        self.is_parent_bound() && !self.parent_done() && !self.has_lots()
    }

    /// Whether the record has lots to close while its position is open: one set on the
    /// position always, a parent-bound one while its order's fills entitle it to more than
    /// it has closed. Only such a record is armed in the heap; a parent-bound one without
    /// is parked out of it.
    fn has_lots(&self) -> bool {
        !self.is_parent_bound() || u64::from(self.executed) < self.entitlement()
    }

    /// A record that holds no heap entry: one that waits for its order's fills.
    fn is_parked(&self) -> bool {
        HeapRegion::from_where(self.region).is_none()
    }

    /// The lots the record closes of a live position of `live` lots (10.1): all of them
    /// for a whole record, else what is left of its entitlement, at most `live`.
    fn armed(&self, live: u64) -> u64 {
        if self.is_whole() {
            live
        } else {
            live.min(self.entitlement().saturating_sub(u64::from(self.executed)))
        }
    }

    /// Whether `mark` is at or past the trigger on the side the record fires.
    fn crossed_at(&self, mark: u64) -> bool {
        if self.fires_below() {
            mark <= self.trigger
        } else {
            mark >= self.trigger
        }
    }

    fn owner(&self, seat: u32, handle: ExitHandle) -> EngineResult<HeapOwner> {
        Ok(HeapOwner {
            seat,
            slot: stored_slot(handle)?,
            generation: handle.generation,
        })
    }

    /// The record, of the seat's slot `handle`, armed in the exit region its mark crosses
    /// from with the tie it took when it was made: one heap insert, which never finds the
    /// heap full, as a parked record keeps its heap place (`TriggerHeap::reserve`).
    fn armed_in(
        self,
        heap: &mut TriggerHeap<'_>,
        seat: u32,
        handle: ExitHandle,
    ) -> EngineResult<ExitRecord> {
        let region = exit_region(self.fires_below());
        let id = heap.insert(region, self.trigger, self.tie, self.owner(seat, handle)?)?;
        Ok(ExitRecord {
            region: region.number(),
            ent_id: id.checked_add(1).ok_or(EngineError::MathOverflow)?,
            next_attempt: 0,
            ..self
        })
    }

    /// The record parked: no region, no heap entry and no retry time, its tie kept.
    fn parked(self) -> ExitRecord {
        ExitRecord {
            region: 0,
            ent_id: 0,
            next_attempt: 0,
            ..self
        }
    }
}

/// Writes `record` into the body of the seat's slot `handle`.
fn rewrite(
    store: &mut OverflowStore<'_>,
    seat: u32,
    handle: ExitHandle,
    record: &ExitRecord,
) -> EngineResult<()> {
    let body = store
        .home_mut(seat)?
        .resolve_owned_mut(handle, seat)
        .ok_or(EngineError::ChainIncomplete)?;
    record.write(body)
}

/// A list's `held` byte with both places held by placeholders.
pub(crate) const BOTH_PLACES: u8 = 3;

/// The `held` bit of the place of an exit of `kind`: bit 0 a take profit's, bit 1 a stop
/// loss's.
pub(crate) fn place_bit(kind: u8) -> EngineResult<u8> {
    match kind {
        EXIT_TAKE_PROFIT => Ok(1),
        EXIT_STOP_LOSS => Ok(2),
        _ => Err(EngineError::ChainIncomplete),
    }
}

/// The nodes a list holds: its exits and its placeholders.
pub(crate) fn nodes_of(count: u8, held: u8) -> usize {
    usize::from(count).saturating_add(usize::try_from(held.count_ones()).unwrap_or(0))
}

/// A placeholder's body: zero but its link to the next node of its list, its kind, its
/// market and its subtype.
pub(crate) fn placeholder(
    kind: u8,
    market: u8,
    next: Option<ExitHandle>,
) -> EngineResult<[u8; POOL_BODY_SIZE]> {
    place_bit(kind)?;
    let mut body = [0; POOL_BODY_SIZE];
    write_handle(&mut body, NEXT_AT, next)?;
    put(&mut body, EXIT_KIND_AT, &[kind]).ok_or(EngineError::ChainIncomplete)?;
    put(&mut body, MARKET_AT, &[market, SUBTYPE_PLACE]).ok_or(EngineError::ChainIncomplete)?;
    Ok(body)
}

/// The kind of the placeholder whose body this is, or `None` for an exit. Any other
/// subtype is `ChainIncomplete`.
pub(crate) fn placeholder_kind(body: &[u8; POOL_BODY_SIZE]) -> EngineResult<Option<u8>> {
    match body.get(SUBTYPE_AT).copied() {
        Some(SUBTYPE_EXIT) => Ok(None),
        Some(SUBTYPE_PLACE) => {
            let kind = body
                .get(EXIT_KIND_AT)
                .copied()
                .ok_or(EngineError::ChainIncomplete)?;
            place_bit(kind)?;
            Ok(Some(kind))
        }
        _ => Err(EngineError::ChainIncomplete),
    }
}

/// The node after this one on its list.
pub(crate) fn next_node(body: &[u8; POOL_BODY_SIZE]) -> EngineResult<Option<ExitHandle>> {
    read_handle(body, NEXT_AT)
}

fn array_at<const N: usize>(body: &[u8], at: usize) -> EngineResult<[u8; N]> {
    get_array(body, at).ok_or(EngineError::ChainIncomplete)
}

fn u64_at(body: &[u8], at: usize) -> EngineResult<u64> {
    array_at(body, at).map(u64::from_le_bytes)
}

fn u32_at(body: &[u8], at: usize) -> EngineResult<u32> {
    array_at(body, at).map(u32::from_le_bytes)
}

fn stored_slot(handle: ExitHandle) -> EngineResult<u32> {
    handle.index.checked_add(1).ok_or(EngineError::MathOverflow)
}

/// A record's handle as one number, the stored form of section 3.3: the slot index plus
/// one in the low 32 bits, the generation in the high 32.
pub fn stored_handle(handle: ExitHandle) -> EngineResult<u64> {
    Ok(u64::from(stored_slot(handle)?) | (u64::from(handle.generation) << 32))
}

/// The handle `stored_handle` made, or `None` for a number that names no slot.
pub fn handle_from_stored(stored: u64) -> Option<ExitHandle> {
    let [a, b, c, d, e, f, g, h] = stored.to_le_bytes();
    let slot = u32::from_le_bytes([a, b, c, d]);
    let generation = u32::from_le_bytes([e, f, g, h]);
    slot.checked_sub(1)
        .map(|index| Handle::new(index, generation))
}

/// The heap region an exit is armed in by the side its mark crosses from: falling to the
/// trigger (a long's stop loss, a short's take profit) or rising to it.
fn exit_region(fires_below: bool) -> HeapRegion {
    if fires_below {
        HeapRegion::ExitBelow
    } else {
        HeapRegion::ExitAbove
    }
}

/// A default worst price: `bps` past the trigger on the side the close fills, rounded
/// toward it onto the tick, so a sell's floor rounds up and a buy's ceiling down, and a
/// close never fills past that share of its trigger: the owner, not whoever fills the
/// close, bears the part of a tick the rounding takes. `None` when that is below one tick
/// or above `MAX_PRICE`.
fn default_worst(trigger: u64, sells: bool, tick: u64, bps: u64) -> Option<u64> {
    let trigger = u128::from(trigger);
    let bps = u128::from(bps);
    let scale = u128::from(BPS);
    let tick = u128::from(tick);
    let worst = if sells {
        let scaled = trigger.checked_mul(scale.checked_sub(bps)?)?;
        let exact = scaled
            .checked_add(scale.checked_sub(1)?)?
            .checked_div(scale)?;
        exact.checked_next_multiple_of(tick)?
    } else {
        let exact = trigger
            .checked_mul(scale.checked_add(bps)?)?
            .checked_div(scale)?;
        exact.checked_sub(exact.checked_rem(tick)?)?
    };
    u64::try_from(worst)
        .ok()
        .filter(|worst| *worst >= 1 && *worst <= MAX_PRICE)
}

fn on_tick(price: u64, tick: u64) -> bool {
    price != 0 && price <= MAX_PRICE && price.checked_rem(tick) == Some(0)
}

/// What an exit of `spec` on a position of `live` lots on the given side may be, judged at
/// `mark` (12.2): the worst price it closes no worse than, or `ExitInvalid`. Its trigger
/// is on the tick, not yet crossed and within `TRIGGER_REACH_BPS` of the mark; its worst
/// price, the kind's default when zero, is on the tick and on the adverse side of the
/// trigger; its expiry is zero or ahead of `now`; and a fixed size is 1 to `live` lots,
/// not below the market's smallest order unless it closes the whole position.
fn checked_exit(
    spec: &ExitSpec,
    params: &MarketParams,
    long: bool,
    live: u64,
    mark: u64,
    now: i64,
) -> Result<u64, EngineError> {
    let worst = checked_price(spec, params, long, mark, now)?;
    if !spec.is_whole() {
        let size = u64::from(spec.size);
        if size == 0 || size > live || below_minimum(params, spec.trigger, worst, size, live)? {
            return Err(EngineError::ExitInvalid);
        }
    }
    Ok(worst)
}

/// `checked_exit` without the size: the trigger, the worst price and the expiry.
fn checked_price(
    spec: &ExitSpec,
    params: &MarketParams,
    long: bool,
    mark: u64,
    now: i64,
) -> Result<u64, EngineError> {
    let refused = Err(EngineError::ExitInvalid);
    if !on_tick(spec.trigger, params.tick) {
        return refused;
    }
    let fires_now = if spec.fires_below(long) {
        mark <= spec.trigger
    } else {
        mark >= spec.trigger
    };
    let reach = u128::from(mark)
        .checked_mul(u128::from(TRIGGER_REACH_BPS))
        .and_then(|scaled| scaled.checked_div(u128::from(BPS)))
        .ok_or(EngineError::MathOverflow)?;
    let distance = u128::from(mark.abs_diff(spec.trigger));
    if fires_now || distance > reach {
        return refused;
    }
    let default_bps = if spec.kind == EXIT_TAKE_PROFIT {
        DEFAULT_TAKE_PROFIT_WORST_BPS
    } else {
        DEFAULT_STOP_WORST_BPS
    };
    let worst = match spec.worst {
        0 => match default_worst(spec.trigger, long, params.tick, default_bps) {
            Some(worst) => worst,
            None => return refused,
        },
        worst => worst,
    };
    let adverse = if long {
        worst <= spec.trigger
    } else {
        worst >= spec.trigger
    };
    let expiry_open = spec.expiry == 0 || spec.expiry > now;
    if !on_tick(worst, params.tick) || !adverse || spec.expiry < 0 || !expiry_open {
        return refused;
    }
    Ok(worst)
}

/// Whether `lots`, a part of a position of `live` lots, is below the market's smallest
/// order at the trigger or at the worst price, so that no order could close them without
/// closing more than the exit may. The whole position is never below it.
fn below_minimum(
    params: &MarketParams,
    trigger: u64,
    worst: u64,
    lots: u64,
    live: u64,
) -> EngineResult<bool> {
    if lots >= live {
        return Ok(false);
    }
    Ok(lots < smallest_at(params, trigger)?.max(smallest_at(params, worst)?))
}

fn smallest_at(params: &MarketParams, price: u64) -> EngineResult<u64> {
    smallest_order(params, price).map_err(|_| EngineError::MathOverflow)
}

/// Whether a take profit at `take_profit` and a stop loss at `stop_loss` on one position
/// sit on the wrong sides of each other: a long's take profit must be above its stop loss,
/// a short's below it.
fn crossed(long: bool, take_profit: u64, stop_loss: u64) -> bool {
    if long {
        take_profit <= stop_loss
    } else {
        take_profit >= stop_loss
    }
}

/// Of a position's exits that still protect it or wait for their order's fills: how many,
/// and the lowest and highest trigger of each kind.
#[derive(Clone, Copy, Default)]
struct Standing {
    count: u8,
    take_profits: Option<(u64, u64)>,
    stop_losses: Option<(u64, u64)>,
}

impl Standing {
    fn add(&mut self, kind: u8, trigger: u64) -> EngineResult<()> {
        self.count = self.count.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let range = match kind {
            EXIT_TAKE_PROFIT => &mut self.take_profits,
            EXIT_STOP_LOSS => &mut self.stop_losses,
            _ => return Err(EngineError::ChainIncomplete),
        };
        *range = Some(range.map_or((trigger, trigger), |(low, high)| {
            (low.min(trigger), high.max(trigger))
        }));
        Ok(())
    }

    /// `ExitLimit` past `EXIT_LIMIT` exits, else `ExitInvalid` when any take profit and any
    /// stop loss sit on the wrong sides of each other: every take profit of a long above
    /// every one of its stop losses, every one of a short below.
    fn refusal(&self, long: bool) -> Option<EngineError> {
        if self.count > EXIT_LIMIT {
            return Some(EngineError::ExitLimit);
        }
        let (Some((tp_low, tp_high)), Some((sl_low, sl_high))) =
            (self.take_profits, self.stop_losses)
        else {
            return None;
        };
        let wrong = if long {
            crossed(true, tp_low, sl_high)
        } else {
            crossed(false, tp_high, sl_low)
        };
        wrong.then_some(EngineError::ExitInvalid)
    }
}

/// Where a new record goes and what heap room it counts against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// Its kind's place, held by a placeholder: no new slot, one of the seat's two heap
    /// records.
    Place,
    /// Its kind's first on a slot that holds no place of it: a new slot, and one of the
    /// seat's two heap records.
    Guaranteed,
    /// Any other: a new slot and a best-effort heap record.
    BestEffort,
}

/// Where each of `specs` goes on a list whose places `held` names and whose exits hold
/// the kinds `guaranteed` names as their kind's first: the first spec of a kind no exit
/// is first of takes the kind's place when a placeholder holds it, or else is the kind's
/// first on its own slot; every other spec is best effort. So a seat holds at most one
/// first of each kind on a market, and so at most two heap records that are not best
/// effort in each market's heap.
fn rooms(specs: &[ExitSpec], held: u8, mut guaranteed: u8) -> EngineResult<[Room; EXITS_PER_CALL]> {
    let mut rooms = [Room::BestEffort; EXITS_PER_CALL];
    for (spec, room) in specs.iter().zip(rooms.iter_mut()) {
        let bit = place_bit(spec.kind)?;
        if guaranteed & bit == 0 {
            guaranteed |= bit;
            *room = if held & bit != 0 {
                Room::Place
            } else {
                Room::Guaranteed
            };
        }
    }
    Ok(rooms)
}

/// The kinds of which an exit on the seat's list `list` is its kind's first
/// (`RECORD_PLACE` or `RECORD_GUARANTEED`), as place bits.
fn guaranteed_kinds(store: &OverflowStore<'_>, seat: u32, list: ExitList) -> EngineResult<u8> {
    let mut kinds = 0u8;
    for walked in Lists::one(store, seat, list) {
        let (_, _, body) = walked?;
        let record = ExitRecord::read(body)?;
        if record.flags & (RECORD_PLACE | RECORD_GUARANTEED) != 0 {
            kinds |= place_bit(record.exit_kind)?;
        }
    }
    Ok(kinds)
}

/// The new records of a call: how many, how many need a new slot on the seat's home page,
/// and how many of those are best effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Wanted {
    records: u32,
    claimed: u32,
    best_effort: u32,
}

/// What the first `count` of `rooms` want.
fn wanted(rooms: &[Room], count: usize) -> EngineResult<Wanted> {
    let mut wanted = Wanted::default();
    for room in rooms.iter().take(count) {
        let one = |sum: u32| sum.checked_add(1).ok_or(EngineError::MathOverflow);
        wanted.records = one(wanted.records)?;
        if *room != Room::Place {
            wanted.claimed = one(wanted.claimed)?;
        }
        if *room == Room::BestEffort {
            wanted.best_effort = one(wanted.best_effort)?;
        }
    }
    Ok(wanted)
}

/// The number of seats of a ledger, which `TriggerHeap::best_effort_room` keeps the two
/// places of.
fn ledger_seats(seats: &[Seat]) -> EngineResult<u32> {
    u32::try_from(seats.len()).map_err(|_| EngineError::MathOverflow)
}

/// The refusal new records of `seat` meet for want of room: `wanted.claimed` new slots on
/// its home page, `wanted.best_effort` best-effort records in the heap beside a ledger of
/// `ledger` seats, or `wanted.records` new heap records. Records that all go into places
/// claim no slot and no best-effort room, so neither the page nor the best-effort count
/// has a say in them.
fn no_room(
    store: &OverflowStore<'_>,
    heap: &TriggerHeap<'_>,
    seat: u32,
    wanted: Wanted,
    ledger: u32,
) -> EngineResult<Option<EngineError>> {
    let Wanted {
        records: armed,
        claimed,
        best_effort: extra,
    } = wanted;
    let page = match claimed {
        0 => Ok(()),
        _ => store.home(seat)?.admits::<ExitKind>(claimed, 0),
    };
    match page {
        Ok(()) => {}
        Err(
            refusal @ (EngineError::PoolFull
            | EngineError::PoolReserveOnly
            | EngineError::PoolKindLimit),
        ) => return Ok(Some(refusal)),
        Err(error) => return Err(error),
    }
    let best_effort = heap
        .best_effort()?
        .checked_add(extra)
        .ok_or(EngineError::MathOverflow)?;
    if extra != 0 && best_effort > heap.best_effort_room(ledger) {
        return Ok(Some(EngineError::HeapBestEffortFull));
    }
    let after = heap
        .records()?
        .checked_add(armed)
        .ok_or(EngineError::MathOverflow)?;
    Ok((after > heap.capacity()).then_some(EngineError::HeapFull))
}

/// Sets one to `EXITS_PER_CALL` exits, of any mix of kinds, on the trader's position on
/// `params`' market, inline or in the pool, all or none: each record goes on the
/// position's list, binds the position's generation (an inline slot's, or the overflow
/// body's) and the seat's epoch, and is armed in the market's heap. The first spec of each
/// kind takes that kind's place when a placeholder holds it, which needs no slot and no
/// best-effort room; every other spec claims a slot of kind exit on the seat's home page,
/// at the head of the list, and one of the heap's best-effort records. No byte of the seat
/// changes. A position carries at most `EXIT_LIMIT` exits that still protect it or wait
/// for their order's fills, counted with the specs of the call, so specs in one call pass
/// no limit several calls would not, and every take profit of a long sits above every one
/// of its stop losses (below, of a short). Before it claims, the set releases the seat's
/// own records on the market that no longer protect a position, as the walk that counted
/// the position's exits judged them (`standing`, the orders of parent-bound ones looked
/// for in `parents`), so a stale exit never takes the room of a new one.
///
/// The outer error is one the call must fail on: a malformed list (`check_specs`), a
/// market that is not a perp, a seat that is not the trader's, or bytes that contradict
/// each other. The inner one is a refusal that depends on the seat. `ExitInvalid` and
/// `ExitLimit` come before anything is written. A refusal for room (`PoolFull`,
/// `PoolReserveOnly`, `PoolKindLimit`, `HeapBestEffortFull`, `HeapFull`) comes after the
/// release of the seat's own stale records on the market (`made_room`), which it keeps;
/// nothing else is written for it. On success the handles are in the order of `specs`.
#[allow(clippy::too_many_arguments)]
pub fn set_exits(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    params: &MarketParams,
    mark: Option<u64>,
    now: i64,
    trader: Trader<'_>,
    specs: &[ExitSpec],
    parents: Option<&Parents<'_>>,
) -> EngineResult<Result<[Option<ExitHandle>; EXITS_PER_CALL], EngineError>> {
    check_specs(specs)?;
    if params.kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    let seat = *owned_seat(seats, trader)?;
    let market = params.market_id;
    let mark = mark.filter(|mark| *mark != 0);
    let open = held(&seat, trader.seat, store, market)?.filter(|held| held.base != 0);
    let (Some(target), Some(mark)) = (open, mark) else {
        return Ok(Err(EngineError::ExitInvalid));
    };
    let long = target.base > 0;
    let live = target.base.unsigned_abs();
    let mut worst = [0u64; EXITS_PER_CALL];
    for (spec, worst) in specs.iter().zip(worst.iter_mut()) {
        *worst = match checked_exit(spec, params, long, live, mark, now) {
            Ok(checked) => checked,
            Err(EngineError::ExitInvalid) => return Ok(Err(EngineError::ExitInvalid)),
            Err(error) => return Err(error),
        };
    }
    let (mut standing, stale) = standing(
        &seat,
        store,
        trader.seat,
        target,
        market,
        now,
        parents,
        None,
    )?;
    for spec in specs {
        standing.add(spec.kind, spec.trigger)?;
    }
    if let Some(refusal) = standing.refusal(long) {
        return Ok(Err(refusal));
    }
    let ledger = ledger_seats(seats)?;
    let rooms = match made_room(
        seats,
        store,
        heap,
        trader.seat,
        target.list,
        market,
        specs,
        stale,
    )? {
        Ok(rooms) => rooms,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut handles = [None; EXITS_PER_CALL];
    let planned = specs.iter().zip(worst).zip(rooms);
    for (((spec, worst), room), handle) in planned.zip(handles.iter_mut()) {
        let exit = NewExit {
            spec,
            worst,
            long,
            market,
            list: target.list,
            economic_gen: target.generation,
            parent: Parent::STANDALONE,
            room,
            ledger,
        };
        *handle = Some(make_record(store, heap, &seat, trader.seat, &exit)?);
    }
    Ok(Ok(handles))
}

/// What `check_attached` found before an order ran, for `attach_exits` once it has: the
/// side the order opens, the seat's lots on the market before it, and each spec's worst
/// price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachPlan {
    long: bool,
    before: i64,
    worst: [u64; EXITS_PER_CALL],
}

/// Judges the exits `specs` that ride on the trader's order `order` on `params`' market,
/// before the order runs (`docs/next-layout/01-seats-pool-and-conditional-orders.md`,
/// 12.2a), so that once it has run nothing they need can be refused: every trigger, worst
/// price and expiry as a set judges them for the side the order opens at `mark`; the
/// position's exits that still protect it or wait for their orders, with the specs, within
/// `EXIT_LIMIT` and uncrossed; and room for them, after the seat's own stale records on
/// the market are released, for the specs that take no place: a slot each on the home page
/// above whatever the order's own market slot may claim there, and a best-effort heap
/// record each. The position is found once and its list judged in one walk (`standing`,
/// the orders of parent-bound records looked for in `parents`), which counts the exits and
/// marks the stale ones; nothing is released before the count passes, and then exactly
/// those marked, without judging them again (`reap_list`). The first spec of each kind
/// takes that kind's place, held now by a placeholder or claimed by the order's slot as it
/// comes into use, so a pair alone is never refused for room.
///
/// The outer error is one the call must fail on: a malformed list
/// (`check_attached_specs`), a reduce-only order (`InvalidOrderFlags`, file 07 R1), a
/// market that is not a perp, a seat that is not the trader's, or bytes that contradict
/// each other. The
/// inner one is a refusal that depends on the seat and comes before the order runs:
/// `ExitOnClosingOrder` for an order against the position the seat holds, `ExitInvalid`,
/// `ExitLimit`, or a refusal for room, which keeps the release of stale records.
#[allow(clippy::too_many_arguments)]
pub fn check_attached(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    params: &MarketParams,
    mark: Option<u64>,
    now: i64,
    trader: Trader<'_>,
    order: &NewOrder,
    specs: &[ExitSpec],
    parents: Option<&Parents<'_>>,
) -> EngineResult<Result<AttachPlan, EngineError>> {
    check_attached_specs(specs)?;
    if params.kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    if order.reduce_only {
        return Err(EngineError::InvalidOrderFlags);
    }
    let seat = *owned_seat(seats, trader)?;
    let market = params.market_id;
    let long = order.side == Side::Bid;
    let position = held(&seat, trader.seat, store, market)?;
    let before = position.map_or(0, |held| held.base);
    if before != 0 && (before > 0) != long {
        return Ok(Err(EngineError::ExitOnClosingOrder));
    }
    let Some(mark) = mark.filter(|mark| *mark != 0) else {
        return Ok(Err(EngineError::ExitInvalid));
    };
    let mut worst = [0u64; EXITS_PER_CALL];
    for (spec, worst) in specs.iter().zip(worst.iter_mut()) {
        *worst = match checked_price(spec, params, long, mark, now) {
            Ok(checked) => checked,
            Err(EngineError::ExitInvalid) => return Ok(Err(EngineError::ExitInvalid)),
            Err(error) => return Err(error),
        };
    }
    let (mut standing, stale) = match position {
        Some(target) => standing(
            &seat,
            store,
            trader.seat,
            target,
            market,
            now,
            parents,
            None,
        )?,
        None => (Standing::default(), 0),
    };
    for spec in specs {
        standing.add(spec.kind, spec.trigger)?;
    }
    if let Some(refusal) = standing.refusal(long) {
        return Ok(Err(refusal));
    }
    let (planned, slot_claims) = match position {
        Some(target) => {
            let max = usize::from(EXIT_LIMIT);
            let marked = |at: usize, _: &mut ExitRecord| marked_stale(stale, at);
            reap_list(
                seats,
                store,
                heap,
                trader.seat,
                market,
                target.list,
                max,
                marked,
            )?;
            (list_rooms(store, trader.seat, target.list, specs)?, 0)
        }
        None if store.places_wanted(trader.seat, usize::from(market))? => {
            (rooms(specs, BOTH_PLACES, 0)?, NEW_SLOT_CLAIMS)
        }
        None => (rooms(specs, 0, 0)?, NEW_SLOT_CLAIMS),
    };
    let wanted = wanted(&planned, specs.len())?;
    let ledger = ledger_seats(seats)?;
    if let Some(refusal) = no_room_beside(store, heap, trader.seat, wanted, ledger, slot_claims)? {
        return Ok(Err(refusal));
    }
    Ok(Ok(AttachPlan {
        long,
        before,
        worst,
    }))
}

/// The most slots an order's market slot claims on its home page as it comes into use:
/// an overflow position's body and its two places.
const NEW_SLOT_CLAIMS: u32 = 3;

/// `no_room`, with `slot_claims` more slots the call may claim on the home page counted
/// before the best-effort records' own, when those records claim any.
fn no_room_beside(
    store: &OverflowStore<'_>,
    heap: &TriggerHeap<'_>,
    seat: u32,
    wanted: Wanted,
    ledger: u32,
    slot_claims: u32,
) -> EngineResult<Option<EngineError>> {
    if wanted.claimed != 0 {
        let page = slot_claims
            .checked_add(wanted.claimed)
            .ok_or(EngineError::MathOverflow)?;
        match store.home(seat)?.admits::<ExitKind>(page, 0) {
            Ok(()) => {}
            Err(
                refusal @ (EngineError::PoolFull
                | EngineError::PoolReserveOnly
                | EngineError::PoolKindLimit),
            ) => return Ok(Some(refusal)),
            Err(error) => return Err(error),
        }
    }
    no_room(store, heap, seat, wanted, ledger)
}

/// The lots an order opened that took the seat's position from `before` to `after` on the
/// side it opens: none of those that only closed the other side.
fn opening(long: bool, before: i64, after: i64) -> EngineResult<u32> {
    let (before, after) = if long {
        (before, after)
    } else {
        (
            before.checked_neg().ok_or(EngineError::MathOverflow)?,
            after.checked_neg().ok_or(EngineError::MathOverflow)?,
        )
    };
    let opened = after
        .max(0)
        .checked_sub(before.max(0))
        .ok_or(EngineError::MathOverflow)?
        .max(0);
    u32::try_from(opened).map_err(|_| EngineError::MathOverflow)
}

/// What became of one spec an order carried: `Ok(Some)` with its record's handle,
/// `Ok(None)` when it got no record because it had nothing to cover, or the refusal it met
/// for room once the order had run.
pub type AttachedExit = Result<Option<ExitHandle>, EngineError>;

/// Gives the exits `specs`, judged by `check_attached` before the trader's order ran, to
/// what it did: each covers its share (`share_bps`, or all when whole) of the lots the
/// order opened, and, while the order rests as `resting`, of the lots it opens as it fills
/// later (`credit_parent_fills`), bound to the generation of the order's slot, so a
/// position that ends or flips while the order rests takes them with it. An order that
/// opened nothing and rests not gets none, and of one that rests not, a spec whose share
/// rounds to no lot gets none. Each record takes its tie now and keeps it for life. One
/// whose share of what the order opened is a lot or more is armed in the market's heap at
/// once; any other waits for the order's fills parked out of the heap, holding its heap
/// place, and a fill that gives it lots arms it. Each record stores the resting order's
/// price beside its sequence, read from the order on the book, so a later judgment finds
/// the order by search; a resting order that got any record, armed or parked, is marked
/// `ORDER_FLAG_ATTACHED`.
///
/// Room was judged before the order ran, but the order's own fills may have claimed on the
/// same page since, so each spec is judged again for its own room (`no_room`) and one that
/// no longer has it gets no record and its refusal, never failing the order. Of an order
/// that rests having opened nothing, a spec that would be best effort gets no record and
/// `HeapBestEffortFull`: a record that waits for fills holds only its seat's own two heap
/// entries. Returns what became of each spec in the order of `specs`; an error is one the
/// call must fail on: a seat that is not the trader's or bytes that contradict each other.
#[allow(clippy::too_many_arguments)]
pub fn attach_exits(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    market: &mut MarketMut<'_>,
    trader: Trader<'_>,
    specs: &[ExitSpec],
    plan: &AttachPlan,
    resting: Option<u64>,
) -> EngineResult<[AttachedExit; EXITS_PER_CALL]> {
    let seat = *owned_seat(seats, trader)?;
    let market_id = market.params.market_id;
    let mut attached = [Ok(None); EXITS_PER_CALL];
    let Some(target) = held(&seat, trader.seat, store, market_id)? else {
        return Ok(attached);
    };
    let opened = opening(plan.long, plan.before, target.base)?;
    if opened == 0 && resting.is_none() {
        return Ok(attached);
    }
    let economic_gen = target.generation;
    let ledger = ledger_seats(seats)?;
    let mut made = [(ExitSpec::default(), 0u64, 0usize); EXITS_PER_CALL];
    let mut count = 0usize;
    for (at, (spec, worst)) in specs.iter().zip(plan.worst).enumerate() {
        let covers = u64::from(opened)
            .saturating_mul(u64::from(spec.attached_share()))
            .checked_div(BPS)
            .unwrap_or(0);
        if resting.is_none() && covers == 0 {
            continue;
        }
        *made.get_mut(count).ok_or(EngineError::InvariantBroken)? = (*spec, worst, at);
        count = count.checked_add(1).ok_or(EngineError::MathOverflow)?;
    }
    let made = made.get(..count).ok_or(EngineError::InvariantBroken)?;
    let order = match resting {
        Some(seq) if count != 0 => Some(resting_order(market, plan.long, trader.seat, seq)?),
        _ => None,
    };
    let parent_of = |spec: &ExitSpec| Parent {
        seq: resting.unwrap_or(0),
        price: order.map_or(0, |(_, price)| price),
        share: spec.attached_share(),
        cum: opened,
        done: resting.is_none(),
    };
    let kept = made.iter().map(|(spec, _, _)| *spec);
    let mut chosen = [ExitSpec::default(); EXITS_PER_CALL];
    for (slot, spec) in chosen.iter_mut().zip(kept) {
        *slot = spec;
    }
    let chosen = chosen.get(..count).ok_or(EngineError::InvariantBroken)?;
    let rooms = list_rooms(store, trader.seat, target.list, chosen)?;
    let mut made_any = false;
    for ((spec, worst, at), room) in made.iter().zip(rooms) {
        let outcome = attached.get_mut(*at).ok_or(EngineError::InvariantBroken)?;
        if opened == 0 && room == Room::BestEffort {
            *outcome = Err(EngineError::HeapBestEffortFull);
            continue;
        }
        let one = wanted(&[room], 1)?;
        if let Some(refusal) = no_room(store, heap, trader.seat, one, ledger)? {
            *outcome = Err(refusal);
            continue;
        }
        let exit = NewExit {
            spec,
            worst: *worst,
            long: plan.long,
            market: market_id,
            list: target.list,
            economic_gen,
            parent: parent_of(spec),
            room,
            ledger,
        };
        *outcome = Ok(Some(make_record(store, heap, &seat, trader.seat, &exit)?));
        made_any = true;
    }
    if let (Some((at, _)), true) = (order, made_any) {
        mark_attached(market, plan.long, at)?;
    }
    Ok(attached)
}

/// Where the trader's resting order `seq` sits among the live orders of its side, a bid
/// when `bid`, and its price. An order that is not there is `InvariantBroken`.
fn resting_order(
    market: &MarketMut<'_>,
    bid: bool,
    seat: u32,
    seq: u64,
) -> EngineResult<(usize, u64)> {
    let side = if bid { Side::Bid } else { Side::Ask };
    let live = market.live(side)?;
    live.iter()
        .position(|order| order.sequence == seq)
        .and_then(|at| live.get(at).map(|order| (at, order)))
        .filter(|(_, order)| order.seat == seat)
        .map(|(at, order)| (at, order.price))
        .ok_or(EngineError::InvariantBroken)
}

/// Marks the live order at `at` of its side, a bid when `bid`, as carrying exits.
fn mark_attached(market: &mut MarketMut<'_>, bid: bool, at: usize) -> EngineResult<()> {
    let orders = if bid {
        &mut *market.bids
    } else {
        &mut *market.asks
    };
    let order = orders.get_mut(at).ok_or(EngineError::InvariantBroken)?;
    order.flags |= ORDER_FLAG_ATTACHED;
    Ok(())
}

/// After an order's fills: every maker whose filled order carried exits
/// (`ORDER_FLAG_ATTACHED`) has the lots those fills opened counted on its parent-bound
/// records of the order. Each record is judged first, with no look at the book, as the
/// order just filled: one whose seat is not open or whose epoch moved, that expired at
/// `now`, or whose position ended or flipped while the order rested (its generation), or
/// that closes the other side, is stale, counts nothing and stays as it is for the next
/// reap, so the order's later fills open a position with no exits. Any other counts the
/// lots, and a parked one whose count now entitles it to more lots than it has closed is
/// armed in `heap` with the tie it took when it was made, so it is due as soon as the mark
/// crosses it; one already armed only counts. The lots a fill opened are those beyond flat
/// on the maker's side, its fills in the call taken in order, so lots that only closed the
/// other side count nothing. Each such maker's list on the market is walked once, so a
/// maker seat arms at most `EXIT_LIMIT` records a call. A fill of such an order without
/// the pool, `store`, is `ChainIncomplete`, and without the market's heap
/// `MarketDataMissing`. It runs once the order's journal concluded and the book was
/// written, so an error here fails the call, and a caller that is not a transaction
/// discards its state. Never inlined: the place call's frame has no room for its walk.
#[inline(never)]
pub(crate) fn credit_parent_fills(
    store: Option<&mut OverflowStore<'_>>,
    seats: &[Seat],
    market: u8,
    fills: &[Fill],
    now: i64,
    heap: Option<&mut TriggerHeap<'_>>,
) -> EngineResult<()> {
    let carries = |fill: &Fill| fill.maker_flags & ORDER_FLAG_ATTACHED != 0;
    if !fills.iter().any(carries) {
        return Ok(());
    }
    let store = store.ok_or(EngineError::ChainIncomplete)?;
    let heap = heap.ok_or(EngineError::MarketDataMissing)?;
    for (at, fill) in fills.iter().enumerate() {
        let seen = fills.get(..at).is_some_and(|earlier| {
            earlier
                .iter()
                .any(|other| other.maker_seat == fill.maker_seat && carries(other))
        });
        if carries(fill) && !seen {
            credit_seat(store, heap, seats, fill.maker_seat, market, fills, now)?;
        }
    }
    Ok(())
}

/// `credit_parent_fills` for one maker seat.
fn credit_seat(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seats: &[Seat],
    seat_index: u32,
    market: u8,
    fills: &[Fill],
    now: i64,
) -> EngineResult<()> {
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    let Some(target) = held(seat, seat_index, store, market)? else {
        return Ok(());
    };
    let mut credits = [(0u64, 0u32); MAX_FILLS];
    let mut credited = 0usize;
    let mut running: Option<i64> = None;
    let theirs = fills.iter().filter(|fill| fill.maker_seat == seat_index);
    let total = theirs.clone().try_fold(0i64, |sum, fill| {
        i64::try_from(fill.size)
            .ok()
            .and_then(|size| sum.checked_add(size))
    });
    for fill in theirs {
        let buys = fill.taker_side == Side::Ask;
        let size = i64::try_from(fill.size).map_err(|_| EngineError::MathOverflow)?;
        let side_lots = |base: i64| if buys { Some(base) } else { base.checked_neg() };
        let from = match running {
            Some(lots) => lots,
            None => side_lots(target.base)
                .zip(total)
                .and_then(|(now, total)| now.checked_sub(total))
                .ok_or(EngineError::MathOverflow)?,
        };
        let to = from.checked_add(size).ok_or(EngineError::MathOverflow)?;
        running = Some(to);
        let opened = to
            .max(0)
            .checked_sub(from.max(0))
            .ok_or(EngineError::MathOverflow)?;
        if fill.maker_flags & ORDER_FLAG_ATTACHED == 0 || opened <= 0 {
            continue;
        }
        let opened = u32::try_from(opened).map_err(|_| EngineError::MathOverflow)?;
        let known = credits
            .iter_mut()
            .take(credited)
            .find(|(seq, _)| *seq == fill.maker_sequence);
        match known {
            Some((_, lots)) => *lots = lots.checked_add(opened).ok_or(EngineError::MathOverflow)?,
            None => {
                *credits
                    .get_mut(credited)
                    .ok_or(EngineError::InvariantBroken)? = (fill.maker_sequence, opened);
                credited = credited.checked_add(1).ok_or(EngineError::MathOverflow)?;
            }
        }
    }
    let credits = credits.get(..credited).unwrap_or(&[]);
    if credits.is_empty() {
        return Ok(());
    }
    let mut cursor = Cursor::new(store, seat_index, target.list)?;
    while let Some(node) = cursor.next(store)? {
        cursor.stays(node.handle);
        let Some(mut record) = node.record else {
            continue;
        };
        let lots = credits
            .iter()
            .find(|(seq, _)| record.is_parent_bound() && *seq == record.parent_seq)
            .map(|(_, lots)| *lots);
        let Some(lots) = lots.filter(|_| record.market == market && !record.parent_done()) else {
            continue;
        };
        if stale_by_seat(seat, target, &record, now) || !record.closes_side_of(target.base) {
            continue;
        }
        record.cum = record
            .cum
            .checked_add(lots)
            .ok_or(EngineError::MathOverflow)?;
        if record.is_parked() && record.has_lots() {
            record = record.armed_in(heap, seat_index, node.handle)?;
        }
        rewrite(store, seat_index, node.handle, &record)?;
    }
    Ok(())
}

/// The seat's position on a market, inline or in the pool: where its list of exits is
/// kept, its lots and its generation (an inline slot's, or the overflow body's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    list: ExitList,
    base: i64,
    generation: u32,
}

/// The position `seat` holds on `market`, found as every call finds it (`Wide::locate`),
/// or `None` when it holds no slot of the market. A market held inline is read from the
/// seat alone, so finding it never reads the seat's positions in the pool; for any other
/// a chain that does not hold together is an error (`OverflowStore::load`).
fn held(
    seat: &Seat,
    seat_index: u32,
    store: &OverflowStore<'_>,
    market: u8,
) -> EngineResult<Option<Held>> {
    let broken = EngineError::InvariantBroken;
    let inline = |slot: usize| -> EngineResult<Held> {
        Ok(Held {
            list: ExitList::Inline(slot),
            base: seat.perp.get(slot).ok_or(broken)?.base,
            generation: seat.generation(slot),
        })
    };
    if let Some(slot) = seat.slot_index(usize::from(market)) {
        return inline(slot).map(Some);
    }
    let wide = wide_of(seat_index, seat, Some(store))?;
    let held = match wide.locate(usize::from(market))? {
        None => return Ok(None),
        Some(At::Inline(slot)) => inline(slot)?,
        Some(At::Overflow(entry)) => {
            let overflow = &wide.overflow;
            if !overflow.is_stored(entry) {
                return Err(broken);
            }
            Held {
                list: ExitList::Pool(*overflow.handles.get(entry).ok_or(broken)?),
                base: overflow.perp.get(entry).ok_or(broken)?.base,
                generation: *overflow.generations.get(entry).ok_or(broken)?,
            }
        }
    };
    Ok(Some(held))
}

/// The exits on the list of the seat's position `target` that are of `market` and still
/// protect it or wait for their order's fills, by kind, but for the one `except` names,
/// from one walk that judges each exit once (`judge`): with them, the exits of `market`
/// that can never close anything again, as a mask of their positions among the list's
/// exits in list order (`marked_stale`).
#[allow(clippy::too_many_arguments)]
fn standing(
    seat: &Seat,
    store: &OverflowStore<'_>,
    seat_index: u32,
    target: Held,
    market: u8,
    now: i64,
    parents: Option<&Parents<'_>>,
    except: Option<ExitHandle>,
) -> EngineResult<(Standing, u128)> {
    let mut standing = Standing::default();
    let mut stale = 0u128;
    for (at, walked) in Lists::one(store, seat_index, target.list).enumerate() {
        let (_, handle, body) = walked?;
        if Some(handle) == except {
            continue;
        }
        let mut record = ExitRecord::read(body)?;
        if record.market != market {
            continue;
        }
        let judged = judge(
            seat,
            seat_index,
            Some(target),
            &mut record,
            target.list,
            now,
            parents,
        );
        if judged == Judged::Stale {
            stale |= position_bit(at);
        } else {
            standing.add(record.exit_kind, record.trigger)?;
        }
    }
    Ok((standing, stale))
}

/// The bit of position `at` in a mask of a list's exits; none past `u128::BITS`, which no
/// list reaches (`MAX_LIST`).
fn position_bit(at: usize) -> u128 {
    u32::try_from(at)
        .ok()
        .and_then(|at| 1u128.checked_shl(at))
        .unwrap_or(0)
}

/// Whether the exit at position `at` of its list is in the mask `stale` (`standing`).
fn marked_stale(stale: u128, at: usize) -> bool {
    stale & position_bit(at) != 0
}

/// Makes room for the records of `specs` on the seat's list `list` of `market`: the seat's
/// records on the market that no longer protect a position, those `stale` marks
/// (`standing`), are released first, at most `EXIT_LIMIT` (`reap_list`), which gives a
/// place they held back to a placeholder, then `no_room` is asked for what the specs want
/// where they go (`rooms`, `wanted`), which it returns. A refusal of `no_room` keeps the
/// release.
#[allow(clippy::too_many_arguments)]
fn made_room(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat_index: u32,
    list: ExitList,
    market: u8,
    specs: &[ExitSpec],
    stale: u128,
) -> EngineResult<Result<[Room; EXITS_PER_CALL], EngineError>> {
    let marked = |at: usize, _: &mut ExitRecord| marked_stale(stale, at);
    let max = usize::from(EXIT_LIMIT);
    reap_list(seats, store, heap, seat_index, market, list, max, marked)?;
    let rooms = list_rooms(store, seat_index, list, specs)?;
    let ledger = ledger_seats(seats)?;
    let wanted = wanted(&rooms, specs.len())?;
    Ok(match no_room(store, heap, seat_index, wanted, ledger)? {
        Some(refusal) => Err(refusal),
        None => Ok(rooms),
    })
}

/// `rooms` for `specs` on the seat's list `list` as it stands.
fn list_rooms(
    store: &OverflowStore<'_>,
    seat: u32,
    list: ExitList,
    specs: &[ExitSpec],
) -> EngineResult<[Room; EXITS_PER_CALL]> {
    let held = store.exit_list(seat, list)?.held;
    rooms(specs, held, guaranteed_kinds(store, seat, list)?)
}

/// The placeholder of `kind` on the seat's list `list`, when one holds that place, with
/// the node before it.
fn placeholder_on(
    store: &OverflowStore<'_>,
    seat: u32,
    list: ExitList,
    kind: u8,
) -> EngineResult<Option<Listed>> {
    let listed = store.exit_list(seat, list)?;
    if listed.held & place_bit(kind)? == 0 {
        return Ok(None);
    }
    let mut at = listed.head;
    let mut before = None;
    for _ in 0..nodes_of(listed.count, listed.held).min(MAX_LIST) {
        let handle = at.ok_or(EngineError::ChainIncomplete)?;
        let body = store
            .home(seat)?
            .resolve_owned(handle, seat)
            .ok_or(EngineError::ChainIncomplete)?;
        if placeholder_kind(body)? == Some(kind) {
            return Ok(Some(Listed { list, before }));
        }
        before = Some(handle);
        at = next_node(body)?;
    }
    Err(EngineError::ChainIncomplete)
}

/// Gives the node `old`, which follows `place.before` on the seat's list (or heads it when
/// `None`), a new handle (`Pool::reissue`), so no handle it had before names it again, and
/// links the node before it to the new handle. Returns the new handle and the list's head
/// after; the caller writes the head.
fn reissued(
    store: &mut OverflowStore<'_>,
    seat: u32,
    place: Listed,
    old: ExitHandle,
) -> EngineResult<(ExitHandle, Option<ExitHandle>)> {
    let head = store.exit_list(seat, place.list)?.head;
    let page = store.home_mut(seat)?;
    let handle = page.reissue(old)?;
    let head = match place.before {
        None => Some(handle),
        Some(before) => {
            let linked = page
                .resolve_owned_mut(before, seat)
                .ok_or(EngineError::ChainIncomplete)?;
            write_handle(linked, NEXT_AT, Some(handle))?;
            head
        }
    };
    Ok((handle, head))
}

/// The node after `place.before` on the seat's list, its first node when `None`.
fn node_after(store: &OverflowStore<'_>, seat: u32, place: Listed) -> EngineResult<ExitHandle> {
    let next = match place.before {
        None => store.exit_list(seat, place.list)?.head,
        Some(before) => next_node(
            store
                .home(seat)?
                .resolve_owned(before, seat)
                .ok_or(EngineError::ChainIncomplete)?,
        )?,
    };
    next.ok_or(EngineError::ChainIncomplete)
}

/// What a new record covers: a standalone exit covers the position (`share` zero); a
/// parent-bound one `share` basis points of the opening fills of the order `seq` resting
/// at `price`, `cum` lots of them so far, and `done` once that order has left the book
/// (`price` zero then).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Parent {
    seq: u64,
    price: u64,
    share: u16,
    cum: u32,
    done: bool,
}

impl Parent {
    const STANDALONE: Parent = Parent {
        seq: 0,
        price: 0,
        share: 0,
        cum: 0,
        done: false,
    };
}

/// An exit with room on its list, ready to be made: its spec and worst price, the side
/// and market of the position, the list it goes on, the generation it binds, what it
/// covers, where it goes, and the seats of the ledger.
struct NewExit<'a> {
    spec: &'a ExitSpec,
    worst: u64,
    long: bool,
    market: u8,
    list: ExitList,
    economic_gen: u32,
    parent: Parent,
    room: Room,
    ledger: u32,
}

/// Gives the record a slot as its room says: the placeholder of its kind, which it then
/// takes where it is on the list under a new handle (`RECORD_PLACE`), or else a new slot
/// on the seat's home page at the head of the list, with one of its seat's two heap
/// records (`RECORD_GUARANTEED`) or a best-effort one. It takes its tie and binds its
/// generation and the seat's epoch. A record with lots to close (`ExitRecord::has_lots`)
/// is armed in the exit region its mark crosses from; a parent-bound one whose order's
/// fills have given it none yet is parked, holding its heap place and its tie.
fn make_record(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: &Seat,
    seat_index: u32,
    exit: &NewExit<'_>,
) -> EngineResult<ExitHandle> {
    let list = exit.list;
    let listed = store.exit_list(seat_index, list)?;
    let count = listed
        .count
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let placed = match exit.room {
        Room::Place => Some(
            placeholder_on(store, seat_index, list, exit.spec.kind)?
                .ok_or(EngineError::ChainIncomplete)?,
        ),
        Room::Guaranteed | Room::BestEffort => None,
    };
    let (handle, next, place, written) = match placed {
        Some(at) => {
            let old = node_after(store, seat_index, at)?;
            let next = next_node(
                store
                    .home(seat_index)?
                    .resolve_owned(old, seat_index)
                    .ok_or(EngineError::ChainIncomplete)?,
            )?;
            let (handle, head) = reissued(store, seat_index, at, old)?;
            let written = ListHead {
                head,
                count,
                held: listed.held & !place_bit(exit.spec.kind)?,
            };
            (handle, next, RECORD_PLACE, written)
        }
        None => {
            let handle = store
                .home_mut(seat_index)?
                .claim::<ExitKind>(seat_index, false)?;
            let written = ListHead {
                head: Some(handle),
                count,
                held: listed.held,
            };
            (handle, listed.head, 0, written)
        }
    };
    let below = exit.spec.fires_below(exit.long);
    let tie = heap.take_tie()?;
    let first = match exit.room {
        Room::Place => {
            heap.reserve(1)?;
            0
        }
        Room::Guaranteed => {
            heap.reserve(1)?;
            RECORD_GUARANTEED
        }
        Room::BestEffort => {
            heap.reserve_best_effort(1, exit.ledger)?;
            0
        }
    };
    let parent = exit.parent;
    let bound = parent.share != 0;
    let whole = if exit.spec.is_whole() && !bound {
        RECORD_WHOLE
    } else {
        0
    };
    let done = if bound && parent.done {
        RECORD_PARENT_DONE
    } else {
        0
    };
    let parked = ExitRecord {
        trigger: exit.spec.trigger,
        worst: exit.worst,
        expiry: exit.spec.expiry,
        next_attempt: 0,
        parent_seq: parent.seq,
        parent_price: parent.price,
        tie,
        secret: exit.spec.secret,
        next,
        size: if bound { 0 } else { exit.spec.size },
        cum: parent.cum,
        executed: 0,
        economic_gen: exit.economic_gen,
        key_epoch: seat.seat_epoch(),
        ent_id: 0,
        share_bps: parent.share,
        exit_kind: exit.spec.kind,
        flags: whole | place | first | done | if below { RECORD_BELOW } else { 0 },
        region: 0,
        market: exit.market,
    };
    let record = if parked.has_lots() {
        parked.armed_in(heap, seat_index, handle)?
    } else {
        parked
    };
    let body = store
        .home_mut(seat_index)?
        .resolve_owned_mut(handle, seat_index)
        .ok_or(EngineError::PoolStaleHandle)?;
    record.write(body)?;
    store.set_exit_list(seat_index, list, written)?;
    Ok(handle)
}

/// Where a record sits: the list that holds it and the record before it on that list,
/// `None` when it is the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Listed {
    list: ExitList,
    before: Option<ExitHandle>,
}

/// A walk over lists of a seat, its inline slots' in slot order and then its overflow
/// positions' in chain order, that yields each record it reaches with where it is listed
/// and its body. A list that ends before its count, or a link that names no exit of the
/// seat, is `ChainIncomplete`, after which the walk ends.
struct Lists<'s, 'o> {
    store: &'s OverflowStore<'o>,
    seat: u32,
    lists: [Option<ExitList>; MAX_POSITIONS],
    next_list: usize,
    /// Walk every counted record and refuse a list that goes on past its count, as an
    /// audit does; otherwise walk each list at most `MAX_LIST` records.
    whole: bool,
    left: usize,
    at: Option<ExitHandle>,
    /// The places of the list being walked that no placeholder walked so far holds.
    held: u8,
    place: Listed,
}

impl<'s, 'o> Lists<'s, 'o> {
    /// The lists `lists`, until the first `None`, at most `MAX_LIST` records of each.
    fn over(
        store: &'s OverflowStore<'o>,
        seat: u32,
        lists: [Option<ExitList>; MAX_POSITIONS],
    ) -> Self {
        Lists {
            store,
            seat,
            lists,
            next_list: 0,
            whole: false,
            left: 0,
            at: None,
            held: 0,
            place: Listed {
                list: ExitList::Inline(0),
                before: None,
            },
        }
    }

    /// Every list of the seat (`OverflowStore::exit_lists`).
    fn of(store: &'s OverflowStore<'o>, seat: u32) -> EngineResult<Self> {
        Ok(Lists::over(store, seat, store.exit_lists(seat)?))
    }

    /// The seat's list `list` alone.
    fn one(store: &'s OverflowStore<'o>, seat: u32, list: ExitList) -> Self {
        let mut lists = [None; MAX_POSITIONS];
        if let Some(first) = lists.first_mut() {
            *first = Some(list);
        }
        Lists::over(store, seat, lists)
    }

    /// Every list of the seat, each walked to its count and then checked to end there.
    fn whole(store: &'s OverflowStore<'o>, seat: u32) -> EngineResult<Self> {
        Ok(Lists {
            whole: true,
            ..Lists::of(store, seat)?
        })
    }

    /// The next exit, passing over the placeholders between them: each one must hold a
    /// place its list's `held` names, and no two the same.
    fn step(&mut self) -> EngineResult<Option<(Listed, ExitHandle, &'s [u8; POOL_BODY_SIZE])>> {
        loop {
            while self.left == 0 {
                if self.whole && (self.at.is_some() || self.held != 0) {
                    return Err(EngineError::ChainIncomplete);
                }
                let Some(list) = self.lists.get(self.next_list).copied().flatten() else {
                    return Ok(None);
                };
                self.next_list = self.next_list.saturating_add(1);
                let listed = self.store.exit_list(self.seat, list)?;
                let nodes = nodes_of(listed.count, listed.held);
                self.left = if self.whole {
                    nodes
                } else {
                    nodes.min(MAX_LIST)
                };
                self.at = listed.head;
                self.held = listed.held;
                self.place = Listed { list, before: None };
            }
            let handle = self.at.ok_or(EngineError::ChainIncomplete)?;
            let body = self
                .store
                .home(self.seat)?
                .resolve_owned(handle, self.seat)
                .ok_or(EngineError::ChainIncomplete)?;
            let place = self.place;
            self.at = read_handle(body, NEXT_AT)?;
            self.place.before = Some(handle);
            self.left = self.left.saturating_sub(1);
            match placeholder_kind(body)? {
                None => return Ok(Some((place, handle, body))),
                Some(kind) => {
                    let bit = place_bit(kind)?;
                    if self.held & bit == 0 {
                        return Err(EngineError::ChainIncomplete);
                    }
                    self.held &= !bit;
                }
            }
        }
    }
}

impl<'s, 'o> Iterator for Lists<'s, 'o> {
    type Item = EngineResult<(Listed, ExitHandle, &'s [u8; POOL_BODY_SIZE])>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.step() {
            Ok(walked) => walked.map(Ok),
            Err(error) => {
                self.next_list = MAX_POSITIONS;
                self.left = 0;
                self.at = None;
                self.held = 0;
                Some(Err(error))
            }
        }
    }
}

/// Finds where on the seat's list `list` the record `handle` sits, walking it at most its
/// counted length and `MAX_LIST`. Every record of a market is on the list of the seat's
/// slot of that market, so the caller names that list and no other list of the seat is
/// read. `None` when the list does not hold it. A list that ends before its count, or a
/// link that names no exit of the seat, is `ChainIncomplete`.
fn listed(
    store: &OverflowStore<'_>,
    seat: u32,
    list: ExitList,
    handle: ExitHandle,
) -> EngineResult<Option<Listed>> {
    for walked in Lists::one(store, seat, list) {
        let (place, node, _) = walked?;
        if node == handle {
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// One node of a list as a `Cursor` meets it: its handle, and its record when it is an
/// exit (`None` for a placeholder).
struct Node {
    handle: ExitHandle,
    record: Option<ExitRecord>,
}

/// A forward walk over one of a seat's lists that may change the list behind it: a node is
/// read only once the walk reaches it, and the link to the node after it is taken then, so
/// releasing or rewriting the node just met never moves the walk. It meets at most the
/// nodes the list counted when the walk began, and `MAX_LIST`; each placeholder must hold
/// a place the list's `held` named then, no two the same, and a list that ends early or a
/// link that names no exit of the seat is `ChainIncomplete`. It keeps the node before the
/// one it meets next, as the walker says each node stays (`stays`) or goes (`released`),
/// and stops once the list holds no exit, as the list's places or its pool body may then be
/// given back.
struct Cursor {
    seat: u32,
    list: ExitList,
    at: Option<ExitHandle>,
    before: Option<ExitHandle>,
    left: usize,
    held: u8,
    exits: u8,
}

impl Cursor {
    fn new(store: &OverflowStore<'_>, seat: u32, list: ExitList) -> EngineResult<Cursor> {
        let listed = store.exit_list(seat, list)?;
        Ok(Cursor {
            seat,
            list,
            at: listed.head,
            before: None,
            left: nodes_of(listed.count, listed.held).min(MAX_LIST),
            held: listed.held,
            exits: listed.count,
        })
    }

    /// The next node, or `None` once the walk has met every node it may or the list holds
    /// no exit.
    fn next(&mut self, store: &OverflowStore<'_>) -> EngineResult<Option<Node>> {
        if self.left == 0 || self.exits == 0 {
            return Ok(None);
        }
        let handle = self.at.ok_or(EngineError::ChainIncomplete)?;
        let body = store
            .home(self.seat)?
            .resolve_owned(handle, self.seat)
            .ok_or(EngineError::ChainIncomplete)?;
        self.at = next_node(body)?;
        self.left = self.left.saturating_sub(1);
        let record = match placeholder_kind(body)? {
            None => Some(ExitRecord::read(body)?),
            Some(kind) => {
                let bit = place_bit(kind)?;
                if self.held & bit == 0 {
                    return Err(EngineError::ChainIncomplete);
                }
                self.held &= !bit;
                None
            }
        };
        Ok(Some(Node { handle, record }))
    }

    /// Where the node just met sits: its list and the node before it.
    fn listed(&self) -> Listed {
        Listed {
            list: self.list,
            before: self.before,
        }
    }

    /// The node just met stays on the list, under `handle`.
    fn stays(&mut self, handle: ExitHandle) {
        self.before = Some(handle);
    }

    /// The exit just met was released, leaving the placeholder `kept` where it was, or no
    /// node at all.
    fn released(&mut self, kept: Option<ExitHandle>) {
        if let Some(kept) = kept {
            self.before = Some(kept);
        }
        self.exits = self.exits.saturating_sub(1);
    }
}

/// Releases, in one walk of the seat's list `list` (`Cursor`), the exits `stale` picks, at
/// most `max` and in list order. `stale` is asked once of each exit the walk meets, with
/// its position among the list's exits and its record as read then, which it may mark as
/// it judges it. Returns how many went.
fn release_where<F>(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    list: ExitList,
    max: usize,
    mut stale: F,
) -> EngineResult<u32>
where
    F: FnMut(usize, &mut ExitRecord) -> bool,
{
    let mut cursor = Cursor::new(store, seat, list)?;
    let mut released = 0usize;
    let mut exits = 0usize;
    while released < max {
        let Some(node) = cursor.next(store)? else {
            break;
        };
        let Some(mut record) = node.record else {
            cursor.stays(node.handle);
            continue;
        };
        let at = exits;
        exits = exits.saturating_add(1);
        if stale(at, &mut record) {
            let kept = release(
                seats,
                store,
                heap,
                seat,
                node.handle,
                &record,
                cursor.listed(),
            )?;
            cursor.released(kept);
            released = released.saturating_add(1);
        } else {
            cursor.stays(node.handle);
        }
    }
    u32::try_from(released).map_err(|_| EngineError::MathOverflow)
}

/// `release_where` on the seat's list `list` of `market`, then, as every reap ends, the
/// places of the seat's inline slot of `market` given back once it is no longer in use.
#[allow(clippy::too_many_arguments)]
fn reap_list<F>(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    market: u8,
    list: ExitList,
    max: usize,
    stale: F,
) -> EngineResult<u32>
where
    F: FnMut(usize, &mut ExitRecord) -> bool,
{
    let released = release_where(seats, store, heap, seat, list, max, stale)?;
    let owner = usize::try_from(seat)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    if let Some(slot) = owner.slot_index(usize::from(market)) {
        store.release_husk(seat, owner, slot)?;
    }
    Ok(released)
}

/// Removes a record: its heap entry, if it is armed, and its heap place, then its slot. A
/// record that holds its kind's place (`RECORD_PLACE`) becomes that place's placeholder
/// again, where it is on the list, and the placeholder's new handle is returned; any
/// other gives back its best-effort place, leaves its list and gives its slot back. A
/// position that is then no longer in use gives back its places, and an overflow position
/// its pool slot as well (`give_back_unused`).
fn release(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    handle: ExitHandle,
    record: &ExitRecord,
    listed: Listed,
) -> EngineResult<Option<ExitHandle>> {
    if let Some(region) = HeapRegion::from_where(record.region) {
        let id = record
            .ent_id
            .checked_sub(1)
            .ok_or(EngineError::HeapCorrupt)?;
        heap.remove(region, id, record.owner(seat, handle)?)?;
    }
    if record.flags & (RECORD_PLACE | RECORD_GUARANTEED) != 0 {
        heap.release(1)?;
    } else {
        heap.release_best_effort(1)?;
    }
    let list = store.exit_list(seat, listed.list)?;
    let count = list
        .count
        .checked_sub(1)
        .ok_or(EngineError::ChainIncomplete)?;
    let kept = if record.flags & RECORD_PLACE != 0 {
        let bit = place_bit(record.exit_kind)?;
        if list.held & bit != 0 {
            return Err(EngineError::ChainIncomplete);
        }
        let (kept, head) = reissued(store, seat, listed, handle)?;
        *store
            .home_mut(seat)?
            .resolve_owned_mut(kept, seat)
            .ok_or(EngineError::ChainIncomplete)? =
            placeholder(record.exit_kind, record.market, record.next)?;
        let written = ListHead {
            head,
            count,
            held: list.held | bit,
        };
        store.set_exit_list(seat, listed.list, written)?;
        Some(kept)
    } else {
        let head = match listed.before {
            None => record.next,
            Some(before) => {
                let body = store
                    .home_mut(seat)?
                    .resolve_owned_mut(before, seat)
                    .ok_or(EngineError::ChainIncomplete)?;
                write_handle(body, NEXT_AT, record.next)?;
                list.head
            }
        };
        let written = ListHead {
            head,
            count,
            ..list
        };
        store.set_exit_list(seat, listed.list, written)?;
        store.home_mut(seat)?.release(handle)?;
        None
    };
    released_husks(seats, store, seat, listed.list, count)?;
    Ok(kept)
}

/// After a record of the seat's list `list` went, leaving `count` exits on it: gives back
/// the places of the list's inline slot once it is no longer in use, or, for a list of an
/// overflow position that holds no exit any more, the position's pool slot with its places
/// when it is no longer in use. The seat's other inline slots are left to the calls that
/// end their use, so the work depends on this list alone.
fn released_husks(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    seat_index: u32,
    list: ExitList,
    count: u8,
) -> EngineResult<()> {
    match list {
        ExitList::Inline(slot) => {
            let seat = usize::try_from(seat_index)
                .ok()
                .and_then(|at| seats.get(at))
                .ok_or(EngineError::SeatOutOfRange)?;
            store.release_husk(seat_index, seat, slot)
        }
        ExitList::Pool(_) if count == 0 => give_back_unused(seats, store, seat_index),
        ExitList::Pool(_) => Ok(()),
    }
}

/// Gives back the seat's overflow positions that are no longer in use
/// (`OverflowStore::release_unused`) and keeps the seat's count of them, byte 122, equal
/// to its chain's. The seat's version rises when that count changes, as for any call
/// that changes the seat.
fn give_back_unused(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    seat_index: u32,
) -> EngineResult<()> {
    let kept = store.release_unused(seat_index)?;
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get_mut(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    if seat.overflow_count != kept {
        seat.overflow_count = kept;
        seat.version = increment(seat.version)?;
    }
    Ok(())
}

/// Why a pass did nothing. None of these is an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitIdle {
    ExchangePaused,
    MarketPaused,
    /// The market is not a perp.
    NotPerp,
    /// `MarketRisk::usable_mark` found no mark.
    MarkNotUsable,
    /// The pass was asked for none, or more than `MAX_FIRES_PER_PASS`, fires.
    BadBudget,
}

/// What a pass did, in totals only. It names no seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitPass {
    pub idle: Option<ExitIdle>,
    /// Steps taken: records whose order was tried.
    pub fired: u32,
    /// Orders the engine accepted.
    pub placed: u32,
    pub filled_lots: u64,
    /// Records released: spent, stale, or refused for good.
    pub released: u32,
    /// Records moved to the retry region: their order left the position standing, or was
    /// refused for a reason that may pass.
    pub retried: u32,
    /// Retried records the mark no longer crosses, moved back to their exit region.
    pub promoted: u32,
    /// Due records whose close meets no resting order, moved to the retry region with no
    /// step and no order (`meets_no_order`).
    pub unmatched: u32,
    /// The pass ended with work it may have left: it took every step it was given, or a
    /// record was still due when a budget beside the steps ran out. A pass that follows at
    /// once may have something to do.
    pub saturated: bool,
}

/// Where a fire step takes its record from
/// (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, 12.4 step 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    /// The retry region's root, once its retry time has come.
    Retry,
    /// The deeper crossing of the two exit regions' roots (`due_root`).
    Depth,
}

/// The lanes a fire step tries, in order: the depth lane first when the heap says it leads
/// (`TriggerHeap::depth_leads`), else the retry lane first. The lane a step takes its
/// record from hands the lead to the other for the next step, of the same pass or of the
/// next one, whoever sends it and whenever. So while both lanes have a record due they
/// take steps in turn: retried records take at most `ceil(max / 2)` steps of a pass, and
/// no sender, not even one that fires one step at a time, can keep either lane waiting.
fn lanes(depth_leads: bool) -> [Lane; 2] {
    if depth_leads {
        [Lane::Depth, Lane::Retry]
    } else {
        [Lane::Retry, Lane::Depth]
    }
}

/// The root `lane` offers at `mark` and `now`: the retry region's root once its retry time
/// is not after `now`, or `due_root`'s.
fn lane_root(
    heap: &TriggerHeap<'_>,
    lane: Lane,
    mark: u64,
    now: i64,
) -> EngineResult<Option<(HeapRegion, HeapEntry)>> {
    match lane {
        Lane::Depth => due_root(heap, mark),
        Lane::Retry => {
            let root = heap.peek(HeapRegion::Retry)?;
            let due = root.filter(|entry| i64::try_from(entry.key).is_ok_and(|at| at <= now));
            Ok(due.map(|entry| (HeapRegion::Retry, entry)))
        }
    }
}

/// What a pass fires at: the market, its mark and the time.
#[derive(Clone, Copy, Debug)]
struct FireAt {
    market: u8,
    mark: u64,
    now: i64,
}

/// The record `lane` gives the next fire step, once the stale roots in front of it are
/// released (`STALE_POPS_PER_PASS` a pass in all, counted in `stale`), a root that waits
/// for its order's fills is parked out of the heap (which a heap kept by these rules never
/// holds, as only a record with lots to close is armed), and the retried roots the mark no
/// longer crosses are moved back to their exit region (`PROMOTE_PER_PASS` a pass), all of
/// them together at most `CHORES_PER_PASS` a pass. A root is judged once, its order looked
/// for by search only when it is parent-bound and the cheaper checks left it standing
/// (`judge`). `None` when the lane has nothing due, or when its root needs a budget the
/// pass has spent, which marks the pass saturated.
#[allow(clippy::too_many_arguments)]
fn next_due(
    lane: Lane,
    heap: &mut TriggerHeap<'_>,
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    market: &MarketMut<'_>,
    at: FireAt,
    budget: &mut PassBudget,
    pass: &mut ExitPass,
) -> EngineResult<Option<Due>> {
    while let Some((region, entry)) = lane_root(heap, lane, at.mark, at.now)? {
        let parents = Parents::of(market, at.now);
        let due = due_record(seats, store, region, &entry, at, &parents)?;
        if due.judged == Judged::Stale {
            if budget.stale >= STALE_POPS_PER_PASS || !budget.has_chore(pass) {
                pass.saturated = true;
                return Ok(None);
            }
            budget.stale = budget
                .stale
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?;
            retire_with_list(seats, store, heap, &due, &parents, budget, pass)?;
        } else if due.judged == Judged::Waiting {
            if !budget.has_chore(pass) {
                pass.saturated = true;
                return Ok(None);
            }
            park(store, heap, &due, &due.record)?;
            budget.parked = budget
                .parked
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?;
        } else if region == HeapRegion::Retry && !due.record.crossed_at(at.mark) {
            let promoted_all =
                usize::try_from(pass.promoted).map_or(true, |done| done >= PROMOTE_PER_PASS);
            if promoted_all || !budget.has_chore(pass) {
                pass.saturated = true;
                return Ok(None);
            }
            let region = exit_region(due.record.fires_below());
            rearm(
                store,
                heap,
                &due,
                &due.record,
                region,
                due.record.trigger,
                0,
            )?;
            pass.promoted = pass.promoted.saturating_add(1);
        } else {
            return Ok(Some(due));
        }
    }
    Ok(None)
}

/// The root that is due at `mark`, of the exit regions: of two, the deeper crossing,
/// then the older tie, then the lower seat.
fn due_root(heap: &TriggerHeap<'_>, mark: u64) -> EngineResult<Option<(HeapRegion, HeapEntry)>> {
    let depth = |region: HeapRegion| -> EngineResult<Option<(u64, HeapRegion, HeapEntry)>> {
        let Some(entry) = heap.peek(region)? else {
            return Ok(None);
        };
        let trigger = region.value(entry.key);
        let crossed = match region {
            HeapRegion::ExitBelow => trigger.checked_sub(mark),
            _ => mark.checked_sub(trigger),
        };
        Ok(crossed.map(|depth| (depth, region, entry)))
    };
    let above = depth(HeapRegion::ExitAbove)?;
    let below = depth(HeapRegion::ExitBelow)?;
    let first = match (above, below) {
        (Some(a), Some(b)) => {
            let rank = |(depth, _, entry): &(u64, HeapRegion, HeapEntry)| {
                (core::cmp::Reverse(*depth), entry.tie, entry.owner.seat)
            };
            Some(if rank(&b) < rank(&a) { b } else { a })
        }
        (one, None) | (None, one) => one,
    };
    Ok(first.map(|(_, region, entry)| (region, entry)))
}

/// A due record, read back through its heap entry, with its owner's position.
struct Due {
    handle: ExitHandle,
    seat: u32,
    record: ExitRecord,
    listed: Listed,
    judged: Judged,
}

impl Due {
    /// The position's lots, when the record has lots of it to close now.
    fn live(&self) -> Option<i64> {
        match self.judged {
            Judged::Live(base) => Some(base),
            Judged::Waiting | Judged::Stale => None,
        }
    }
}

/// Reads the record a heap entry names and judges it. Every check that ties the entry
/// to its record failing is `HeapCorrupt`: the heap is the market's, and an entry that
/// disagrees with its record means the bytes contradict each other.
fn due_record(
    seats: &[Seat],
    store: &OverflowStore<'_>,
    region: HeapRegion,
    entry: &HeapEntry,
    at: FireAt,
    parents: &Parents<'_>,
) -> EngineResult<Due> {
    let (market, now) = (at.market, at.now);
    let corrupt = EngineError::HeapCorrupt;
    let seat_index = entry.owner.seat;
    let index = entry.owner.slot.checked_sub(1).ok_or(corrupt)?;
    let handle: ExitHandle = Handle::new(index, entry.owner.generation);
    let body = store
        .home(seat_index)?
        .resolve_owned(handle, seat_index)
        .ok_or(corrupt)?;
    let mut record = ExitRecord::read(body).map_err(|_| corrupt)?;
    let id_matches = record.ent_id.checked_sub(1) == Some(entry.id);
    if record.region != region.number() || !id_matches || record.market != market {
        return Err(corrupt);
    }
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(corrupt)?;
    let position = held(seat, seat_index, store, market)?;
    let list = position.ok_or(EngineError::ChainIncomplete)?.list;
    let listed = listed(store, seat_index, list, handle)?.ok_or(EngineError::ChainIncomplete)?;
    let judged = judge(
        seat,
        seat_index,
        position,
        &mut record,
        list,
        now,
        Some(parents),
    );
    Ok(Due {
        handle,
        seat: seat_index,
        record,
        listed,
        judged,
    })
}

/// What a record can do now (6.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Judged {
    /// It protects the position of these lots and has lots of it to close.
    Live(i64),
    /// It covers fills of an order that still rests, and has nothing to close until more
    /// of them come.
    Waiting,
    /// It can never close anything again.
    Stale,
}

/// Whether `record` is stale by what its seat and position alone tell, with no look at the
/// book: the seat is not open, the record expired at `now`, the seat's epoch moved, or the
/// slot's generation in `held` is not the record's (the position it was set on, or the one
/// its order was sent beside, ended or flipped).
fn stale_by_seat(seat: &Seat, held: Held, record: &ExitRecord, now: i64) -> bool {
    let expired = record.expiry != 0 && now > record.expiry;
    let ended = record.economic_gen != held.generation;
    !seat.is_open() || expired || record.key_epoch != seat.seat_epoch() || ended
}

/// Judges `record`, on the seat's list `list`: stale when the seat's position on the
/// record's market (`position`) keeps its list elsewhere, or by its seat (`stale_by_seat`),
/// both before any look at the book; else when the position is not open on the side the
/// record closes, or the record is spent. A parent-bound record whose order `parents` no
/// longer holds resting (with no `parents`, it counts as resting) gets
/// `RECORD_PARENT_DONE`; while its order rests, one with nothing left to close waits, and
/// so does one whose order has opened nothing yet on a flat slot of its generation.
fn judge(
    seat: &Seat,
    seat_index: u32,
    position: Option<Held>,
    record: &mut ExitRecord,
    list: ExitList,
    now: i64,
    parents: Option<&Parents<'_>>,
) -> Judged {
    let Some(held) = position.filter(|held| held.list == list) else {
        return Judged::Stale;
    };
    if stale_by_seat(seat, held, record, now) {
        return Judged::Stale;
    }
    if record.is_parent_bound() && !record.parent_done() {
        let rests = parents.is_none_or(|parents| parents.rests(seat_index, record));
        if !rests {
            record.flags |= RECORD_PARENT_DONE;
        }
    }
    if held.base == 0 {
        return if record.is_parent_bound() && !record.parent_done() {
            Judged::Waiting
        } else {
            Judged::Stale
        };
    }
    if !record.closes_side_of(held.base) || record.spent() {
        return Judged::Stale;
    }
    if record.waiting() {
        return Judged::Waiting;
    }
    Judged::Live(held.base)
}

/// The resting orders of one market as a call sees them, to tell whether the order a
/// parent-bound record covers still rests: it does while the side it rests on holds an
/// order at the record's stored price of that sequence, of the record's seat, that has not
/// expired, found by binary search on the side's price and time order, so a look reads a
/// handful of orders whatever the book holds.
pub struct Parents<'a> {
    bids: &'a [Order],
    asks: &'a [Order],
    now: i64,
}

impl<'a> Parents<'a> {
    /// The live orders of `market`'s book, judged at `now`.
    pub fn of(market: &'a MarketMut<'_>, now: i64) -> Parents<'a> {
        Parents::of_sides(market.book, &*market.bids, &*market.asks, now)
    }

    /// The live orders of `book`, judged at `now`.
    pub fn of_book(book: &'a Book, now: i64) -> Parents<'a> {
        Parents::of_sides(&book.header, &book.bids, &book.asks, now)
    }

    fn of_sides(header: &BookHeader, bids: &'a [Order], asks: &'a [Order], now: i64) -> Self {
        let live = |orders: &'a [Order], count: u32| {
            usize::try_from(count)
                .ok()
                .and_then(|count| orders.get(..count))
                .unwrap_or(orders)
        };
        Parents {
            bids: live(bids, header.bid_count),
            asks: live(asks, header.ask_count),
            now,
        }
    }

    /// Whether the order the parent-bound `record` of `seat` covers still rests: a bid
    /// when the record closes a long, at the record's stored price. A record that stores no
    /// price, made before records stored one, counts its order as resting, so a fill or the
    /// order leaving the book settles it.
    fn rests(&self, seat: u32, record: &ExitRecord) -> bool {
        if record.parent_price == 0 {
            return true;
        }
        let (side, live) = if record.closes_long() {
            (Side::Bid, self.bids)
        } else {
            (Side::Ask, self.asks)
        };
        parent_rests(
            live,
            side,
            record.parent_price,
            record.parent_seq,
            seat,
            self.now,
        )
    }
}

/// The owner takes back one of its exits on `market` by the handle its set returned: the
/// record leaves the heap and its list, and its slot and heap place are given back, with
/// the pool slot of an overflow position it was the last exit of that is no longer in use.
///
/// The outer error is a call that cannot be made: a seat out of range, not open or not
/// the trader's, or bytes that contradict each other. The inner one is `ExitNotFound`
/// when no exit of the seat on `market` answers to the handle (never set, released since,
/// another seat's or another market's), which nothing has been written for.
pub fn cancel_exit(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    market: u8,
    trader: Trader<'_>,
    handle: ExitHandle,
) -> EngineResult<Result<(), EngineError>> {
    let seat = *owned_seat(seats, trader)?;
    let Some(body) = store.home(trader.seat)?.resolve_owned(handle, trader.seat) else {
        return Ok(Err(EngineError::ExitNotFound));
    };
    if placeholder_kind(body)?.is_some() {
        return Ok(Err(EngineError::ExitNotFound));
    }
    let record = ExitRecord::read(body)?;
    if record.market != market {
        return Ok(Err(EngineError::ExitNotFound));
    }
    let list = held(&seat, trader.seat, store, market)?
        .ok_or(EngineError::ChainIncomplete)?
        .list;
    let listed = listed(store, trader.seat, list, handle)?.ok_or(EngineError::ChainIncomplete)?;
    release(seats, store, heap, trader.seat, handle, &record, listed)?;
    Ok(Ok(()))
}

/// The owner takes back every exit of its position on `market` at once, without a handle:
/// each record on the position's list leaves the heap and the list, a place it held goes
/// back to a placeholder, and the rest give back their slots, as `cancel_exit` gives back
/// one. Records that no longer protect anything go too. The position itself is left as it
/// is. Returns how many records went; a seat that holds no slot of `market` has none. The
/// list is walked from its head once a record (`Lists`, the walker the list and the fire
/// pass share), at most the list's count of records, so the work is at most
/// `MAX_LIST` releases.
pub fn cancel_exits(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    market: u8,
    trader: Trader<'_>,
) -> EngineResult<u32> {
    let seat = *owned_seat(seats, trader)?;
    let Some(target) = held(&seat, trader.seat, store, market)? else {
        return Ok(0);
    };
    let count = store.exit_list(trader.seat, target.list)?.count;
    for _ in 0..count {
        let first = Lists::one(store, trader.seat, target.list).next();
        let (listed, handle, body) = first.ok_or(EngineError::ChainIncomplete)??;
        let record = ExitRecord::read(body)?;
        if record.market != market {
            return Err(EngineError::ChainIncomplete);
        }
        release(seats, store, heap, trader.seat, handle, &record, listed)?;
    }
    Ok(u32::from(count))
}

/// Bytes of one `ExitView`.
pub const EXIT_VIEW_LEN: usize = 64;
/// `ExitView::state`: the exit rides on an order that rests and has nothing to close until
/// more of it fills.
pub const EXIT_VIEW_WAITING: u8 = 1;
/// `ExitView::state`: the exit waits in the heap for the mark to reach its trigger.
pub const EXIT_VIEW_ARMED: u8 = 2;
/// `ExitView::state`: the exit was tried and waits to be tried again.
pub const EXIT_VIEW_RETRY: u8 = 3;
/// `ExitView::flags` bits.
pub const EXIT_VIEW_WHOLE: u8 = 1;
pub const EXIT_VIEW_BELOW: u8 = 2;
pub const EXIT_VIEW_PARENT_DONE: u8 = 4;
pub const EXIT_VIEW_UNFILLABLE: u8 = 8;
pub const EXIT_VIEW_BLOCKED: u8 = 16;

/// One live exit as its owner reads it in its own view
/// (`docs/next-layout/07-orders-seats-and-trader-calls.md`, 7). It carries the handle that
/// cancels or replaces the exit, `slot | generation << 32` as `cancel_trigger_v4` takes it,
/// and never the receipt secret, the heap entry, the list link or the key epoch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ExitView {
    /// `EXIT_TAKE_PROFIT` or `EXIT_STOP_LOSS`.
    pub kind: u8,
    pub state: u8,
    pub flags: u8,
    pub _reserved: u8,
    /// The share of its order's fills an exit an order carries covers; zero for one set on
    /// its own.
    pub share_bps: u16,
    pub _reserved_share: [u8; 2],
    pub trigger: u64,
    pub worst: u64,
    pub expiry: i64,
    /// The order an exit an order carries rides on; zero for one set on its own.
    pub parent_seq: u64,
    /// The fixed size of an exit set on its own on part of the position; zero otherwise.
    pub lots: u32,
    pub executed: u32,
    /// The lots the exit would close if it fired now.
    pub armed: u32,
    /// The opening fills of its order an exit an order carries has seen.
    pub cum: u32,
    pub handle: u64,
}

const _: () = assert!(core::mem::size_of::<ExitView>() == EXIT_VIEW_LEN);

/// The live exits of one position, at most `EXIT_LIMIT`, in the order its list holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitViews {
    count: u8,
    views: [ExitView; EXITS_PER_CALL],
}

impl ExitViews {
    pub fn listed(&self) -> &[ExitView] {
        self.views.get(..usize::from(self.count)).unwrap_or(&[])
    }

    /// More live exits than `EXIT_LIMIT` on one list would break the limit every set and
    /// every order keeps.
    pub fn push(&mut self, view: ExitView) -> EngineResult<()> {
        let slot = self
            .views
            .get_mut(usize::from(self.count))
            .ok_or(EngineError::InvariantBroken)?;
        *slot = view;
        self.count = self.count.checked_add(1).ok_or(EngineError::MathOverflow)?;
        Ok(())
    }
}

impl ExitRecord {
    fn view(&self, handle: ExitHandle, state: u8, armed: u64) -> EngineResult<ExitView> {
        let bit = |on: bool, bit: u8| if on { bit } else { 0 };
        let flags = bit(self.is_whole(), EXIT_VIEW_WHOLE)
            | bit(self.fires_below(), EXIT_VIEW_BELOW)
            | bit(self.parent_done(), EXIT_VIEW_PARENT_DONE)
            | bit(self.flags & RECORD_UNFILLABLE != 0, EXIT_VIEW_UNFILLABLE)
            | bit(self.flags & RECORD_BLOCKED != 0, EXIT_VIEW_BLOCKED);
        Ok(ExitView {
            kind: self.exit_kind,
            state,
            flags,
            share_bps: self.share_bps,
            trigger: self.trigger,
            worst: self.worst,
            expiry: self.expiry,
            parent_seq: self.parent_seq,
            lots: self.size,
            executed: self.executed,
            armed: u32::try_from(armed).unwrap_or(u32::MAX),
            cum: self.cum,
            handle: stored_handle(handle)?,
            ..ExitView::default()
        })
    }
}

/// The first byte of `SeatSnapshot::_padding` in a snapshot whose order region holds exit
/// views instead of orders; the second byte is their count. A sync writes orders and a
/// zero there.
pub const EXITS_LISTED: u8 = 1;

/// Lays `views` into the snapshot's order region, where a sync lays orders, with no order
/// counted beside them, and marks the snapshot as a list of exits. Eight views fill 512 of
/// the region's 2,048 bytes; the rest is cleared. The seat part of the snapshot is the
/// caller's to write, as a sync writes it.
pub fn lay_exit_views(out: &mut SeatSnapshot, views: &ExitViews) {
    out.order_count = 0;
    out._padding = [EXITS_LISTED, views.count, 0, 0, 0, 0];
    let region: &mut [u8] = bytemuck::cast_slice_mut(&mut out.orders);
    region.fill(0);
    let listed: &[u8] = bytemuck::cast_slice(views.listed());
    if let Some(room) = region.get_mut(..listed.len()) {
        room.copy_from_slice(listed);
    }
}

const _: () = assert!(EXITS_PER_CALL * EXIT_VIEW_LEN <= MAX_OPEN_ORDERS * 64);

/// The trader's live exits on `market`, for its own view: every record on its position's
/// list that still protects the position or waits for its order's fills (`judge`, the
/// order judged against `parents`), in list order. A record that can never close anything
/// again is left out, as the next set, reap or pass releases it. Reads and writes nothing
/// but the seat's own list; a seat with no slot of `market` lists nothing.
pub fn exit_views(
    seats: &[Seat],
    store: &OverflowStore<'_>,
    market: u8,
    trader: Trader<'_>,
    now: i64,
    parents: Option<&Parents<'_>>,
) -> EngineResult<ExitViews> {
    let seat = owned_seat(seats, trader)?;
    let mut views = ExitViews::default();
    let position = held(seat, trader.seat, store, market)?;
    let Some(target) = position else {
        return Ok(views);
    };
    for walked in Lists::one(store, trader.seat, target.list) {
        let (_, handle, body) = walked?;
        let mut record = ExitRecord::read(body)?;
        let judged = judge(
            seat,
            trader.seat,
            position,
            &mut record,
            target.list,
            now,
            parents,
        );
        let view = match judged {
            Judged::Stale => continue,
            Judged::Waiting => record.view(handle, EXIT_VIEW_WAITING, 0)?,
            Judged::Live(base) => {
                let state = if record.region == HeapRegion::Retry.number() {
                    EXIT_VIEW_RETRY
                } else {
                    EXIT_VIEW_ARMED
                };
                record.view(handle, state, record.armed(base.unsigned_abs()))?
            }
        };
        views.push(view)?;
    }
    Ok(views)
}

/// One of the seat's exits on `market` that `handle` names and that still protects its
/// position or waits for its order's fills, with where it is listed and the position, or
/// `None` when there is no such exit.
fn live_exit(
    seat: &Seat,
    store: &OverflowStore<'_>,
    seat_index: u32,
    market: u8,
    handle: ExitHandle,
    now: i64,
    parents: Option<&Parents<'_>>,
) -> EngineResult<Option<(ExitRecord, Listed, Held)>> {
    let Some(body) = store.home(seat_index)?.resolve_owned(handle, seat_index) else {
        return Ok(None);
    };
    if placeholder_kind(body)?.is_some() {
        return Ok(None);
    }
    let mut record = ExitRecord::read(body)?;
    if record.market != market {
        return Ok(None);
    }
    let position = held(seat, seat_index, store, market)?;
    let target = position.ok_or(EngineError::ChainIncomplete)?;
    let listed =
        listed(store, seat_index, target.list, handle)?.ok_or(EngineError::ChainIncomplete)?;
    let judged = judge(
        seat,
        seat_index,
        position,
        &mut record,
        target.list,
        now,
        parents,
    );
    Ok((judged != Judged::Stale).then_some((record, listed, target)))
}

/// The owner replaces one of its exits on `params`' market, named by `handle`, with
/// `spec`, all or nothing: as if it cancelled the exit and set `spec` in the same call,
/// but the new exit takes the old one's slot and place on the list and its heap room, so
/// it claims no slot and no best-effort room and can never be refused for room. The old
/// handle names nothing from then on; the new one is returned. `spec` must be of the same
/// kind, and is checked as `set_exits` checks a spec, against the position and the
/// position's other exits; the new exit is one set on its own, so an exit an order carried
/// becomes a plain exit of `spec`.
///
/// The outer error is one the call must fail on: a spec that contradicts itself, a market
/// that is not a perp, a seat that is not the trader's, or bytes that contradict each
/// other. The inner one, before anything is written: `ExitNotFound` when no exit of the
/// seat on the market that still protects a position answers to the handle, and
/// `ExitInvalid` or `ExitLimit` when `set_exits` would refuse `spec` on the position.
#[allow(clippy::too_many_arguments)]
pub fn replace_exit(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    params: &MarketParams,
    mark: Option<u64>,
    now: i64,
    trader: Trader<'_>,
    handle: ExitHandle,
    spec: &ExitSpec,
    parents: Option<&Parents<'_>>,
) -> EngineResult<Result<ExitHandle, EngineError>> {
    spec.check_form()?;
    if params.kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    let seat = *owned_seat(seats, trader)?;
    let market = params.market_id;
    let found = live_exit(&seat, store, trader.seat, market, handle, now, parents)?;
    let Some((old, listed, target)) = found else {
        return Ok(Err(EngineError::ExitNotFound));
    };
    let mark = mark.filter(|mark| *mark != 0);
    let (Some(mark), true) = (mark, target.base != 0 && spec.kind == old.exit_kind) else {
        return Ok(Err(EngineError::ExitInvalid));
    };
    let long = target.base > 0;
    let worst = match checked_exit(spec, params, long, target.base.unsigned_abs(), mark, now) {
        Ok(checked) => checked,
        Err(EngineError::ExitInvalid) => return Ok(Err(EngineError::ExitInvalid)),
        Err(error) => return Err(error),
    };
    let (mut standing, _) = standing(
        &seat,
        store,
        trader.seat,
        target,
        market,
        now,
        parents,
        Some(handle),
    )?;
    standing.add(spec.kind, spec.trigger)?;
    if let Some(refusal) = standing.refusal(long) {
        return Ok(Err(refusal));
    }
    if let Some(region) = HeapRegion::from_where(old.region) {
        let id = old.ent_id.checked_sub(1).ok_or(EngineError::HeapCorrupt)?;
        heap.remove(region, id, old.owner(trader.seat, handle)?)?;
    }
    let (new, head) = reissued(store, trader.seat, listed, handle)?;
    let list = store.exit_list(trader.seat, listed.list)?;
    store.set_exit_list(trader.seat, listed.list, ListHead { head, ..list })?;
    let below = spec.fires_below(long);
    let region = exit_region(below);
    let tie = heap.take_tie()?;
    let id = heap.insert(region, spec.trigger, tie, old.owner(trader.seat, new)?)?;
    let whole = if spec.is_whole() { RECORD_WHOLE } else { 0 };
    let side = if below { RECORD_BELOW } else { 0 };
    let replaced = ExitRecord {
        trigger: spec.trigger,
        worst,
        expiry: spec.expiry,
        next_attempt: 0,
        parent_seq: 0,
        parent_price: 0,
        tie,
        secret: spec.secret,
        next: old.next,
        size: spec.size,
        cum: 0,
        executed: 0,
        economic_gen: target.generation,
        key_epoch: seat.seat_epoch(),
        ent_id: id.checked_add(1).ok_or(EngineError::MathOverflow)?,
        share_bps: 0,
        exit_kind: spec.kind,
        flags: (old.flags & (RECORD_PLACE | RECORD_GUARANTEED)) | whole | side,
        region: region.number(),
        market,
    };
    let body = store
        .home_mut(trader.seat)?
        .resolve_owned_mut(new, trader.seat)
        .ok_or(EngineError::PoolStaleHandle)?;
    replaced.write(body)?;
    Ok(Ok(new))
}

/// Anyone releases up to `max` records of the seat on `market` that can never close
/// anything again: its seat's epoch moved, it expired, its position ended, flipped or left
/// the slot, or it covers an order's fills and that order left the book, judged against
/// `parents` (none counts every order as resting), with no fill or with all its share
/// closed. A record that still protects a position or waits for its order is left as it
/// is. The list of the seat's slot of `market` is walked once from its head, each record
/// judged once (`release_where`). An overflow position whose last record goes gives its
/// pool slot back once it is no longer in use, and the seat's inline slot of `market`,
/// once no longer in use, its places; the seat's other markets are neither walked nor
/// given back, so the work depends on the list of `market` alone. Returns how many records
/// it released; an error means the bytes contradict each other or the seat is out of
/// range.
#[allow(clippy::too_many_arguments)]
pub fn reap_exits(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    market: u8,
    now: i64,
    max: usize,
    parents: Option<&Parents<'_>>,
) -> EngineResult<u32> {
    let owner = *usize::try_from(seat)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    let position = held(&owner, seat, store, market)?;
    let Some(list) = position.map(|held| held.list) else {
        if let Some(slot) = owner.slot_index(usize::from(market)) {
            store.release_husk(seat, &owner, slot)?;
        }
        return Ok(0);
    };
    let stale = |_: usize, record: &mut ExitRecord| {
        record.market == market
            && judge(&owner, seat, position, record, list, now, parents) == Judged::Stale
    };
    reap_list(seats, store, heap, seat, market, list, max, stale)
}

/// Whether the record still protects a position once its order ran: the position its list
/// belongs to is open and of the record's generation.
fn still_live(seats: &[Seat], store: &OverflowStore<'_>, due: &Due) -> EngineResult<bool> {
    let Some(seat) = usize::try_from(due.seat).ok().and_then(|at| seats.get(at)) else {
        return Ok(false);
    };
    let position = held(seat, due.seat, store, due.record.market)?;
    Ok(position.is_some_and(|held| {
        held.list == due.listed.list && held.generation == due.record.economic_gen && held.base != 0
    }))
}

/// One pass of firing over the market's exits. Anyone may run it: it takes up to
/// `rules.max` steps, and each fires one due record: it places the owner's own reduce-only
/// market order of the lots the record closes (`ExitRecord::armed`: the whole live
/// position, or what is left of a fixed size, never more than the position) at the
/// record's worst price clipped into the bands around the mark, with the record's secret,
/// through `place_order_under` with the pool and the market's heap, taking at most
/// `FIRED_ORDER_STEPS` steps, metered by the unit table (`FIRED_ORDER_FILLS` fills, a fill
/// costing `FILL_UNITS` of a step's `STEP_UNITS`), where under a stop one resting order
/// whose maker a fill could only grow is held back at `HOLD_UNITS`, and the first
/// `FIRED_ORDER_REMOVALS` held back are removed once its budget ends on them, one under a
/// shared budget as well, as for a trader's reduce-only order.
///
/// A step takes its record from one of two lanes (`lanes`): the retry lane, the retry
/// region's root once its retry time has come, first in first out, and the depth lane,
/// of the two exit regions' roots that are due the deeper crossing, then the older tie,
/// then the lower seat. The lanes take turns leading from step to step and from pass to
/// pass, so while both have a record due, neither waits more than one step. A record
/// whose position ended or flipped, whose seat's epoch moved, that expired, or that is no
/// longer on its position's list is released with no order, at most `STALE_POPS_PER_PASS`
/// a pass; a retried record whose trigger the mark no longer crosses goes back to its exit
/// region, at most `PROMOTE_PER_PASS` a pass; none of these is a step. Only a record with
/// lots to close is in the heap, so a record that waits for fills of the order it rides on
/// is never due; one met all the same is parked out of the heap as a chore. A record whose
/// close meets no resting order (`meets_no_order`) goes to the retry region with no order
/// and hands the lead to the other lane, as a chore while the pass has one left
/// (`CHORES_PER_PASS`) and as a step once it has none. The pass says whether it may have
/// left work (`ExitPass::saturated`).
///
/// The lots a fixed-size record's order fills are added to its `executed`. A record whose
/// position is flat or of another generation after its order, or a fixed-size one that
/// has closed all its lots, is spent and released; one refused for good (`is_permanent`, a
/// band refusal, or no worst price inside the bands) is released. A parent-bound record
/// that closed every lot its order's fills gave it is judged on the book as its order left
/// it: while its order rests, it is parked out of the heap, by the entry id and owner it
/// saved, to be armed again by the order's next fill; once its order is gone, it is spent
/// and released. Whenever a record goes
/// because its position ended, the other records on that position's list that no longer
/// protect a position go with it in the same step (`retire_with_list`), so a position's
/// take profit dies with the position its stop loss closed. Any other outcome moves the
/// record to the retry region to be tried again `rules.retry_delay` seconds later (at
/// least one), so no record is tried twice in one pass and none holds up the records
/// behind it: an order that left part of its lots standing, a part of the position below
/// the market's smallest order, for which nothing is placed and the record is marked
/// `RECORD_UNFILLABLE`, a refusal for margin, marked `RECORD_BLOCKED`, or another refusal
/// that may pass. An accepted order clears both marks. Nothing happens while the exchange
/// or the market is paused, for a market that is not a perp, or without a usable mark.
///
/// An error fails the pass and the caller must discard it: bytes that contradict each
/// other, or an order that failed in a way no retry mends (`after_refusal`), or after its
/// journal concluded (`attempt_place`).
#[allow(clippy::too_many_arguments)]
pub fn fire_exits<A>(
    heap: &mut TriggerHeap<'_>,
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    store: &mut OverflowStore<'_>,
    env: &Env<'_>,
    trading: Trading,
    fills: &mut Fills,
    rules: &FireRules,
    mut after_each: A,
) -> EngineResult<ExitPass>
where
    A: FnMut(&Fills, &PlaceOutcome),
{
    let mut pass = ExitPass::default();
    let mark = match firing_mark(market, env, rules.max) {
        Ok(mark) => mark,
        Err(why) => {
            pass.idle = Some(why);
            return Ok(pass);
        }
    };
    let retry_at = env
        .now
        .checked_add(rules.retry_delay.max(1))
        .ok_or(EngineError::MathOverflow)?;
    let env = &Env {
        max_steps: fired_order_steps(env.max_steps),
        ..*env
    };
    let at = FireAt {
        market: market.params.market_id,
        mark,
        now: env.now,
    };
    let mut budget = PassBudget::default();
    while usize::try_from(pass.fired).is_ok_and(|fired| fired < rules.max) {
        let taken = take_due(
            heap,
            ledger.seats,
            store,
            market,
            at,
            &mut budget,
            &mut pass,
        )?;
        let Some((lane, due)) = taken else {
            break;
        };
        heap.set_depth_leads(lane == Lane::Retry)?;
        let close = closing_order(market.params, &due, mark)?;
        if meets_no_order(market, &close)? && budget.has_chore(&pass) {
            to_retry(store, heap, &due, &due.record, retry_at)?;
            pass.unmatched = pass.unmatched.saturating_add(1);
            continue;
        }
        pass.fired = pass.fired.saturating_add(1);
        if usize::try_from(pass.fired).is_ok_and(|fired| fired >= rules.max) {
            pass.saturated = true;
        }
        let order = match close {
            Close::Order(order) => order,
            Close::Unclippable => {
                retire(ledger.seats, store, heap, &due, &mut pass)?;
                continue;
            }
            Close::BelowMinimum => {
                let record = marked(&due.record, RECORD_UNFILLABLE);
                retry(store, heap, &due, &record, retry_at, &mut pass)?;
                continue;
            }
        };
        let owner = owner_of(ledger.seats, due.seat)?;
        let trader = Trader {
            seat: due.seat,
            owner: &owner,
        };
        let placed = attempt_place(
            ledger,
            market,
            journal,
            Some(&mut *store),
            env,
            trader,
            &order,
            MinimumNotional::ClosingExempt,
            trading,
            true,
            Some(&mut *heap),
            fills,
        )?;
        let after = match placed {
            Ok(outcome) => {
                pass.placed = pass.placed.saturating_add(1);
                pass.filled_lots = pass.filled_lots.saturating_add(outcome.filled);
                after_each(fills, &outcome);
                Some(executed(&due.record, outcome.filled)?)
            }
            Err(error) => after_refusal(error)?.map(|mark| marked(&due.record, mark)),
        };
        let parents = Parents::of(market, env.now);
        if !still_live(ledger.seats, store, &due)? {
            retire_with_list(
                ledger.seats,
                store,
                heap,
                &due,
                &parents,
                &mut budget,
                &mut pass,
            )?;
            continue;
        }
        match after {
            Some(record) if record.waiting() => {
                if parents.rests(due.seat, &record) {
                    park(store, heap, &due, &record)?;
                } else {
                    retire(ledger.seats, store, heap, &due, &mut pass)?;
                }
            }
            Some(record) if !record.spent() => {
                retry(store, heap, &due, &record, retry_at, &mut pass)?;
            }
            _ => retire(ledger.seats, store, heap, &due, &mut pass)?,
        }
    }
    Ok(pass)
}

/// The journal entries `fire_exits` needs for a pass given the step limit `max_steps`: those
/// of the order it places at `fired_order_steps`, with its removals.
pub fn fire_journal_entries(max_steps: u32) -> usize {
    place_journal_entries(fired_order_steps(max_steps), Trading::Stopped, true)
        .unwrap_or(usize::MAX)
}

/// The step limit of an order a fire places: the caller's, at most `FIRED_ORDER_STEPS`. A
/// caller's limit beyond the engine's is left as it is, so the order refuses it
/// (`StepLimitTooLarge`) and the pass fails, as for any order.
fn fired_order_steps(steps: u32) -> u32 {
    if usize::try_from(steps).is_ok_and(|steps| steps <= MAX_FILLS) {
        steps.min(FIRED_ORDER_STEPS)
    } else {
        steps
    }
}

/// What a fired order's refusal does to its record: `Some` of the mark it is retried with
/// (`refusal_mark`), or `None` when it is refused for good and released (`is_permanent`,
/// or a band refusal). An error no retry can mend, because it is about the call or the
/// bytes and not the record (`fails_the_pass`), is returned, and the pass fails with it.
fn after_refusal(error: EngineError) -> EngineResult<Option<u8>> {
    if fails_the_pass(error) {
        return Err(error);
    }
    if is_permanent(error) || error == EngineError::PriceOutsideBand {
        return Ok(None);
    }
    Ok(Some(refusal_mark(error)))
}

/// Errors a fired order may be refused with that say the call or the bytes are wrong and
/// not the record: arithmetic that does not fit or an invariant that does not hold, a
/// step budget or journal the program sized wrong, a market whose data the caller did not
/// supply, and pool, list or risk bytes that contradict each other. Retrying the record
/// would hide them, and a pass with a market's data left out would push every due record
/// back by the retry delay, so they fail the pass, which changes nothing.
fn fails_the_pass(error: EngineError) -> bool {
    matches!(
        error,
        EngineError::MathOverflow
            | EngineError::InvariantBroken
            | EngineError::InvalidMarketParams
            | EngineError::MarketMismatch
            | EngineError::JournalFull
            | EngineError::StepLimitTooLarge
            | EngineError::MarketDataMissing
            | EngineError::PoolStaleHandle
            | EngineError::PoolCorrupt
            | EngineError::PoolCapacity
            | EngineError::HeapCorrupt
            | EngineError::HeapCapacity
            | EngineError::ChainIncomplete
            | EngineError::RiskPageCorrupt
            | EngineError::RiskPageMismatch
            | EngineError::RiskRowMissing
    )
}

/// The record after an accepted order filled `filled` lots: a fixed-size record counts them
/// in `executed`, a whole one never does, and neither keeps a mark of an earlier attempt.
fn executed(record: &ExitRecord, filled: u64) -> EngineResult<ExitRecord> {
    let executed = if record.is_whole() {
        record.executed
    } else {
        let filled = u32::try_from(filled).map_err(|_| EngineError::MathOverflow)?;
        record
            .executed
            .checked_add(filled)
            .ok_or(EngineError::MathOverflow)?
    };
    Ok(ExitRecord {
        executed,
        ..marked(record, 0)
    })
}

/// The record with the marks of its last attempt, `RECORD_UNFILLABLE`, `RECORD_BLOCKED` or
/// none, in place of the earlier ones.
fn marked(record: &ExitRecord, mark: u8) -> ExitRecord {
    ExitRecord {
        flags: record.flags & !(RECORD_UNFILLABLE | RECORD_BLOCKED) | mark,
        ..*record
    }
}

/// The mark a refusal that may pass leaves on its record: `RECORD_UNFILLABLE` for an order
/// below the market's smallest, `RECORD_BLOCKED` for want of margin, none for the others.
fn refusal_mark(error: EngineError) -> u8 {
    match error {
        EngineError::SizeTooSmall | EngineError::NotionalTooSmall => RECORD_UNFILLABLE,
        EngineError::InsufficientMargin => RECORD_BLOCKED,
        _ => 0,
    }
}

/// The record the next step of a pass fires, and the lane it came from: the lane that
/// leads, or the other when the leading one has nothing due (`lanes`, `next_due`).
#[allow(clippy::too_many_arguments)]
fn take_due(
    heap: &mut TriggerHeap<'_>,
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    market: &MarketMut<'_>,
    at: FireAt,
    budget: &mut PassBudget,
    pass: &mut ExitPass,
) -> EngineResult<Option<(Lane, Due)>> {
    for lane in lanes(heap.depth_leads()?) {
        if let Some(due) = next_due(lane, heap, seats, store, market, at, budget, pass)? {
            return Ok(Some((lane, due)));
        }
    }
    Ok(None)
}

/// What a due record places.
enum Close {
    Order(NewOrder),
    /// No worst price is inside the bands: refused for good.
    Unclippable,
    /// The lots it closes are a part of the position below the market's smallest order at
    /// the clipped worst price: nothing is placed.
    BelowMinimum,
}

/// The owner's reduce-only market order that closes the lots the due record arms
/// (`ExitRecord::armed`) at its worst price clipped into the bands around `mark`. An
/// order of the whole live position is raised to the market's smallest order at that
/// price, which the reduce-only clamp brings back to the position; a part of it is never
/// raised, so an order never closes more than the record may.
fn closing_order(params: &MarketParams, due: &Due, mark: u64) -> EngineResult<Close> {
    let base = due.live().ok_or(EngineError::InvariantBroken)?;
    let side = if base > 0 { Side::Ask } else { Side::Bid };
    let clipped = clip_worst(side, due.record.worst, mark, params.band_bps, params.tick)
        .map_err(|_| EngineError::MathOverflow)?;
    let Some(worst) = clipped else {
        return Ok(Close::Unclippable);
    };
    let live = base.unsigned_abs();
    let armed = due.record.armed(live);
    let smallest = smallest_at(params, worst)?;
    let size = if armed == live {
        live.max(smallest)
    } else if armed >= smallest {
        armed
    } else {
        return Ok(Close::BelowMinimum);
    };
    Ok(Close::Order(NewOrder {
        side,
        order_type: OrderType::Market,
        price: worst,
        size,
        secret: due.record.secret,
        reduce_only: true,
        expiry: 0,
    }))
}

/// The owner of the seat a heap entry names; a seat the ledger does not hold is
/// `HeapCorrupt`.
fn owner_of(seats: &[Seat], seat: u32) -> EngineResult<[u8; 32]> {
    usize::try_from(seat)
        .ok()
        .and_then(|at| seats.get(at))
        .map(|seat| seat.owner)
        .ok_or(EngineError::HeapCorrupt)
}

/// Moves the due record's heap entry into `to`, keyed by `value`, and writes `record`
/// into its body with that region and the retry time `next_attempt`.
fn rearm(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    record: &ExitRecord,
    to: HeapRegion,
    value: u64,
    next_attempt: i64,
) -> EngineResult<()> {
    let from = HeapRegion::from_where(due.record.region).ok_or(EngineError::HeapCorrupt)?;
    let id = due
        .record
        .ent_id
        .checked_sub(1)
        .ok_or(EngineError::HeapCorrupt)?;
    let owner = due.record.owner(due.seat, due.handle)?;
    heap.move_entry(from, to, id, owner, value)?;
    let record = ExitRecord {
        region: to.number(),
        next_attempt,
        ..*record
    };
    let body = store
        .home_mut(due.seat)?
        .resolve_owned_mut(due.handle, due.seat)
        .ok_or(EngineError::ChainIncomplete)?;
    record.write(body)
}

/// Moves the due record to the back of the retry region as `record`, to be tried again at
/// `at`, and counts it in the pass.
fn retry(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    record: &ExitRecord,
    at: i64,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    to_retry(store, heap, due, record, at)?;
    pass.retried = pass.retried.saturating_add(1);
    Ok(())
}

/// Moves the due record to the back of the retry region as `record`, to be tried again at
/// `at`.
fn to_retry(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    record: &ExitRecord,
    at: i64,
) -> EngineResult<()> {
    let key = u64::try_from(at).map_err(|_| EngineError::MathOverflow)?;
    rearm(store, heap, due, record, HeapRegion::Retry, key, at)
}

/// Whether `close` is an order that meets no resting order: the other side of the book is
/// empty, or its best order does not cross the order's price, the record's worst price
/// clipped into the bands. Such an order would fill nothing and remove nothing, so its
/// record is moved to the retry region as a chore of the pass instead of taking a step
/// (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, 12.4 as built): exits that
/// cannot fill, however many, cost a pass its chores and not the fires of an exit behind
/// them that can, and either way nothing public moves.
fn meets_no_order(market: &MarketMut<'_>, close: &Close) -> EngineResult<bool> {
    let Close::Order(order) = close else {
        return Ok(false);
    };
    let best = market.live(order.side.opposite())?.last();
    Ok(!best.is_some_and(|best| crosses(order.side, order.price, best.price)))
}

/// The mark a pass fires at, or why it does nothing: a budget outside
/// `1..=MAX_FIRES_PER_PASS`, a pause of the exchange or the market, a market that is not
/// a perp, or no usable mark.
fn firing_mark(market: &MarketMut<'_>, env: &Env<'_>, max: usize) -> Result<u64, ExitIdle> {
    if !(1..=MAX_FIRES_PER_PASS).contains(&max) {
        return Err(ExitIdle::BadBudget);
    }
    if env.exchange_paused {
        return Err(ExitIdle::ExchangePaused);
    }
    if market.params.kind() != Ok(MarketKind::Perp) {
        return Err(ExitIdle::NotPerp);
    }
    if market.params.status == STATUS_PAUSED {
        return Err(ExitIdle::MarketPaused);
    }
    let risk = MarketRisk::new(market.params, market.price, market.book);
    risk.usable_mark(env.now)
        .filter(|mark| *mark != 0)
        .ok_or(ExitIdle::MarkNotUsable)
}

/// Releases the due record with no further order and counts it in the pass.
fn retire(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    release(
        seats,
        store,
        heap,
        due.seat,
        due.handle,
        &due.record,
        due.listed,
    )?;
    pass.released = pass.released.saturating_add(1);
    Ok(())
}

/// Parks the due record as `record`: its heap entry, found by the id and owner the record
/// saved, is removed, and the record is written out of the heap (`ExitRecord::parked`),
/// keeping its heap place and its tie.
fn park(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    record: &ExitRecord,
) -> EngineResult<()> {
    let region = HeapRegion::from_where(due.record.region).ok_or(EngineError::HeapCorrupt)?;
    let id = due
        .record
        .ent_id
        .checked_sub(1)
        .ok_or(EngineError::HeapCorrupt)?;
    heap.remove(region, id, due.record.owner(due.seat, due.handle)?)?;
    rewrite(store, due.seat, due.handle, &record.parked())
}

/// What a pass has spent of the work it does beside its steps: stale records popped, at
/// most `STALE_POPS_PER_PASS`, records released with them, at most `COMPANIONS_PER_PASS`,
/// and waiting records parked; with the retried records moved back (`ExitPass::promoted`)
/// and the records whose close meets no resting order moved on (`ExitPass::unmatched`), at
/// most `CHORES_PER_PASS` together.
#[derive(Clone, Copy, Debug, Default)]
struct PassBudget {
    stale: usize,
    companions: usize,
    parked: usize,
}

impl PassBudget {
    /// How many more records the pass may pop, move or release beside its fires.
    fn chores_left(&self, pass: &ExitPass) -> usize {
        let promoted = usize::try_from(pass.promoted).unwrap_or(usize::MAX);
        let unmatched = usize::try_from(pass.unmatched).unwrap_or(usize::MAX);
        let spent = self
            .stale
            .saturating_add(self.companions)
            .saturating_add(self.parked)
            .saturating_add(promoted)
            .saturating_add(unmatched);
        CHORES_PER_PASS.saturating_sub(spent)
    }

    /// Whether the pass may still pop, move or release one more record beside its fires.
    fn has_chore(&self, pass: &ExitPass) -> bool {
        self.chores_left(pass) > 0
    }
}

/// Releases the due record, which no longer protects its position or whose position its
/// order ended, and then the other records on its list that no longer protect a position
/// either, so a position's exits go together in a call that names the heap, as many as
/// the pass's `COMPANIONS_PER_PASS` and its chores still allow. They are found and
/// released in one walk of the list of the seat's slot of the market (`release_where`),
/// each judged once against `parents`, at most `EXIT_LIMIT` exits and two placeholders;
/// the ones beyond the budget stay, stale by their generation, for a reap or for a later
/// pass that pops them. A list the due record was the last of is not walked again, as its
/// pool body may be gone.
fn retire_with_list(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    parents: &Parents<'_>,
    budget: &mut PassBudget,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    retire(seats, store, heap, due, pass)?;
    let max = COMPANIONS_PER_PASS
        .saturating_sub(budget.companions)
        .min(budget.chores_left(pass));
    if max == 0 || !store.has_list(due.seat, due.listed.list)? {
        return Ok(());
    }
    let market = due.record.market;
    let owner = *usize::try_from(due.seat)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::HeapCorrupt)?;
    let position = held(&owner, due.seat, store, market)?;
    let Some(list) = position.map(|held| held.list) else {
        return Ok(());
    };
    let now = parents.now;
    let stale = |_: usize, record: &mut ExitRecord| {
        record.market == market
            && judge(&owner, due.seat, position, record, list, now, Some(parents)) == Judged::Stale
    };
    let released = release_where(seats, store, heap, due.seat, list, max, stale)?;
    pass.released = pass.released.saturating_add(released);
    budget.companions = budget
        .companions
        .checked_add(usize::try_from(released).map_err(|_| EngineError::MathOverflow)?)
        .ok_or(EngineError::MathOverflow)?;
    Ok(())
}

/// Checks that the heap and the records of the seats `seats` agree, writing nothing: the
/// heap's own `audit`; every armed record on a list being in the heap where it says, under
/// its trigger or in the retry region its retry time, and every parked one holding no
/// entry, no entry id and no retry time, and riding on an order; the exit and retry
/// regions holding exactly as many entries as armed records, and the heap's `records`
/// being every record found, armed or parked. Of the records that may still close
/// something at `now` by their seat and position (`stale_by_seat`, and the side they
/// close), an armed one must have lots to close and a parked one none
/// (`ExitRecord::has_lots`). For tests and off-chain checks; it reads every list of every
/// seat.
pub fn audit_exits(
    heap: &TriggerHeap<'_>,
    store: &OverflowStore<'_>,
    seats: &[Seat],
    market: u8,
    now: i64,
) -> EngineResult<()> {
    heap.audit()?;
    let mut found: u32 = 0;
    let mut armed: u32 = 0;
    let mut best_effort: u32 = 0;
    for (at, seat) in seats.iter().enumerate() {
        let seat_index = u32::try_from(at).map_err(|_| EngineError::MathOverflow)?;
        if !seat.is_open() {
            continue;
        }
        audit_places(store, seat_index)?;
        let position = held(seat, seat_index, store, market)?;
        for walked in Lists::whole(store, seat_index)? {
            let (listed, handle, body) = walked?;
            let record = ExitRecord::read(body)?;
            if record.market != market {
                continue;
            }
            found = found.checked_add(1).ok_or(EngineError::MathOverflow)?;
            if record.flags & (RECORD_PLACE | RECORD_GUARANTEED) == 0 {
                best_effort = best_effort
                    .checked_add(1)
                    .ok_or(EngineError::MathOverflow)?;
            }
            let standing = position
                .filter(|held| held.list == listed.list)
                .is_some_and(|held| {
                    !stale_by_seat(seat, held, &record, now)
                        && (held.base == 0 || record.closes_side_of(held.base))
                });
            match HeapRegion::from_where(record.region) {
                Some(region) => {
                    armed = armed.checked_add(1).ok_or(EngineError::MathOverflow)?;
                    let misplaced = !in_region(heap, region, &record, seat_index, handle)?;
                    if misplaced || (standing && !record.has_lots()) {
                        return Err(EngineError::HeapCorrupt);
                    }
                }
                None => {
                    let cleared = record.region == 0
                        && record.ent_id == 0
                        && record.next_attempt == 0
                        && record.is_parent_bound();
                    if !cleared || (standing && record.has_lots()) {
                        return Err(EngineError::HeapCorrupt);
                    }
                }
            }
        }
    }
    let entries = heap
        .len(HeapRegion::ExitAbove)?
        .checked_add(heap.len(HeapRegion::ExitBelow)?)
        .and_then(|exits| exits.checked_add(heap.len(HeapRegion::Retry).ok()?))
        .ok_or(EngineError::MathOverflow)?;
    let room = heap.best_effort_room(ledger_seats(seats)?);
    let counted = best_effort != heap.best_effort()? || best_effort > room;
    if found != heap.records()? || entries != armed || counted {
        return Err(EngineError::HeapCorrupt);
    }
    Ok(())
}

/// `TriggerHeap::audit_range` over positions `cursor..cursor + count` of `region`, with
/// each entry checked against the record it names (7.7): `body_of` gives the body of the
/// owner's slot under the entry's handle, or `None` when no live slot of the seat answers
/// to it, and the body must be an exit of `market` whose `where` is the region and whose
/// `ent_id` is the entry's id plus one. Writes nothing. A mismatch is `HeapCorrupt`.
pub fn audit_heap_range<F>(
    heap: &HeapReader<'_>,
    region: HeapRegion,
    cursor: u32,
    count: u16,
    market: u8,
    mut body_of: F,
) -> EngineResult<HeapAudited>
where
    F: FnMut(u32, ExitHandle) -> EngineResult<Option<[u8; POOL_BODY_SIZE]>>,
{
    heap.audit_range(region, cursor, count, |entry| {
        let corrupt = EngineError::HeapCorrupt;
        let index = entry.owner.slot.checked_sub(1).ok_or(corrupt)?;
        let handle: ExitHandle = Handle::new(index, entry.owner.generation);
        let body = body_of(entry.owner.seat, handle)?.ok_or(corrupt)?;
        let record = ExitRecord::read(&body).map_err(|_| corrupt)?;
        let names = record.region == region.number()
            && record.ent_id.checked_sub(1) == Some(entry.id)
            && record.market == market;
        names.then_some(()).ok_or(corrupt)
    })
}

/// The body of the live exit slot `handle` names in the pool `bytes` of a page, when the
/// slot was claimed for `seat`; none otherwise. `Pool::resolve_owned`, for a page that is
/// only read.
pub fn exit_body_of(
    bytes: &[u8],
    handle: ExitHandle,
    seat: u32,
) -> EngineResult<Option<[u8; POOL_BODY_SIZE]>> {
    let header: PoolHeader = bytes
        .get(..POOL_HEADER_SIZE)
        .and_then(|header| bytemuck::try_pod_read_unaligned(header).ok())
        .ok_or(EngineError::PoolCorrupt)?;
    if handle.index >= header.bump {
        return Ok(None);
    }
    let start = POOL_HEADER_SIZE
        .checked_add(
            usize::try_from(handle.index)
                .ok()
                .and_then(|slot| slot.checked_mul(POOL_SLOT_SIZE))
                .ok_or(EngineError::MathOverflow)?,
        )
        .ok_or(EngineError::MathOverflow)?;
    let end = start
        .checked_add(POOL_SLOT_SIZE)
        .ok_or(EngineError::MathOverflow)?;
    let Some(slot) = bytes
        .get(start..end)
        .and_then(|slot| bytemuck::try_pod_read_unaligned::<PoolSlot>(slot).ok())
    else {
        return Ok(None);
    };
    let named = slot.header.tag == SLOT_LIVE
        && slot.header.kind == POOL_KIND_EXIT
        && slot.header.generation == handle.generation
        && slot.header.owner_seat == seat;
    Ok(named.then_some(slot.body))
}

/// Each of the seat's lists holds its two places or none: each kind's place held once,
/// by a placeholder or by an exit of that kind (`RECORD_PLACE`), and never by both, or
/// neither place at all. Seats 0 and 1 hold none. Anything else is `ChainIncomplete`.
fn audit_places(store: &OverflowStore<'_>, seat: u32) -> EngineResult<()> {
    for list in store.exit_lists(seat)?.into_iter().flatten() {
        let held = store.exit_list(seat, list)?.held;
        let mut taken = 0u8;
        for walked in Lists::one(store, seat, list) {
            let (_, _, body) = walked?;
            let record = ExitRecord::read(body)?;
            if record.flags & RECORD_PLACE != 0 {
                let bit = place_bit(record.exit_kind)?;
                if taken & bit != 0 {
                    return Err(EngineError::ChainIncomplete);
                }
                taken |= bit;
            }
        }
        let places = taken | held;
        let reserved = seat <= 1 && places != 0;
        if taken & held != 0 || (places != 0 && places != BOTH_PLACES) || reserved {
            return Err(EngineError::ChainIncomplete);
        }
    }
    Ok(())
}

/// Whether the record's entry is live in `region`, names it, and carries its tie and its
/// trigger, or in the retry region its retry time. An entry that is not there at all is
/// `HeapCorrupt`.
fn in_region(
    heap: &TriggerHeap<'_>,
    region: HeapRegion,
    record: &ExitRecord,
    seat: u32,
    handle: ExitHandle,
) -> EngineResult<bool> {
    let id = record
        .ent_id
        .checked_sub(1)
        .ok_or(EngineError::HeapCorrupt)?;
    let entry = heap.entry_of(region, id, record.owner(seat, handle)?)?;
    let value = match region {
        HeapRegion::Retry => {
            u64::try_from(record.next_attempt).map_err(|_| EngineError::HeapCorrupt)?
        }
        _ => record.trigger,
    };
    Ok(entry.key == region.key(value) && entry.tie == record.tie)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    extern crate std;

    use std::format;

    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_default_worst_price_rounds_toward_its_trigger_onto_the_tick() {
        assert_eq!(
            default_worst(1_050, true, 10, 25),
            Some(1_050),
            "a sell 25 bps under 1,050 is 1,047.375: its floor rises to 1,050"
        );
        assert_eq!(
            default_worst(950, false, 10, 25),
            Some(950),
            "a buy 25 bps over 950 is 952.375: its ceiling falls to 950"
        );
        assert_eq!(default_worst(950, true, 10, 1_000), Some(860));
        assert_eq!(default_worst(1_050, false, 10, 1_000), Some(1_150));
        assert_eq!(default_worst(1_050, true, 1, 25), Some(1_048));
        assert_eq!(default_worst(950, false, 1, 25), Some(952));
        assert_eq!(default_worst(1_000, true, 1, 1_000), Some(900));
    }

    proptest! {
        #[test]
        fn a_default_worst_price_never_lets_a_close_fill_past_its_share_of_the_trigger(
            ticks in 1u64..=100_000,
            tick in 1u64..=1_000,
            bps in 0u64..BPS,
            sells in any::<bool>(),
        ) {
            let trigger = ticks * tick;
            let bound = if sells {
                u128::from(trigger) * u128::from(BPS - bps)
            } else {
                u128::from(trigger) * u128::from(BPS + bps)
            };
            let Some(worst) = default_worst(trigger, sells, tick, bps) else {
                prop_assert!(!sells);
                prop_assert!(bound / u128::from(BPS) > u128::from(MAX_PRICE));
                return Ok(());
            };
            prop_assert_eq!(worst % tick, 0);
            let scaled = |price: u64| u128::from(price) * u128::from(BPS);
            if sells {
                prop_assert!(worst <= trigger);
                prop_assert!(scaled(worst) >= bound, "past the floor");
                prop_assert!(scaled(worst - tick) < bound, "a tick tighter than it must be");
            } else {
                prop_assert!(worst >= trigger);
                prop_assert!(scaled(worst) <= bound, "past the ceiling");
                prop_assert!(scaled(worst + tick) > bound, "a tick tighter than it must be");
            }
        }
    }
}
