//! Take profits and stop losses on the next layout
//! (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, sections 6, 7, 10 and 12).
//!
//! A record is a slot of kind exit on the seat's home page. It sits on the list that its
//! position's bucket in the sidecar row heads, and while it is armed it has one entry in
//! the market's trigger heap. The heap names a record by its handle and never owns it, so
//! every heap entry is checked against its record before it is acted on.
//!
//! As built a position carries at most `EXITS_PER_POSITION` exits, each a stop loss on the
//! whole of a position held in an inline slot. Everything that depends on the seat's
//! position or records is a refusal the caller reports privately; only a spec that
//! contradicts itself, or bytes that contradict each other, are errors.

use crate::bytes::{get_array, put};
use crate::error::{EngineError, EngineResult};
use crate::journal::Journal;
use crate::margin::MarketRisk;
use crate::orders::{
    place_order_under, Fills, MinimumNotional, NewOrder, OrderType, PlaceOutcome, Trading,
};
use crate::overflow::{read_handle, write_handle, OverflowStore};
use crate::pool::{ExitHandle, ExitKind, Handle, POOL_BODY_SIZE};
use crate::seats::{owned_seat, Env};
use crate::state::{
    LedgerMut, MarketKind, MarketMut, MarketParams, Seat, Side, Trader, MAX_PRICE, SEAT_SLOTS,
    STATUS_PAUSED,
};
use crate::trigger_heap::{HeapEntry, HeapOwner, HeapRegion, TriggerHeap};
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
/// The exits one position may carry, as built.
pub const EXITS_PER_POSITION: u8 = 1;
/// The most nodes one position's list is walked over.
pub const MAX_LIST: usize = 66;
/// Stale records a pass releases at most, on top of the ones it fires.
pub const STALE_POPS_PER_PASS: usize = 8;
/// Retried records a pass moves back to their exit region at most, on top of the ones it
/// fires: those whose trigger the mark no longer crosses once their retry time comes.
pub const PROMOTE_PER_PASS: usize = 4;

/// The record's subtype at body byte 111, and its flag bits at byte 108.
pub const SUBTYPE_EXIT: u8 = 1;
pub const RECORD_WHOLE: u8 = 1;
pub const RECORD_BELOW: u8 = 2;

/// A default stop loss closes no worse than this far past its trigger.
const DEFAULT_STOP_WORST_BPS: u64 = 1_000;
/// A trigger lies within this share of the mark.
const TRIGGER_REACH_BPS: u64 = 8_000;
const BPS: u64 = 10_000;

const TRIGGER_AT: usize = 0;
const WORST_AT: usize = 8;
const EXPIRY_AT: usize = 16;
const NEXT_ATTEMPT_AT: usize = 24;
const TIE_AT: usize = 40;
const SECRET_AT: usize = 48;
const NEXT_AT: usize = 64;
const SIZE_AT: usize = 72;
const EXECUTED_AT: usize = 80;
const ECONOMIC_GEN_AT: usize = 84;
const KEY_EPOCH_AT: usize = 88;
const ENT_ID_AT: usize = 92;
const SHARE_AT: usize = 96;
const EXIT_KIND_AT: usize = 98;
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

    fn is_whole(&self) -> bool {
        self.flags & SPEC_WHOLE != 0
    }
}

/// A record's body as stored (section 6.3). `next` is the next record of the same list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitRecord {
    pub trigger: u64,
    pub worst: u64,
    pub expiry: i64,
    /// When a record in the retry region is tried again; zero in an exit region.
    pub next_attempt: i64,
    pub tie: u64,
    pub secret: [u8; 16],
    pub next: Option<ExitHandle>,
    pub size: u32,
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
    /// The heap region the entry is in; zero while the record has none.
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
            tie: u64_at(body, TIE_AT)?,
            secret: array_at(body, SECRET_AT)?,
            next: read_handle(body, NEXT_AT)?,
            size: u32_at(body, SIZE_AT)?,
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
        put(body, TIE_AT, &self.tie.to_le_bytes()).ok_or_else(fail)?;
        put(body, SECRET_AT, &self.secret).ok_or_else(fail)?;
        write_handle(body, NEXT_AT, self.next)?;
        put(body, SIZE_AT, &self.size.to_le_bytes()).ok_or_else(fail)?;
        put(body, EXECUTED_AT, &self.executed.to_le_bytes()).ok_or_else(fail)?;
        put(body, ECONOMIC_GEN_AT, &self.economic_gen.to_le_bytes()).ok_or_else(fail)?;
        put(body, KEY_EPOCH_AT, &self.key_epoch.to_le_bytes()).ok_or_else(fail)?;
        put(body, ENT_ID_AT, &self.ent_id.to_le_bytes()).ok_or_else(fail)?;
        put(body, SHARE_AT, &self.share_bps.to_le_bytes()).ok_or_else(fail)?;
        put(body, EXIT_KIND_AT, &[self.exit_kind]).ok_or_else(fail)?;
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

