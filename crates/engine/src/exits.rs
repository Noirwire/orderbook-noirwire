//! Take profits and stop losses on the next layout
//! (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, sections 6, 7, 10 and 12).
//!
//! A record is a slot of kind exit on the seat's home page. It sits on its position's
//! list, which an inline slot's bucket in the sidecar row heads, and an overflow
//! position's body, and while it is armed it has one entry in the market's trigger heap.
//! The heap names a record by its handle and never owns it, so every heap entry is checked
//! against its record before it is acted on.
//!
//! As built a position, inline or in the pool, carries at most one take profit and one
//! stop loss (`EXITS_PER_KIND`), each on the whole position or on a fixed number of its
//! lots. An overflow position that lists an exit keeps its pool slot however empty it is,
//! and gives it back with its last record.
//! Everything that depends on the seat's position or records is a refusal the caller
//! reports privately; only a spec that contradicts itself, or bytes that contradict each
//! other, are errors.

use crate::bytes::{get_array, put};
use crate::error::{EngineError, EngineResult};
use crate::journal::Journal;
use crate::margin::MarketRisk;
use crate::math::increment;
use crate::orders::{
    attempt_place, Fills, MinimumNotional, NewOrder, OrderType, PlaceOutcome, Trading,
};
use crate::overflow::{
    read_handle, wide_of, write_handle, At, ExitList, OverflowStore, MAX_POSITIONS,
};
use crate::pool::{ExitHandle, ExitKind, Handle, POOL_BODY_SIZE};
use crate::seats::{owned_seat, Env};
use crate::state::{
    LedgerMut, MarketKind, MarketMut, MarketParams, Seat, Side, Trader, MAX_FILLS, MAX_PRICE,
    SEAT_SLOTS, STATUS_PAUSED,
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
/// The exits of one kind one position may carry, as built, and so of both kinds.
pub const EXITS_PER_KIND: u8 = 1;
pub const EXITS_PER_POSITION: u8 = 2;
/// The specs one set may carry: a take profit and a stop loss together.
pub const EXITS_PER_CALL: usize = 2;
/// The most nodes one position's list is walked over.
pub const MAX_LIST: usize = 66;
/// Stale records a pass releases at most, on top of the ones it fires.
pub const STALE_POPS_PER_PASS: usize = 8;
/// Retried records a pass moves back to their exit region at most, on top of the ones it
/// fires: those whose trigger the mark no longer crosses once their retry time comes.
pub const PROMOTE_PER_PASS: usize = 4;
/// The most fills and removals an order a fire places may take, below the step limit the
/// caller gives, and under a stop the most resting orders it may walk past (its walk
/// budget, below an order's `MAX_SKIPS`): so the costliest single fire, every step a fill
/// against a maker at twelve positions behind a whole walk of such makers, fits one
/// transaction with room to spare. A fire that stops on either is a partial fill.
pub const FIRED_ORDER_STEPS: u32 = 10;
pub const FIRED_ORDER_SKIPS: usize = 32;

/// The record's subtype at body byte 111, and its flag bits at byte 108.
pub const SUBTYPE_EXIT: u8 = 1;
pub const RECORD_WHOLE: u8 = 1;
pub const RECORD_BELOW: u8 = 2;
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

    fn is_whole(&self) -> bool {
        self.flags & RECORD_WHOLE != 0
    }

    /// Whether the position the record closes is a long: a stop loss that fires below, or
    /// a take profit that fires above.
    fn closes_long(&self) -> bool {
        (self.exit_kind == EXIT_STOP_LOSS) == self.fires_below()
    }

    /// A fixed-size record that has closed all its lots (10.2). A whole one never is.
    fn spent(&self) -> bool {
        !self.is_whole() && self.executed >= self.size
    }

    /// The lots the record closes of a live position of `live` lots (10.1): all of them
    /// for a whole record, else what is left of its size, at most `live`.
    fn armed(&self, live: u64) -> u64 {
        if self.is_whole() {
            live
        } else {
            live.min(u64::from(self.size.saturating_sub(self.executed)))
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

/// A default worst price: `bps` past the trigger on the side the close fills, rounded away
/// from it onto the tick, so a sell's floor rounds down and a buy's ceiling up. `None`
/// when that is below one tick or above `MAX_PRICE`.
fn default_worst(trigger: u64, sells: bool, tick: u64, bps: u64) -> Option<u64> {
    let trigger = u128::from(trigger);
    let bps = u128::from(bps);
    let scale = u128::from(BPS);
    let tick = u128::from(tick);
    let worst = if sells {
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
    if !spec.is_whole() {
        let size = u64::from(spec.size);
        if size == 0 || size > live || below_minimum(params, spec.trigger, worst, size, live)? {
            return refused;
        }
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

/// Of a position's exits, per kind (take profit, then stop loss), how many still protect
/// it and the trigger of the last one counted.
#[derive(Clone, Copy, Default)]
struct Standing {
    count: [u8; 2],
    trigger: [Option<u64>; 2],
}

impl Standing {
    fn add(&mut self, kind: u8, trigger: u64) -> EngineResult<()> {
        let at = match kind {
            EXIT_TAKE_PROFIT => 0,
            EXIT_STOP_LOSS => 1,
            _ => return Err(EngineError::ChainIncomplete),
        };
        let count = self.count.get_mut(at).ok_or(EngineError::InvariantBroken)?;
        *count = count.checked_add(1).ok_or(EngineError::MathOverflow)?;
        *self
            .trigger
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = Some(trigger);
        Ok(())
    }

    /// `ExitLimit` past `EXITS_PER_KIND` of a kind, else `ExitInvalid` for a crossed pair.
    fn refusal(&self, long: bool) -> Option<EngineError> {
        if self.count.iter().any(|count| *count > EXITS_PER_KIND) {
            return Some(EngineError::ExitLimit);
        }
        match self.trigger {
            [Some(take_profit), Some(stop_loss)] if crossed(long, take_profit, stop_loss) => {
                Some(EngineError::ExitInvalid)
            }
            _ => None,
        }
    }
}

/// The refusal `wanted` new records of `seat` meet for want of room: its home page, or
/// the heap.
fn no_room(
    store: &OverflowStore<'_>,
    heap: &TriggerHeap<'_>,
    seat: u32,
    wanted: u32,
) -> EngineResult<Option<EngineError>> {
    match store.home(seat)?.admits::<ExitKind>(wanted, 0) {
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
        .checked_add(wanted)
        .ok_or(EngineError::MathOverflow)?;
    Ok((after > heap.capacity()).then_some(EngineError::HeapFull))
}

/// Sets one exit, or a take profit and a stop loss together, on the trader's position on
/// `params`' market, inline or in the pool, all or none: each record takes one slot of
/// kind exit on the seat's home page, goes to the head of the position's list in the order
/// of `specs`, binds the position's generation (an inline slot's, or the overflow body's)
/// and the seat's epoch, and is armed in the market's heap. No byte of the seat changes. A position carries at most `EXITS_PER_KIND` exits of each kind
/// that still protect it, counted with the specs of the call, so two specs in one call
/// pass no limit two calls would not. Before it claims, the set releases the seat's own
/// records on the market that no longer protect a position (`reap_exits`), so a stale
/// exit never takes the room of a new one.
///
/// The outer error is one the call must fail on: a malformed list (`check_specs`), a
/// market that is not a perp, a seat that is not the trader's, or bytes that contradict
/// each other. The inner one is a refusal that depends on the seat. `ExitInvalid` and
/// `ExitLimit` come before anything is written. A refusal for room (`PoolFull`,
/// `PoolReserveOnly`, `PoolKindLimit`, `HeapFull`) comes after the release of the seat's
/// own stale records on the market (`made_room`), which it keeps; nothing else is written
/// for it. On success the handles are in the order of `specs`.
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
    let mut standing = standing(&seat, store, trader.seat, target, market, now)?;
    for spec in specs {
        standing.add(spec.kind, spec.trigger)?;
    }
    if let Some(refusal) = standing.refusal(long) {
        return Ok(Err(refusal));
    }
    let wanted = u32::try_from(specs.len()).map_err(|_| EngineError::MathOverflow)?;
    let (mut head, mut count) = match made_room(
        seats,
        store,
        heap,
        trader.seat,
        target.list,
        market,
        now,
        wanted,
    )? {
        Ok(list) => list,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut handles = [None; EXITS_PER_CALL];
    for ((spec, worst), handle) in specs.iter().zip(worst).zip(handles.iter_mut()) {
        let exit = NewExit {
            spec,
            worst,
            long,
            market,
            target,
        };
        let armed = arm(store, heap, &seat, trader.seat, &exit, head, count)?;
        head = Some(armed);
        count = count.checked_add(1).ok_or(EngineError::MathOverflow)?;
        *handle = Some(armed);
    }
    Ok(Ok(handles))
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
/// or `None` when it holds no slot of the market. A chain that does not hold together is
/// an error (`OverflowStore::load`).
fn held(
    seat: &Seat,
    seat_index: u32,
    store: &OverflowStore<'_>,
    market: u8,
) -> EngineResult<Option<Held>> {
    let wide = wide_of(seat_index, seat, Some(store))?;
    let broken = EngineError::InvariantBroken;
    let held = match wide.locate(usize::from(market))? {
        None => return Ok(None),
        Some(At::Inline(slot)) => Held {
            list: ExitList::Inline(slot),
            base: seat.perp.get(slot).ok_or(broken)?.base,
            generation: seat.generation(slot),
        },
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
/// protect it, by kind.
fn standing(
    seat: &Seat,
    store: &OverflowStore<'_>,
    seat_index: u32,
    target: Held,
    market: u8,
    now: i64,
) -> EngineResult<Standing> {
    let mut standing = Standing::default();
    for walked in Lists::one(store, seat_index, target.list) {
        let (_, _, body) = walked?;
        let record = ExitRecord::read(body)?;
        let protects = protected(seat, Some(target), &record, target.list, now).is_some();
        if record.market == market && protects {
            standing.add(record.exit_kind, record.trigger)?;
        }
    }
    Ok(standing)
}

/// Makes room for `wanted` more records of `market` on the seat's list `list`: the seat's
/// records on the market that no longer protect a position are released first
/// (`reap_exits`), then `no_room` is asked. Returns the list's head and count once there
/// is room; a refusal of `no_room` keeps the release.
#[allow(clippy::too_many_arguments)]
fn made_room(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat_index: u32,
    list: ExitList,
    market: u8,
    now: i64,
    wanted: u32,
) -> EngineResult<Result<(Option<ExitHandle>, u8), EngineError>> {
    reap_exits(
        seats,
        store,
        heap,
        seat_index,
        market,
        now,
        SEAT_SLOTS.saturating_mul(usize::from(EXITS_PER_POSITION)),
    )?;
    let (head, count) = store.exit_list(seat_index, list)?;
    Ok(match no_room(store, heap, seat_index, wanted)? {
        Some(refusal) => Err(refusal),
        None => Ok((head, count)),
    })
}

/// An exit with room on its list, ready to be armed: its spec and worst price, the side
/// and market of the position, and the position.
struct NewExit<'a> {
    spec: &'a ExitSpec,
    worst: u64,
    long: bool,
    market: u8,
    target: Held,
}

/// Claims the record's slot on the seat's home page, arms it in the exit region its mark
/// crosses from, binds the position's generation and the seat's epoch, and puts it at the
/// head of the position's list, which holds `count` records from `head`.
fn arm(
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: &Seat,
    seat_index: u32,
    exit: &NewExit<'_>,
    head: Option<ExitHandle>,
    count: u8,
) -> EngineResult<ExitHandle> {
    let handle = store
        .home_mut(seat_index)?
        .claim::<ExitKind>(seat_index, false)?;
    let below = exit.spec.fires_below(exit.long);
    let region = exit_region(below);
    let tie = heap.take_tie()?;
    heap.reserve(1)?;
    let owner = HeapOwner {
        seat: seat_index,
        slot: stored_slot(handle)?,
        generation: handle.generation,
    };
    let id = heap.insert(region, exit.spec.trigger, tie, owner)?;
    let whole = if exit.spec.is_whole() {
        RECORD_WHOLE
    } else {
        0
    };
    let record = ExitRecord {
        trigger: exit.spec.trigger,
        worst: exit.worst,
        expiry: exit.spec.expiry,
        next_attempt: 0,
        tie,
        secret: exit.spec.secret,
        next: head,
        size: exit.spec.size,
        executed: 0,
        economic_gen: exit.target.generation,
        key_epoch: seat.seat_epoch(),
        ent_id: id.checked_add(1).ok_or(EngineError::MathOverflow)?,
        share_bps: 0,
        exit_kind: exit.spec.kind,
        flags: whole | if below { RECORD_BELOW } else { 0 },
        region: region.number(),
        market: exit.market,
    };
    let body = store
        .home_mut(seat_index)?
        .resolve_owned_mut(handle, seat_index)
        .ok_or(EngineError::PoolStaleHandle)?;
    record.write(body)?;
    let count = count.checked_add(1).ok_or(EngineError::MathOverflow)?;
    store.set_exit_list(seat_index, exit.target.list, Some(handle), count)?;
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

    fn step(&mut self) -> EngineResult<Option<(Listed, ExitHandle, &'s [u8; POOL_BODY_SIZE])>> {
        while self.left == 0 {
            if self.whole && self.at.is_some() {
                return Err(EngineError::ChainIncomplete);
            }
            let Some(list) = self.lists.get(self.next_list).copied().flatten() else {
                return Ok(None);
            };
            self.next_list = self.next_list.saturating_add(1);
            let (head, count) = self.store.exit_list(self.seat, list)?;
            self.left = if self.whole {
                usize::from(count)
            } else {
                usize::from(count).min(MAX_LIST)
            };
            self.at = head;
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
        Ok(Some((place, handle, body)))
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
                Some(Err(error))
            }
        }
    }
}

/// Finds the list of the seat that holds `handle`, walking each at most its counted
/// length and `MAX_LIST`. `None` when no list holds it. A list that ends before its count,
/// or a link that names no exit of the seat, is `ChainIncomplete`.
fn listed(
    store: &OverflowStore<'_>,
    seat: u32,
    handle: ExitHandle,
) -> EngineResult<Option<Listed>> {
    for walked in Lists::of(store, seat)? {
        let (place, node, _) = walked?;
        if node == handle {
            return Ok(Some(place));
        }
    }
    Ok(None)
}

/// Removes a record completely: its heap entry, its place on its list, its slot and its
/// heap place. An overflow position whose list it empties gives its pool slot back if it
/// is no longer in use (`give_back_unused`).
fn release(
    seats: &mut [Seat],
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
    let (head, count) = store.exit_list(seat, listed.list)?;
    let count = count.checked_sub(1).ok_or(EngineError::ChainIncomplete)?;
    match listed.before {
        None => store.set_exit_list(seat, listed.list, record.next, count)?,
        Some(before) => {
            let body = store
                .home_mut(seat)?
                .resolve_owned_mut(before, seat)
                .ok_or(EngineError::ChainIncomplete)?;
            write_handle(body, NEXT_AT, record.next)?;
            store.set_exit_list(seat, listed.list, head, count)?;
        }
    }
    store.home_mut(seat)?.release(handle)?;
    heap.release(1)?;
    if count == 0 && matches!(listed.list, ExitList::Pool(_)) {
        give_back_unused(seats, store, seat)?;
    }
    Ok(())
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
/// released (`STALE_POPS_PER_PASS` a pass in all, counted in `stale`) and the retried
/// roots the mark no longer crosses are moved back to their exit region
/// (`PROMOTE_PER_PASS` a pass). `None` when the lane has nothing due, or when its root
/// needs a budget the pass has spent.
fn next_due(
    lane: Lane,
    heap: &mut TriggerHeap<'_>,
    seats: &mut [Seat],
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
            retire_with_list(seats, store, heap, &due, at.now, pass)?;
            *stale = stale.checked_add(1).ok_or(EngineError::MathOverflow)?;
        } else if region == HeapRegion::Retry && !due.record.crossed_at(at.mark) {
            if usize::try_from(pass.promoted).map_or(true, |done| done >= PROMOTE_PER_PASS) {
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
    let position = held(seat, seat_index, store, market)?;
    Ok(Due {
        handle,
        seat: seat_index,
        record,
        listed,
        live: protected(seat, position, &record, listed.list, now),
    })
}

/// The lots of the position `record` protects, while it still protects one: the seat is
/// open, the record has not expired and, if of a fixed size, has lots left to close, the
/// seat's position on the record's market (`position`) keeps its list where the record is
/// listed (`list`), the seat's epoch and the position's generation are the record's, and
/// the position is open on the side the record closes. `None` makes the record stale.
fn protected(
    seat: &Seat,
    position: Option<Held>,
    record: &ExitRecord,
    list: ExitList,
    now: i64,
) -> Option<i64> {
    let held = position.filter(|held| held.list == list)?;
    let expired = record.expiry != 0 && now > record.expiry;
    let same_side = (held.base > 0) == record.closes_long();
    (seat.is_open()
        && !expired
        && !record.spent()
        && record.key_epoch == seat.seat_epoch()
        && record.economic_gen == held.generation
        && held.base != 0
        && same_side)
        .then_some(held.base)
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
    owned_seat(seats, trader)?;
    let Some(body) = store.home(trader.seat)?.resolve_owned(handle, trader.seat) else {
        return Ok(Err(EngineError::ExitNotFound));
    };
    let record = ExitRecord::read(body)?;
    if record.market != market {
        return Ok(Err(EngineError::ExitNotFound));
    }
    let listed = listed(store, trader.seat, handle)?.ok_or(EngineError::ChainIncomplete)?;
    release(seats, store, heap, trader.seat, handle, &record, listed)?;
    Ok(Ok(()))
}

/// The first record of the seat on `market` that no longer protects a position, and
/// where it is listed, on its list `only` or else on any of its lists.
fn first_stale(
    seats: &[Seat],
    store: &OverflowStore<'_>,
    seat_index: u32,
    market: u8,
    now: i64,
    only: Option<ExitList>,
) -> EngineResult<Option<(ExitHandle, ExitRecord, Listed)>> {
    let seat = usize::try_from(seat_index)
        .ok()
        .and_then(|at| seats.get(at))
        .ok_or(EngineError::SeatOutOfRange)?;
    let position = held(seat, seat_index, store, market)?;
    let lists = match only {
        Some(list) => Lists::one(store, seat_index, list),
        None => Lists::of(store, seat_index)?,
    };
    for walked in lists {
        let (place, handle, body) = walked?;
        let record = ExitRecord::read(body)?;
        let stale = protected(seat, position, &record, place.list, now).is_none();
        if record.market == market && stale {
            return Ok(Some((handle, record, place)));
        }
    }
    Ok(None)
}

/// Anyone releases up to `max` records of the seat on `market` that no longer protect a
/// position: its seat's epoch moved, it expired, its position ended, flipped or left the
/// slot. A record that still protects one is left as it is. An overflow position whose
/// last record goes gives its pool slot back once it is no longer in use. Returns how
/// many records it released; an error means the bytes contradict each other or the seat
/// is out of range.
pub fn reap_exits(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    seat: u32,
    market: u8,
    now: i64,
    max: usize,
) -> EngineResult<u32> {
    let mut released: u32 = 0;
    while usize::try_from(released).is_ok_and(|done| done < max) {
        let Some((handle, record, listed)) = first_stale(seats, store, seat, market, now, None)?
        else {
            break;
        };
        release(seats, store, heap, seat, handle, &record, listed)?;
        released = released.checked_add(1).ok_or(EngineError::MathOverflow)?;
    }
    Ok(released)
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
/// through `place_order_under` with the pool, at most `FIRED_ORDER_STEPS` fills and
/// removals and under a stop at most `FIRED_ORDER_SKIPS` resting orders walked past.
///
/// A step takes its record from one of two lanes (`lanes`): the retry lane, the retry
/// region's root once its retry time has come, first in first out, and the depth lane,
/// of the two exit regions' roots that are due the deeper crossing, then the older tie,
/// then the lower seat. The lanes take turns leading from step to step and from pass to
/// pass, so while both have a record due, neither waits more than one step. A record
/// whose position ended or flipped, whose seat's epoch moved, that expired, or that is no
/// longer on its position's list is released with no order, at most `STALE_POPS_PER_PASS`
/// a pass; a retried record whose trigger the mark no longer crosses goes back to its exit
/// region, at most `PROMOTE_PER_PASS` a pass; neither is a step.
///
/// The lots a fixed-size record's order fills are added to its `executed`. A record whose
/// position is flat or of another generation after its order, or a fixed-size one that
/// has closed all its lots, is spent and released; one refused for good (`is_permanent`, a
/// band refusal, or no worst price inside the bands) is released. Whenever a record goes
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
    let mut stale = 0usize;
    for _ in 0..rules.max {
        let Some((lane, due)) = take_due(heap, ledger.seats, store, at, &mut stale, &mut pass)?
        else {
            break;
        };
        heap.set_depth_leads(lane == Lane::Retry)?;
        pass.fired = pass.fired.saturating_add(1);
        let order = match closing_order(market.params, &due, mark)? {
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
            FIRED_ORDER_SKIPS,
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
        if !still_live(ledger.seats, store, &due)? {
            retire_with_list(ledger.seats, store, heap, &due, env.now, &mut pass)?;
            continue;
        }
        match after {
            Some(record) if !record.spent() => {
                retry(store, heap, &due, &record, retry_at, &mut pass)?;
            }
            _ => retire(ledger.seats, store, heap, &due, &mut pass)?,
        }
    }
    Ok(pass)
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
fn take_due(
    heap: &mut TriggerHeap<'_>,
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    at: FireAt,
    stale: &mut usize,
    pass: &mut ExitPass,
) -> EngineResult<Option<(Lane, Due)>> {
    for lane in lanes(heap.depth_leads()?) {
        if let Some(due) = next_due(lane, heap, seats, store, at, stale, pass)? {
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
    let base = due.live.ok_or(EngineError::InvariantBroken)?;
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
    let key = u64::try_from(at).map_err(|_| EngineError::MathOverflow)?;
    rearm(store, heap, due, record, HeapRegion::Retry, key, at)?;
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

/// Releases the due record, which no longer protects its position or whose position its
/// order ended, and then the other records on its list that no longer protect a position
/// either, so a position's exits go together in a call that names the heap. A list holds
/// at most `EXITS_PER_POSITION` records as built, so this walks one short list; a list
/// the due record was the last of is not walked again, as its pool body may be gone.
fn retire_with_list(
    seats: &mut [Seat],
    store: &mut OverflowStore<'_>,
    heap: &mut TriggerHeap<'_>,
    due: &Due,
    now: i64,
    pass: &mut ExitPass,
) -> EngineResult<()> {
    let list = due.listed.list;
    let (_, mut count) = store.exit_list(due.seat, list)?;
    retire(seats, store, heap, due, pass)?;
    while count > 1 {
        let market = due.record.market;
        let Some((handle, record, listed)) =
            first_stale(seats, store, due.seat, market, now, Some(list))?
        else {
            break;
        };
        count = store.exit_list(due.seat, list)?.1;
        release(seats, store, heap, due.seat, handle, &record, listed)?;
        pass.released = pass.released.saturating_add(1);
    }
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
        for walked in Lists::whole(store, seat_index)? {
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