/// The heap region a stop loss of a long or a short is armed in: closing a long sells
/// when the mark falls to the trigger, closing a short buys when it rises to it.
fn stop_region(long: bool) -> HeapRegion {
    if long {
        HeapRegion::ExitBelow
    } else {
        HeapRegion::ExitAbove
    }
}

/// A default stop loss's worst price: `DEFAULT_STOP_WORST_BPS` past the trigger, rounded
/// away from it onto the tick. `None` when that is below one tick or above `MAX_PRICE`.
fn default_stop_worst(trigger: u64, long: bool, tick: u64) -> Option<u64> {
    let trigger = u128::from(trigger);
    let bps = u128::from(DEFAULT_STOP_WORST_BPS);
    let scale = u128::from(BPS);
    let tick = u128::from(tick);
    let worst = if long {
        let exact = trigger
            .checked_mul(scale.checked_sub(bps)?)?
            .checked_div(scale)?;
        exact.checked_sub(exact.checked_rem(tick)?)?
    } else {
        let scaled = trigger.checked_mul(scale.checked_add(bps)?)?;
        let exact = scaled
            .checked_add(scale.checked_sub(1)?)?
            .checked_div(scale)?;
        exact.checked_next_multiple_of(tick)?
    };
    u64::try_from(worst)
        .ok()
        .filter(|worst| *worst >= 1 && *worst <= MAX_PRICE)
}

fn on_tick(price: u64, tick: u64) -> bool {
    price != 0 && price <= MAX_PRICE && price.checked_rem(tick) == Some(0)
}

/// What a stop loss on a position of the given side may be, judged at `mark`: the worst
/// price it will close no worse than, or the reason it is refused.
fn checked_stop(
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
    let fires_now = if long {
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
    let worst = match spec.worst {
        0 => match default_stop_worst(spec.trigger, long, params.tick) {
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

/// The refusal a new record of `seat` meets for want of room, with `count` records
/// already on its position's list: the list's limit, its home page, or the heap.
fn no_room(
    store: &OverflowStore<'_>,
    heap: &TriggerHeap<'_>,
    seat: u32,
    count: u8,
) -> EngineResult<Option<EngineError>> {
    if count >= EXITS_PER_POSITION {
        return Ok(Some(EngineError::ExitLimit));
    }
    match store.home(seat)?.admits::<ExitKind>(1, 0) {
        Ok(()) => {}
        Err(
            refusal @ (EngineError::PoolFull
            | EngineError::PoolReserveOnly
            | EngineError::PoolKindLimit),
        ) => return Ok(Some(refusal)),
        Err(error) => return Err(error),
    }
    let after = heap
        .records()?
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    Ok((after > heap.capacity()).then_some(EngineError::HeapFull))
}

/// Sets one exit on the trader's position on `params`' market: the record takes one slot
/// of kind exit on the seat's home page, goes to the head of the position's list, binds
/// the position's generation and the seat's epoch, and is armed in the market's heap. No
/// byte of the seat changes. Before it counts the list's limit it releases the seat's own
/// records on the market that no longer protect a position (`reap_exits`), so a seat
/// holds at most `EXITS_PER_POSITION` records a market and a heap with room for that many
/// a seat of the ledger never refuses a set.
///
/// The outer error is one the call must fail on: a malformed spec, a market that is not
/// a perp, a seat that is not the trader's, or bytes that contradict each other. The inner
/// one is a refusal that depends on the seat (`ExitInvalid`, `ExitLimit`, `PoolFull`,
/// `PoolReserveOnly`, `PoolKindLimit`, `HeapFull`), which nothing has been written for.
#[allow(clippy::too_many_arguments)]
pub fn set_exit(
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    params: &MarketParams,
    mark: Option<u64>,
    now: i64,
    trader: Trader<'_>,
    spec: &ExitSpec,
) -> EngineResult<Result<ExitHandle, EngineError>> {
    spec.check_form()?;
    if params.kind()? != MarketKind::Perp {
        return Err(EngineError::NotPerpMarket);
    }
    let seat = *owned_seat(seats, trader)?;
    let Some((slot, base, mark)) = stop_target(&seat, params.market_id, spec, mark) else {
        return Ok(Err(EngineError::ExitInvalid));
    };
    let long = base > 0;
    let worst = match checked_stop(spec, params, long, mark, now) {
        Ok(worst) => worst,
        Err(EngineError::ExitInvalid) => return Ok(Err(EngineError::ExitInvalid)),
        Err(error) => return Err(error),
    };
    let (head, count) =
        match made_room(seats, store, heap, trader.seat, slot, params.market_id, now)? {
            Ok(list) => list,
            Err(refusal) => return Ok(Err(refusal)),
        };
    let stop = NewStop {
        spec,
        worst,
        long,
        market: params.market_id,
        slot,
        head,
        count,
    };
    arm(store, heap, &seat, trader.seat, &stop).map(Ok)
}

/// The inline slot, the lots and the mark a stop loss is set at: the whole of a position
/// the seat holds in an inline slot on `market`, at a usable mark that is not zero. `None`
/// is `ExitInvalid`, as is any spec but a stop loss on the whole position.
fn stop_target(
    seat: &Seat,
    market: u8,
    spec: &ExitSpec,
    mark: Option<u64>,
) -> Option<(usize, i64, u64)> {
    let slot = seat.slot_index(usize::from(market))?;
    let base = seat.perp.get(slot)?.base;
    let mark = mark.filter(|mark| *mark != 0)?;
    (spec.kind == EXIT_STOP_LOSS && spec.is_whole() && base != 0).then_some((slot, base, mark))
}

/// Makes room for one more record of `market` on the list of the seat's inline slot
/// `slot`: `ExitLimit` when the list is full even without the records that no longer
/// protect a position, and otherwise those released first (`reap_exits`) and then
/// `no_room` asked. Returns the list's head and count once there is room; a refusal found
/// before the release writes nothing.
fn made_room(
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat_index: u32,
    slot: usize,
    market: u8,
    now: i64,
) -> EngineResult<Result<(Option<ExitHandle>, u8), EngineError>> {
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    let (_, listed) = store.exit_bucket(seat_index, slot)?;
    let stale = stale_listed(seat, store, seat_index, slot, market, now)?;
    if listed.saturating_sub(stale) >= EXITS_PER_POSITION {
        return Ok(Err(EngineError::ExitLimit));
    }
    reap_exits(
        seats,
        store,
        heap,
        seat_index,
        market,
        now,
        SEAT_SLOTS.saturating_mul(usize::from(EXITS_PER_POSITION)),
    )?;
    let (head, count) = store.exit_bucket(seat_index, slot)?;
    Ok(match no_room(store, heap, seat_index, count)? {
        Some(refusal) => Err(refusal),
        None => Ok((head, count)),
    })
}

/// A stop loss with room on its list, ready to be armed: its spec and worst price, the
/// side of the position, the market, and the inline slot whose list holds `count`
/// records from `head`.
struct NewStop<'a> {
    spec: &'a ExitSpec,
    worst: u64,
    long: bool,
    market: u8,
    slot: usize,
    head: Option<ExitHandle>,
    count: u8,
}

/// Claims the record's slot on the seat's home page, arms it in the stop region of the
/// position's side, binds the position's generation and the seat's epoch, and puts it at
/// the head of its list.
fn arm(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: &Seat,
    seat_index: u32,
    stop: &NewStop<'_>,
) -> EngineResult<ExitHandle> {
    let handle = store
        .home_mut(seat_index)?
        .claim::<ExitKind>(seat_index, false)?;
    let region = stop_region(stop.long);
    let tie = heap.take_tie()?;
    heap.reserve(1)?;
    let owner = HeapOwner {
        seat: seat_index,
        slot: stored_slot(handle)?,
        generation: handle.generation,
    };
    let id = heap.insert(region, stop.spec.trigger, tie, owner)?;
    let record = ExitRecord {
        trigger: stop.spec.trigger,
        worst: stop.worst,
        expiry: stop.spec.expiry,
        next_attempt: 0,
        tie,
        secret: stop.spec.secret,
        next: stop.head,
        size: 0,
        executed: 0,
        economic_gen: seat.generation(stop.slot),
        key_epoch: seat.seat_epoch(),
        ent_id: id.checked_add(1).ok_or(EngineError::MathOverflow)?,
        share_bps: 0,
        exit_kind: EXIT_STOP_LOSS,
        flags: RECORD_WHOLE | if stop.long { RECORD_BELOW } else { 0 },
        region: region.number(),
        market: stop.market,
    };
    let body = store
        .home_mut(seat_index)?
        .resolve_owned_mut(handle, seat_index)
        .ok_or(EngineError::PoolStaleHandle)?;
    record.write(body)?;
    let count = stop.count.checked_add(1).ok_or(EngineError::MathOverflow)?;
    store.set_exit_bucket(seat_index, stop.slot, Some(handle), count)?;
    Ok(handle)
}

/// Where a record sits: the inline slot whose list holds it and the record before it on
/// that list, `None` when it is the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Listed {
    slot: usize,
    before: Option<ExitHandle>,
}

/// A walk over the lists of a seat's inline slots, in slot order, that yields each record
/// it reaches with where it is listed and its body. A list that ends before its count, or
/// a link that names no exit of the seat, is `ChainIncomplete`, after which the walk ends.
struct Lists<'s, 'o> {
    store: &'s OverflowStore<'o>,
    seat: u32,
    slots: core::ops::Range<usize>,
    /// Walk every counted record and refuse a list that goes on past its count, as an
    /// audit does; otherwise walk each list at most `MAX_LIST` records.
    whole: bool,
    left: usize,
    at: Option<ExitHandle>,
    place: Listed,
}

impl<'s, 'o> Lists<'s, 'o> {
    /// Each list of the seat's inline slots `slots`, at most `MAX_LIST` records of it.
    fn of(store: &'s OverflowStore<'o>, seat: u32, slots: core::ops::Range<usize>) -> Self {
        Lists {
            store,
            seat,
            slots,
            whole: false,
            left: 0,
            at: None,
            place: Listed {
                slot: 0,
                before: None,
            },
        }
    }

    /// Every list of the seat, each walked to its count and then checked to end there.
    fn whole(store: &'s OverflowStore<'o>, seat: u32) -> Self {
        Lists {
            whole: true,
            ..Lists::of(store, seat, 0..SEAT_SLOTS)
        }
    }

    fn step(&mut self) -> EngineResult<Option<(Listed, ExitHandle, &'s [u8; POOL_BODY_SIZE])>> {
        while self.left == 0 {
            if self.whole && self.at.is_some() {
                return Err(EngineError::ChainIncomplete);
            }
            let Some(slot) = self.slots.next() else {
                return Ok(None);
            };
            let (head, count) = self.store.exit_bucket(self.seat, slot)?;
            self.left = if self.whole {
                usize::from(count)
            } else {
                usize::from(count).min(MAX_LIST)
            };
            self.at = head;
            self.place = Listed { slot, before: None };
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
        Ok(Some((place, handle, body)))
    }
}

impl<'s, 'o> Iterator for Lists<'s, 'o> {
    type Item = EngineResult<(Listed, ExitHandle, &'s [u8; POOL_BODY_SIZE])>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.step() {
            Ok(walked) => walked.map(Ok),
            Err(error) => {
                self.slots = 0..0;
                self.left = 0;
                self.at = None;
                Some(Err(error))
            }
        }
    }
}

/// Finds the list of the seat's inline slots that holds `handle`, walking each at most
/// its counted length and `MAX_LIST`. `None` when no list holds it. A list that ends
/// before its count, or a link that names no exit of the seat, is `ChainIncomplete`.
fn listed(
    store: &OverflowStore<'_>,
    seat: u32,
    handle: ExitHandle,
) -> EngineResult<Option<Listed>> {
    for walked in Lists::of(store, seat, 0..SEAT_SLOTS) {
        let (place, node, _) = walked?;
        if node == handle {
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// Removes a record completely: its heap entry, its place on its list, its slot and its
/// heap place.
fn release(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    handle: ExitHandle,
    record: &ExitRecord,
    listed: Listed,
) -> EngineResult<()> {
    if let Some(region) = HeapRegion::from_where(record.region) {
        let id = record
            .ent_id
            .checked_sub(1)
            .ok_or(EngineError::HeapCorrupt)?;
        heap.remove(region, id, record.owner(seat, handle)?)?;
    }
    let (head, count) = store.exit_bucket(seat, listed.slot)?;
    let count = count.checked_sub(1).ok_or(EngineError::ChainIncomplete)?;
    match listed.before {
        None => store.set_exit_bucket(seat, listed.slot, record.next, count)?,
        Some(before) => {
            let body = store
                .home_mut(seat)?
                .resolve_owned_mut(before, seat)
                .ok_or(EngineError::ChainIncomplete)?;
            write_handle(body, NEXT_AT, record.next)?;
            store.set_exit_bucket(seat, listed.slot, head, count)?;
        }
    }
    store.home_mut(seat)?.release(handle)?;
    heap.release(1)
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

/// The lanes step `step` of a pass tries, in order: the retry lane first when `window`
/// (now over the retry delay) plus `step` is even, else the depth lane first. So each lane
/// leads every other step, and while the depth lane has a record to give, retried records
/// take at most `ceil(max / 2)` of a pass's steps.
fn lanes(window: i64, step: usize) -> [Lane; 2] {
    let window_even = window & 1 == 0;
    let step_even = step & 1 == 0;
    if window_even == step_even {
        [Lane::Retry, Lane::Depth]
    } else {
        [Lane::Depth, Lane::Retry]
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

/// What a pass fires at: the market, its mark, the time, and the time over the retry
/// delay, which decides which lane leads each step (`lanes`).
#[derive(Clone, Copy, Debug)]
struct FireAt {
    market: u8,
    mark: u64,
    now: i64,
    window: i64,
}

/// The record `lane` gives the next fire step, once the stale roots in front of it are
/// released (`STALE_POPS_PER_PASS` a pass in all, counted in `stale`) and the retried
/// roots the mark no longer crosses are moved back to their exit region
/// (`PROMOTE_PER_PASS` a pass). `None` when the lane has nothing due, or when its root
/// needs a budget the pass has spent.
fn next_due(
    lane: Lane,
    heap: &mut TriggerHeap<'_>,
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    at: FireAt,
    stale: &mut usize,
    pass: &mut ExitPass,
) -> EngineResult<Option<Due>> {
    while let Some((region, entry)) = lane_root(heap, lane, at.mark, at.now)? {
        let due = due_record(seats, store, region, &entry, at.market, at.now)?;
        if due.live.is_none() {
            if *stale >= STALE_POPS_PER_PASS {
                return Ok(None);
            }
            retire(store, heap, &due, pass)?;
            *stale = stale.checked_add(1).ok_or(EngineError::MathOverflow)?;
        } else if region == HeapRegion::Retry && !due.record.crossed_at(at.mark) {
            if usize::try_from(pass.promoted).map_or(true, |done| done >= PROMOTE_PER_PASS) {
                return Ok(None);
            }
            let region = stop_region(due.record.fires_below());
            rearm(store, heap, &due, region, due.record.trigger, 0)?;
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
    /// The position's lots, when the record still protects it.
    live: Option<i64>,
}

/// Reads the record a heap entry names and judges it. Every check that ties the entry
/// to its record failing is `HeapCorrupt`: the heap is the market's, and an entry that
/// disagrees with its record means the bytes contradict each other.
fn due_record(
    seats: &[Seat],
    store: &OverflowStore<'_>,
    region: HeapRegion,
    entry: &HeapEntry,
    market: u8,
    now: i64,
) -> EngineResult<Due> {
    let corrupt = EngineError::HeapCorrupt;
    let seat_index = entry.owner.seat;
    let index = entry.owner.slot.checked_sub(1).ok_or(corrupt)?;
    let handle: ExitHandle = Handle::new(index, entry.owner.generation);
    let body = store
        .home(seat_index)?
        .resolve_owned(handle, seat_index)
        .ok_or(corrupt)?;
    let record = ExitRecord::read(body).map_err(|_| corrupt)?;
    let id_matches = record.ent_id.checked_sub(1) == Some(entry.id);
    if record.region != region.number() || !id_matches || record.market != market {
        return Err(corrupt);
    }
    let listed = listed(store, seat_index, handle)?.ok_or(EngineError::ChainIncomplete)?;
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(corrupt)?;
    Ok(Due {
        handle,
        seat: seat_index,
        record,
        listed,
        live: protected(seat, &record, listed.slot, now),
    })
}

/// The lots of the position `record` protects, while it still protects one: the seat is
/// open, the record has not expired, the seat holds the record's market in the inline
/// slot whose list holds the record, under the record's epoch and generation, and the
/// position is open on the side the record closes. `None` makes the record stale.
fn protected(seat: &Seat, record: &ExitRecord, slot: usize, now: i64) -> Option<i64> {
    let expired = record.expiry != 0 && now > record.expiry;
    let held_here = seat.slot_index(usize::from(record.market)) == Some(slot);
    let base = seat.perp.get(slot).map_or(0, |perp| perp.base);
    let same_side = (base > 0) == record.fires_below();
    (seat.is_open()
        && !expired
        && held_here
        && record.key_epoch == seat.seat_epoch()
        && record.economic_gen == seat.generation(slot)
        && base != 0
        && same_side)
        .then_some(base)
}

/// The owner takes back one of its exits on `market` by the handle its set returned: the
/// record leaves the heap and its list, and its slot and heap place are given back.
///
/// The outer error is a call that cannot be made: a seat out of range, not open or not
/// the trader's, or bytes that contradict each other. The inner one is `ExitNotFound`
/// when no exit of the seat on `market` answers to the handle (never set, released since,
/// another seat's or another market's), which nothing has been written for.
pub fn cancel_exit(
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    market: u8,
    trader: Trader<'_>,
    handle: ExitHandle,
) -> EngineResult<Result<(), EngineError>> {
    owned_seat(seats, trader)?;
    let Some(body) = store.home(trader.seat)?.resolve_owned(handle, trader.seat) else {
        return Ok(Err(EngineError::ExitNotFound));
    };
    let record = ExitRecord::read(body)?;
    if record.market != market {
        return Ok(Err(EngineError::ExitNotFound));
    }
    let listed = listed(store, trader.seat, handle)?.ok_or(EngineError::ChainIncomplete)?;
    release(store, heap, trader.seat, handle, &record, listed)?;
    Ok(Ok(()))
}

/// The first record of the seat on `market` that no longer protects a position, and
/// where it is listed.
fn first_stale(
    seats: &[Seat],
    store: &OverflowStore<'_>,
    seat_index: u32,
    market: u8,
    now: i64,
) -> EngineResult<Option<(ExitHandle, ExitRecord, Listed)>> {
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    for walked in Lists::of(store, seat_index, 0..SEAT_SLOTS) {
        let (place, handle, body) = walked?;
        let record = ExitRecord::read(body)?;
        if record.market == market && protected(seat, &record, place.slot, now).is_none() {
            return Ok(Some((handle, record, place)));
        }
    }
    Ok(None)
}

/// How many records on the list of the seat's inline slot `slot` are of `market` and no
/// longer protect a position, the ones `reap_exits` would release.
fn stale_listed(
    seat: &Seat,
    store: &OverflowStore<'_>,
    seat_index: u32,
    slot: usize,
    market: u8,
    now: i64,
) -> EngineResult<u8> {
    let mut stale: u8 = 0;
    for walked in Lists::of(store, seat_index, slot..slot.saturating_add(1)) {
        let (_, _, body) = walked?;
        let record = ExitRecord::read(body)?;
        if record.market == market && protected(seat, &record, slot, now).is_none() {
            stale = stale.checked_add(1).ok_or(EngineError::MathOverflow)?;
        }
    }
    Ok(stale)
}

/// Anyone releases up to `max` records of the seat on `market` that no longer protect a
/// position: its seat's epoch moved, it expired, its position ended, flipped or left the
/// slot. A record that still protects one is left as it is. Returns how many it released;
/// an error means the bytes contradict each other or the seat is out of range.
pub fn reap_exits(
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    market: u8,
    now: i64,
    max: usize,
) -> EngineResult<u32> {
    let mut released: u32 = 0;
    while usize::try_from(released).is_ok_and(|done| done < max) {
        let Some((handle, record, listed)) = first_stale(seats, store, seat, market, now)? else {
            break;
        };
        release(store, heap, seat, handle, &record, listed)?;
        released = released.checked_add(1).ok_or(EngineError::MathOverflow)?;
    }
    Ok(released)
}

/// Whether the record still protects a position once its order ran.
fn still_live(seats: &[Seat], due: &Due) -> bool {
    let Some(seat) = usize::try_from(due.seat).ok().and_then(|at| seats.get(at)) else {
        return false;
    };
    let base = seat.perp.get(due.listed.slot).map_or(0, |perp| perp.base);
    seat.generation(due.listed.slot) == due.record.economic_gen && base != 0
}

/// One pass of firing over the market's exits. Anyone may run it: it takes up to
/// `rules.max` steps, and each fires one due record: it places the owner's own reduce-only
/// market order of the whole live position at the record's worst price clipped into the
/// bands around the mark, with the record's secret, through `place_order_under` with the
/// pool.
///
/// A step takes its record from one of two lanes (`lanes`): the retry lane, the retry
/// region's root once its retry time has come, first in first out, and the depth lane,
/// of the two exit regions' roots that are due the deeper crossing, then the older tie,
/// then the lower seat. The lanes take turns leading, so while the depth lane has a
/// record to give, retried records take at most `ceil(max / 2)` steps of a pass. A record
/// whose position ended or flipped, whose seat's epoch moved, that expired, or that is no
/// longer on its position's list is released with no order, at most `STALE_POPS_PER_PASS`
/// a pass; a retried record whose trigger the mark no longer crosses goes back to its exit
/// region, at most `PROMOTE_PER_PASS` a pass; neither is a step.
///
/// A record whose position is flat or of another generation after its order is spent and
/// released; one refused for good (`is_permanent`, a band refusal, or no worst price
/// inside the bands) is released. Any other outcome, an order that left the position
/// standing or a refusal that may pass, moves the record to the retry region to be tried
/// again `rules.retry_delay` seconds later (at least one), so no record is tried twice in
/// one pass and none holds up the records behind it. Nothing happens while the exchange
/// or the market is paused, for a market that is not a perp, or without a usable mark.
///
/// An error means the bytes contradict each other and the caller must discard the pass.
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
    let retry_delay = rules.retry_delay.max(1);
    let window = env
        .now
        .checked_div(retry_delay)
        .ok_or(EngineError::MathOverflow)?;
    let retry_at = env
        .now
        .checked_add(retry_delay)
        .ok_or(EngineError::MathOverflow)?;
    let at = FireAt {
        market: market.params.market_id,
        mark,
        now: env.now,
        window,
    };
    let mut stale = 0usize;
    for step in 0..rules.max {
        let Some(due) = take_due(heap, ledger.seats, store, at, step, &mut stale, &mut pass)?
        else {
            break;
        };
        pass.fired = pass.fired.saturating_add(1);
        let Some(order) = closing_order(market.params, &due, mark)? else {
            retire(store, heap, &due, &mut pass)?;
            continue;
        };
        let owner = owner_of(ledger.seats, due.seat)?;
        let trader = Trader {
            seat: due.seat,
            owner: &owner,
        };
        let placed = place_order_under(
            ledger,
            market,
            journal,
            Some(&mut *store),
            env,
            trader,
            &order,
            MinimumNotional::ClosingExempt,
            trading,
            fills,
        );
        let spent = match placed {
            Ok(outcome) => {
                pass.placed = pass.placed.saturating_add(1);
                pass.filled_lots = pass.filled_lots.saturating_add(outcome.filled);
                after_each(fills, &outcome);
                !still_live(ledger.seats, &due)
            }
            Err(error) => is_permanent(error) || error == EngineError::PriceOutsideBand,
        };
        if spent {
            retire(store, heap, &due, &mut pass)?;
        } else {
            retry(store, heap, &due, retry_at, &mut pass)?;
        }
    }
    Ok(pass)
}

/// The record step `step` of a pass fires: from the lane that leads at that step, or from
/// the other when the leading one has nothing due (`lanes`, `next_due`).
fn take_due(
    heap: &mut TriggerHeap<'_>,
    seats: &[Seat],
    store: &mut OverflowStore<'_>,
    at: FireAt,
    step: usize,
    stale: &mut usize,
    pass: &mut ExitPass,
) -> EngineResult<Option<Due>> {
    for lane in lanes(at.window, step) {
        if let Some(due) = next_due(lane, heap, seats, store, at, stale, pass)? {
            return Ok(Some(due));
        }
    }
    Ok(None)
}

/// The owner's reduce-only market order that closes the whole live position of the due
/// record at its worst price clipped into the bands around `mark`, at least the market's
/// smallest order at that price. `None` when no worst price is inside the bands.
fn closing_order(params: &MarketParams, due: &Due, mark: u64) -> EngineResult<Option<NewOrder>> {
    let base = due.live.ok_or(EngineError::InvariantBroken)?;
    let side = if base > 0 { Side::Ask } else { Side::Bid };
    let clipped = clip_worst(side, due.record.worst, mark, params.band_bps, params.tick)
        .map_err(|_| EngineError::MathOverflow)?;
    let Some(worst) = clipped else {
        return Ok(None);
    };
    let smallest = smallest_order(params, worst).map_err(|_| EngineError::MathOverflow)?;
    Ok(Some(NewOrder {
        side,
        order_type: OrderType::Market,
        price: worst,
        size: base.unsigned_abs().max(smallest),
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

/// Moves the due record's heap entry into `to`, keyed by `value`, and writes the region
/// and the retry time `next_attempt` into the record.
fn rearm(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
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
        ..due.record
    };
    let body = store
        .home_mut(due.seat)?
        .resolve_owned_mut(due.handle, due.seat)
        .ok_or(EngineError::ChainIncomplete)?;
    record.write(body)
}

/// Moves the due record to the back of the retry region, to be tried again at `at`, and
/// counts it in the pass.
fn retry(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    at: i64,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    let key = u64::try_from(at).map_err(|_| EngineError::MathOverflow)?;
    rearm(store, heap, due, HeapRegion::Retry, key, at)?;
    pass.retried = pass.retried.saturating_add(1);
    Ok(())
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
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    release(store, heap, due.seat, due.handle, &due.record, due.listed)?;
    pass.released = pass.released.saturating_add(1);
    Ok(())
}

/// Checks that the heap and the records of the seats `seats` agree, writing nothing: the
/// heap's own `audit`, every record on a list being in the heap where it says, under its
/// trigger or in the retry region its retry time, the exit and retry regions holding
/// exactly as many entries as records found, and the heap's `records` being that number.
/// For tests and off-chain checks; it reads every list of every seat.
pub fn audit_exits(
    heap: &TriggerHeap<'_>,
    store: &OverflowStore<'_>,
    seats: &[Seat],
    market: u8,
) -> EngineResult<()> {
    heap.audit()?;
    let mut found: u32 = 0;
    for (at, seat) in seats.iter().enumerate() {
        let seat_index = u32::try_from(at).map_err(|_| EngineError::MathOverflow)?;
        if !seat.is_open() {
            continue;
        }
        for walked in Lists::whole(store, seat_index) {
            let (_, handle, body) = walked?;
            let record = ExitRecord::read(body)?;
            if record.market == market {
                found = found.checked_add(1).ok_or(EngineError::MathOverflow)?;
                let region =
                    HeapRegion::from_where(record.region).ok_or(EngineError::HeapCorrupt)?;
                if !in_region(heap, region, &record, seat_index, handle)? {
                    return Err(EngineError::HeapCorrupt);
                }
            }
        }
    }
    let armed = heap
        .len(HeapRegion::ExitAbove)?
        .checked_add(heap.len(HeapRegion::ExitBelow)?)
        .and_then(|exits| exits.checked_add(heap.len(HeapRegion::Retry).ok()?))
        .ok_or(EngineError::MathOverflow)?;
    if found != heap.records()? || armed != found {
        return Err(EngineError::HeapCorrupt);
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
