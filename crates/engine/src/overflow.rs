//! Positions of a seat beyond its `SEAT_SLOTS` inline slots
//! (`docs/next-layout/01-seats-pool-and-conditional-orders.md`, sections 3 to 5 and 8).
//! Each one is a slot of kind position on the seat's home page, chained from the seat's
//! row of the sidecar.
//!
//! A call reads a seat with its overflow positions as one owned `Wide` and writes it back
//! through the `OverflowStore`. The store keeps every body it overwrites until the call
//! ends, and claims or releases a slot only when the call succeeds, so a refused call
//! changes no byte of the pool pages or the sidecar.

use bytemuck::{Pod, Zeroable};

use crate::bytes::{get_array, put};
use crate::error::{EngineError, EngineResult};
use crate::exits::{next_node, nodes_of, placeholder, placeholder_kind, BOTH_PLACES};
use crate::exits::{EXITS_PER_POSITION, EXIT_STOP_LOSS, EXIT_TAKE_PROFIT};
use crate::journal::PLACE_JOURNAL_EXTRA_ENTRIES;
use crate::loss::{set_wait_bits, wait_bits_of, GroupWaits};
use crate::math::index;
use crate::pool::{
    ExitHandle, ExitKind, Handle, Pool, PoolKind, PositionHandle, PositionKind, POOL_BODY_SIZE,
};
use crate::state::{slot_tag, PerpSlot, Seat, EMPTY_SLOT, MAX_FILLS, SEAT_SLOTS};

/// Pool pages; the seat `s` keeps its slots on page `1 + s % HOME_PAGES`.
pub const HOME_PAGES: usize = 8;
/// The most markets one seat holds a slot on, inline and overflow together. A claim past
/// it is `SlotsFull`, so no call that values a seat outgrows a transaction.
pub const MAX_POSITIONS: usize = 12;
pub const OVERFLOW_SLOTS: usize = MAX_POSITIONS - SEAT_SLOTS;
/// Bytes of one seat's row of the sidecar; the row of seat `s` starts at `s * 128` of the
/// bytes after the sidecar's prefix.
pub const SIDECAR_ROW_LEN: usize = 128;
/// Bodies one call can overwrite: every overflow position of the sender, then one per
/// other seat a call can touch.
pub const OVERFLOW_UNDO_ENTRIES: usize = MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES + OVERFLOW_SLOTS;
/// New overflow positions one call can open: the sender's, and a liquidator's.
const PENDING_CLAIMS: usize = 2;

/// Bytes of the bucket each inline slot keeps at `slot * 24` of the seat's row, and where
/// in it the slot's list of exits starts and how many exits it holds.
const BUCKET_LEN: usize = 24;
const BUCKET_CASH: usize = 0;
const BUCKET_MODE: usize = 17;
const BUCKET_EXIT_HEAD: usize = 8;
const BUCKET_EXIT_COUNT: usize = 16;
/// Which of the list's two places a placeholder holds (`exits::place_bit`).
const BUCKET_HELD: usize = 19;
const ROW_HEAD: usize = 96;
const ROW_INCARNATION: usize = 112;
const ROW_COUNT: usize = 120;
const BODY_NEXT: usize = 48;
/// Where an overflow position's list of exits starts in its body, and how many exits it
/// holds, as an inline slot's bucket keeps them.
const BODY_EXIT_HEAD: usize = 56;
const BODY_GENERATION: usize = 64;
const BODY_INCARNATION: usize = 68;
const BODY_EXIT_COUNT: usize = 72;
const BODY_ORDERS: usize = 73;
const BODY_MARKET: usize = 74;
const BODY_HELD: usize = 78;

const NO_HANDLE: PositionHandle = Handle::new(0, 0);

/// A seat's overflow positions as one call sees them. Entry `k` belongs to the market
/// `markets[k] - 1`; zero means the entry is free. Bit `k` of `stored` is set when the
/// entry is held in the pool slot `handles[k]`; an entry without it is opened by this
/// call and gets its slot when the call succeeds. Bit `k` of `listing` is set when the
/// entry's body lists an exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overflow {
    pub markets: [u8; OVERFLOW_SLOTS],
    pub orders: [u8; OVERFLOW_SLOTS],
    /// Rises by one whenever a nonzero position of the entry ends or flips.
    pub generations: [u32; OVERFLOW_SLOTS],
    pub stored: u32,
    pub listing: u32,
    pub handles: [PositionHandle; OVERFLOW_SLOTS],
    pub perp: [PerpSlot; OVERFLOW_SLOTS],
    /// The `cash` of the bucket of each inline slot, read from and written to the seat's
    /// row: the money of a slot held in isolated margin, zero for every other slot.
    pub cash: [i64; SEAT_SLOTS],
    /// Bit `k` set: the bucket `mode` of inline slot `k` is isolated. Always equal to
    /// `Seat::isolated` (`Wide::counted_seat`).
    pub modes: u8,
    /// Which money the margin rules read: zero for the cross account, `k + 1` for the
    /// bucket of inline slot `k` (`Wide::focus`). Never stored.
    pub focus: u8,
}

pub const NO_OVERFLOW: Overflow = Overflow {
    markets: [0; OVERFLOW_SLOTS],
    orders: [0; OVERFLOW_SLOTS],
    generations: [0; OVERFLOW_SLOTS],
    stored: 0,
    listing: 0,
    handles: [NO_HANDLE; OVERFLOW_SLOTS],
    perp: [EMPTY_SLOT; OVERFLOW_SLOTS],
    cash: [0; SEAT_SLOTS],
    modes: 0,
    focus: 0,
};

fn has_bit(bits: u32, entry: usize) -> bool {
    u32::try_from(entry)
        .ok()
        .and_then(|bit| 1u32.checked_shl(bit))
        .is_some_and(|bit| bits & bit != 0)
}

impl Overflow {
    pub(crate) fn is_stored(&self, entry: usize) -> bool {
        has_bit(self.stored, entry)
    }

    /// RULES 6: no position, no open lots and no resting orders, as for an inline slot,
    /// and no exit on its list: a position that lists one keeps its slot (section 3.6).
    fn entry_is_empty(&self, entry: usize) -> bool {
        let orders = self.orders.get(entry).copied().unwrap_or(0);
        let idle = self
            .perp
            .get(entry)
            .is_none_or(|slot| slot_is_flat_and_idle(slot) && orders == 0);
        idle && !has_bit(self.listing, entry)
    }

    /// The entries that hold a market and are not empty: the positions that keep or get
    /// a pool slot when the call ends.
    fn live(&self) -> EngineResult<u8> {
        let held = (0..OVERFLOW_SLOTS)
            .filter(|entry| {
                self.markets.get(*entry).is_some_and(|tag| *tag != 0)
                    && !self.entry_is_empty(*entry)
            })
            .count();
        u8::try_from(held).map_err(|_| EngineError::MathOverflow)
    }
}

fn slot_is_flat_and_idle(slot: &PerpSlot) -> bool {
    slot.base == 0 && slot.quote == 0 && slot.open_bid_lots == 0 && slot.open_ask_lots == 0
}

/// Where a market's slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum At {
    Inline(usize),
    Overflow(usize),
}

/// Where a position keeps its list of exits: the bucket of its inline slot in the seat's
/// row, or the body of its overflow position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExitList {
    Inline(usize),
    Pool(PositionHandle),
}

/// A seat with its overflow positions: every walk of a seat's markets goes through this,
/// so no position is left out of a valuation, a funding settlement or an emptiness test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wide {
    pub seat: Seat,
    pub overflow: Overflow,
    /// A position of the seat changed in this call (`margin::apply_trade`), which binds it
    /// to every group that waits (`GroupWaits`). Never stored.
    pub traded: bool,
}

impl Wide {
    /// A seat that holds no overflow position, which is every seat of the current layout.
    pub const fn inline(seat: Seat) -> Self {
        Wide {
            seat,
            overflow: NO_OVERFLOW,
            traded: false,
        }
    }

    pub(crate) fn locate(&self, market: usize) -> EngineResult<Option<At>> {
        let tag = slot_tag(market)?;
        if let Some(at) = self.seat.slot_markets.iter().position(|t| *t == tag) {
            return Ok(Some(At::Inline(at)));
        }
        Ok(self
            .overflow
            .markets
            .iter()
            .position(|t| *t == tag)
            .map(At::Overflow))
    }

    /// Whether the seat holds a slot of `market`, inline or overflow, empty or not.
    pub fn holds_slot(&self, market: usize) -> EngineResult<bool> {
        Ok(self.locate(market)?.is_some())
    }

    /// RULES 6: the market's slot, or a flat slot with no orders when it has none.
    pub fn slot(&self, market: usize) -> EngineResult<&PerpSlot> {
        match self.locate(market)? {
            Some(At::Inline(at)) => self.seat.perp.get(at),
            Some(At::Overflow(at)) => self.overflow.perp.get(at),
            None => Some(&EMPTY_SLOT),
        }
        .ok_or(EngineError::InvariantBroken)
    }

    /// RULES 6: the market's slot, for writing. A seat without one is a broken invariant.
    pub(crate) fn slot_mut(&mut self, market: usize) -> EngineResult<&mut PerpSlot> {
        match self.locate(market)? {
            Some(At::Inline(at)) => self.seat.perp.get_mut(at),
            Some(At::Overflow(at)) => self.overflow.perp.get_mut(at),
            None => None,
        }
        .ok_or(EngineError::InvariantBroken)
    }

    /// RULES 6: every slot that belongs to a market, inline then overflow, with that
    /// market's id, empty ones included.
    pub fn positions(&self) -> impl Iterator<Item = (usize, &PerpSlot)> {
        let overflow = self
            .overflow
            .markets
            .iter()
            .zip(self.overflow.perp.iter())
            .filter_map(|(tag, slot)| tag.checked_sub(1).map(|market| (usize::from(market), slot)));
        self.seat.tagged_slots().chain(overflow)
    }

    pub(crate) fn positions_mut(&mut self) -> impl Iterator<Item = (usize, &mut PerpSlot)> {
        let overflow = self
            .overflow
            .markets
            .iter()
            .zip(self.overflow.perp.iter_mut())
            .filter_map(|(tag, slot)| tag.checked_sub(1).map(|market| (usize::from(market), slot)));
        self.seat.tagged_slots_mut().chain(overflow)
    }

    /// RULES 6: resting orders of the seat on `market`; zero when it has no slot.
    pub fn open_order_count(&self, market: usize) -> EngineResult<u8> {
        Ok(match self.locate(market)? {
            Some(At::Inline(at)) => self.seat.slot_orders.get(at).copied(),
            Some(At::Overflow(at)) => self.overflow.orders.get(at).copied(),
            None => Some(0),
        }
        .unwrap_or(0))
    }

    pub(crate) fn open_order_count_mut(&mut self, market: usize) -> EngineResult<&mut u8> {
        match self.locate(market)? {
            Some(At::Inline(at)) => self.seat.slot_orders.get_mut(at),
            Some(At::Overflow(at)) => self.overflow.orders.get_mut(at),
            None => None,
        }
        .ok_or(EngineError::InvariantBroken)
    }

    /// RULES 6, 12: a nonzero position on `market` ended or flipped. An inline slot's
    /// generation rises as `Seat::bump_generation` says; an overflow position's rises by
    /// one, and past `u32::MAX` the seat's epoch rises and it starts again from zero.
    pub(crate) fn position_ended(&mut self, market: usize) -> EngineResult<()> {
        match self.locate(market)?.ok_or(EngineError::InvariantBroken)? {
            At::Inline(at) => self.seat.bump_generation(at),
            At::Overflow(at) => {
                let generation = self
                    .overflow
                    .generations
                    .get_mut(at)
                    .ok_or(EngineError::InvariantBroken)?;
                match generation.checked_add(1) {
                    Some(next) => *generation = next,
                    None => {
                        self.seat.next_epoch()?;
                        *self
                            .overflow
                            .generations
                            .get_mut(at)
                            .ok_or(EngineError::InvariantBroken)? = 0;
                    }
                }
                Ok(())
            }
        }
    }

    /// The seat as it is written back: its `overflow_count` is the number of overflow
    /// positions it keeps once the call ends. A seat whose isolated slots disagree with
    /// the bucket modes it carries is a broken invariant, so a seat is never written
    /// back without the buckets it was read with.
    pub(crate) fn counted_seat(&self) -> EngineResult<Seat> {
        if self.seat.isolated != self.overflow.modes {
            return Err(EngineError::InvariantBroken);
        }
        let mut seat = self.seat;
        seat.overflow_count = self.overflow.live()?;
        Ok(seat)
    }

    /// No cross position on any market, inline or overflow: the test of a cross debt
    /// (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.7). A position held in
    /// isolated margin is its bucket's, and never makes the cross account hold one.
    pub fn is_flat(&self) -> bool {
        self.positions()
            .all(|(market, slot)| slot.base == 0 || self.holds_isolated(market))
    }

    /// RULES 6: claims an inline slot for `market` as `Seat::claim_slot` does, passing over
    /// the slots `kept` marks as still listing an exit, or reports `false` when all
    /// `SEAT_SLOTS` hold something. A market the seat already holds, inline or overflow,
    /// needs no claim.
    pub(crate) fn claim_inline(
        &mut self,
        market: usize,
        kept: &[bool; SEAT_SLOTS],
    ) -> EngineResult<bool> {
        if self.holds_slot(market)? {
            return Ok(true);
        }
        match self.seat.claim_slot(market, kept) {
            Ok(_) => Ok(true),
            Err(EngineError::SlotsFull) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Takes the first free overflow entry for `market`, zeroed. `SlotsFull` when the seat
    /// already holds `MAX_POSITIONS` markets.
    pub(crate) fn claim_overflow(&mut self, market: usize) -> EngineResult<()> {
        let tag = slot_tag(market)?;
        let at = self
            .overflow
            .markets
            .iter()
            .position(|t| *t == 0)
            .ok_or(EngineError::SlotsFull)?;
        let overflow = &mut self.overflow;
        *overflow
            .markets
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = tag;
        *overflow
            .perp
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = EMPTY_SLOT;
        *overflow
            .orders
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = 0;
        *overflow
            .generations
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = 0;
        Ok(())
    }
}

/// The seat `seat_index` with its overflow positions when the call has the pool, and
/// alone, as every seat of the current layout is, when it has not. Security: a seat that
/// holds an overflow position is never read without the pool (`ChainIncomplete`), so
/// leaving the pool out of a call hides no position from it.
pub(crate) fn wide_of(
    seat_index: u32,
    seat: &Seat,
    store: Option<&OverflowStore<'_>>,
) -> EngineResult<Wide> {
    let overflow = match store {
        Some(store) => store.load(seat_index, seat)?,
        None if seat.overflow_count == 0 && seat.isolated == 0 => NO_OVERFLOW,
        None => return Err(EngineError::ChainIncomplete),
    };
    Ok(Wide {
        seat: *seat,
        overflow,
        traded: false,
    })
}

/// A body as it was before a call overwrote it, kept until the call ends.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BodyUndo {
    pub seat: u32,
    pub index: u32,
    pub generation: u32,
    pub _padding: u32,
    pub body: [u8; POOL_BODY_SIZE],
}

/// An overflow position this call opened, which gets its pool slot when the call
/// succeeds and is dropped if it is empty by then. A liquidation takeover's that found
/// only the reserve is `privileged`: its claim may use the page's reserve.
#[derive(Clone, Copy)]
struct Pending {
    seat: Option<u32>,
    tag: u8,
    orders: u8,
    generation: u32,
    perp: PerpSlot,
    privileged: bool,
}

const NO_PENDING: Pending = Pending {
    seat: None,
    tag: 0,
    orders: 0,
    generation: 0,
    perp: EMPTY_SLOT,
    privileged: false,
};

/// A market slot that came into use in this call with an empty list, and gets its two
/// places when the call succeeds: the seat and the slot's market tag.
type PendingPlaces = Option<(u32, u8)>;

/// The sidecar rows and the pool pages one call was given.
pub struct OverflowStore<'a> {
    rows: &'a mut [u8],
    pages: [Option<Pool<'a>>; HOME_PAGES],
    undo: &'a mut [BodyUndo],
    undone: usize,
    pending: [Pending; PENDING_CLAIMS],
    /// Whether a market slot that comes into use in this call claims its two places
    /// (`open_places`).
    places_open: bool,
    places: [PendingPlaces; PENDING_CLAIMS],
    /// The wait bits this call writes into each seat it touches (`set_group_waits`); none
    /// for a call that changes no position.
    waits: Option<GroupWaits>,
}

fn home_at(seat: u32) -> EngineResult<usize> {
    index(seat)?
        .checked_rem(HOME_PAGES)
        .ok_or(EngineError::MathOverflow)
}

/// The page id of seat `seat`'s home page, from 1.
pub fn home_page(seat: u32) -> EngineResult<u32> {
    let at = home_at(seat)?
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    u32::try_from(at).map_err(|_| EngineError::MathOverflow)
}

fn plus(a: usize, b: usize) -> EngineResult<usize> {
    a.checked_add(b).ok_or(EngineError::MathOverflow)
}

/// For each inline slot of `seat`, whether its list still holds an exit or a placeholder,
/// read from the sidecar's rows alone. Such a slot stays in use however empty its position
/// is: it is not given to another market, and its seat is not released.
pub fn exit_slots_of(rows: &[u8], seat: u32) -> EngineResult<[bool; SEAT_SLOTS]> {
    let start = index(seat)?
        .checked_mul(SIDECAR_ROW_LEN)
        .ok_or(EngineError::MathOverflow)?;
    let row = rows
        .get(start..)
        .and_then(|rest| rest.get(..SIDECAR_ROW_LEN))
        .ok_or(EngineError::ChainIncomplete)?;
    let mut held = [false; SEAT_SLOTS];
    for (slot, holds) in held.iter_mut().enumerate() {
        let at = bucket_at(slot)?;
        *holds = read_byte(row, plus(at, BUCKET_EXIT_COUNT)?)? != 0
            || read_byte(row, plus(at, BUCKET_HELD)?)? != 0;
    }
    Ok(held)
}

/// Row byte 122, the seat's flags. Bits 5 to 7 are its wait bits (`loss::wait_bits_of`).
pub(crate) const ROW_FLAGS: usize = 122;
/// The flags that keep a seat from a blind release: bit 0 house seat, bit 1 vault seat,
/// bit 2 shared budget enabled, bit 4 escrow seat.
const KEEPING_FLAGS: u8 = 0b1_0111;

/// What `release_empty_seats_v4` reads of seat `seat`'s row: `None` when one of its
/// flags keeps it, else its inline slots' lists as `exit_slots_of` reads them.
pub fn release_listing(rows: &[u8], seat: u32) -> EngineResult<Option<[bool; SEAT_SLOTS]>> {
    let start = index(seat)?
        .checked_mul(SIDECAR_ROW_LEN)
        .ok_or(EngineError::MathOverflow)?;
    if read_byte(rows, plus(start, ROW_FLAGS)?)? & KEEPING_FLAGS != 0 {
        return Ok(None);
    }
    exit_slots_of(rows, seat).map(Some)
}

/// A position's list as its bucket or body heads it: its first node, its exits, and the
/// places its placeholders hold (`exits::place_bit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListHead {
    pub(crate) head: Option<ExitHandle>,
    pub(crate) count: u8,
    pub(crate) held: u8,
}

fn bucket_at(slot: usize) -> EngineResult<usize> {
    if slot >= SEAT_SLOTS {
        return Err(EngineError::InvariantBroken);
    }
    slot.checked_mul(BUCKET_LEN)
        .ok_or(EngineError::MathOverflow)
}

/// Where a list of exits keeps its head, count and held places: in the seat's row, in the
/// bucket of an inline slot, or in an overflow position's body.
fn list_fields(list: ExitList) -> EngineResult<(usize, usize, usize)> {
    match list {
        ExitList::Inline(slot) => {
            let at = bucket_at(slot)?;
            Ok((
                plus(at, BUCKET_EXIT_HEAD)?,
                plus(at, BUCKET_EXIT_COUNT)?,
                plus(at, BUCKET_HELD)?,
            ))
        }
        ExitList::Pool(_) => Ok((BODY_EXIT_HEAD, BODY_EXIT_COUNT, BODY_HELD)),
    }
}

fn read_list(bytes: &[u8], list: ExitList) -> EngineResult<ListHead> {
    let (head, count, held) = list_fields(list)?;
    Ok(ListHead {
        head: read_handle(bytes, head)?,
        count: read_byte(bytes, count)?,
        held: read_byte(bytes, held)?,
    })
}

fn write_list(bytes: &mut [u8], list: ExitList, written: ListHead) -> EngineResult<()> {
    let (head, count, held) = list_fields(list)?;
    write_handle(bytes, head, written.head)?;
    write_byte(bytes, count, written.count)?;
    write_byte(bytes, held, written.held)
}

const NO_LIST: ListHead = ListHead {
    head: None,
    count: 0,
    held: 0,
};

impl ListHead {
    /// No exit and no placeholder.
    pub(crate) fn is_empty(&self) -> bool {
        *self == NO_LIST
    }
}

fn read_u32(bytes: &[u8], at: usize) -> EngineResult<u32> {
    get_array(bytes, at)
        .map(u32::from_le_bytes)
        .ok_or(EngineError::ChainIncomplete)
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32) -> EngineResult<()> {
    put(bytes, at, &value.to_le_bytes()).ok_or(EngineError::ChainIncomplete)
}

fn read_byte(bytes: &[u8], at: usize) -> EngineResult<u8> {
    bytes.get(at).copied().ok_or(EngineError::ChainIncomplete)
}

fn write_byte(bytes: &mut [u8], at: usize, value: u8) -> EngineResult<()> {
    *bytes.get_mut(at).ok_or(EngineError::ChainIncomplete)? = value;
    Ok(())
}

/// A stored handle is the slot index plus one, then the generation: all zero is none,
/// and a zero slot with any other generation is a broken chain.
pub(crate) fn read_handle<K: PoolKind>(bytes: &[u8], at: usize) -> EngineResult<Option<Handle<K>>> {
    let slot = read_u32(bytes, at)?;
    let generation = read_u32(bytes, at.checked_add(4).ok_or(EngineError::MathOverflow)?)?;
    match slot.checked_sub(1) {
        Some(index) => Ok(Some(Handle::new(index, generation))),
        None if generation == 0 => Ok(None),
        None => Err(EngineError::ChainIncomplete),
    }
}

pub(crate) fn write_handle<K: PoolKind>(
    bytes: &mut [u8],
    at: usize,
    handle: Option<Handle<K>>,
) -> EngineResult<()> {
    let (slot, generation) = match handle {
        Some(handle) => (
            handle
                .index
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?,
            handle.generation,
        ),
        None => (0, 0),
    };
    write_u32(bytes, at, slot)?;
    write_u32(
        bytes,
        at.checked_add(4).ok_or(EngineError::MathOverflow)?,
        generation,
    )
}

fn read_perp(body: &[u8]) -> EngineResult<PerpSlot> {
    let bytes = body
        .get(..core::mem::size_of::<PerpSlot>())
        .ok_or(EngineError::ChainIncomplete)?;
    bytemuck::try_pod_read_unaligned(bytes).map_err(|_| EngineError::ChainIncomplete)
}

fn write_body(
    body: &mut [u8],
    perp: &PerpSlot,
    orders: u8,
    generation: u32,
    tag: u8,
) -> EngineResult<()> {
    put(body, 0, bytemuck::bytes_of(perp)).ok_or(EngineError::ChainIncomplete)?;
    write_u32(body, BODY_GENERATION, generation)?;
    write_byte(body, BODY_ORDERS, orders)?;
    write_byte(
        body,
        BODY_MARKET,
        tag.checked_sub(1).ok_or(EngineError::InvariantBroken)?,
    )
}

/// The money fields of a row's four buckets, each slot's `cash` then its `mode`: what a
/// refused call puts back in a row, kept in an undo entry whose index is `ROW_UNDO`.
const BUCKET_MONEY_LEN: usize = 9;
type BucketMoney = [u8; SEAT_SLOTS * BUCKET_MONEY_LEN];
const ROW_UNDO: u32 = u32::MAX;
const MODE_CROSS: u8 = 0;
const MODE_ISOLATED: u8 = 1;

fn money_at(slot: usize) -> EngineResult<usize> {
    slot.checked_mul(BUCKET_MONEY_LEN)
        .ok_or(EngineError::MathOverflow)
}

fn bucket_money(row: &[u8]) -> EngineResult<BucketMoney> {
    let mut money = [0u8; SEAT_SLOTS * BUCKET_MONEY_LEN];
    for slot in 0..SEAT_SLOTS {
        let at = bucket_at(slot)?;
        let cash: [u8; 8] =
            get_array(row, plus(at, BUCKET_CASH)?).ok_or(EngineError::ChainIncomplete)?;
        let to = money_at(slot)?;
        put(&mut money, to, &cash).ok_or(EngineError::InvariantBroken)?;
        write_byte(
            &mut money,
            plus(to, 8)?,
            read_byte(row, plus(at, BUCKET_MODE)?)?,
        )?;
    }
    Ok(money)
}

fn put_bucket_money(row: &mut [u8], money: &[u8]) -> EngineResult<()> {
    for slot in 0..SEAT_SLOTS {
        let at = bucket_at(slot)?;
        let from = money_at(slot)?;
        let cash: [u8; 8] = get_array(money, from).ok_or(EngineError::InvariantBroken)?;
        put(row, plus(at, BUCKET_CASH)?, &cash).ok_or(EngineError::ChainIncomplete)?;
        write_byte(
            row,
            plus(at, BUCKET_MODE)?,
            read_byte(money, plus(from, 8)?)?,
        )?;
    }
    Ok(())
}

fn money_of(overflow: &Overflow) -> EngineResult<BucketMoney> {
    let mut money = [0u8; SEAT_SLOTS * BUCKET_MONEY_LEN];
    for (slot, cash) in overflow.cash.iter().enumerate() {
        let to = money_at(slot)?;
        put(&mut money, to, &cash.to_le_bytes()).ok_or(EngineError::InvariantBroken)?;
        let bit = 1u8
            .checked_shl(u32::try_from(slot).map_err(|_| EngineError::MathOverflow)?)
            .ok_or(EngineError::MathOverflow)?;
        let mode = if overflow.modes & bit != 0 {
            MODE_ISOLATED
        } else {
            MODE_CROSS
        };
        write_byte(&mut money, plus(to, 8)?, mode)?;
    }
    Ok(money)
}

/// Reads the buckets of a row into `overflow`, checked against the seat: a bucket whose
/// mode is neither cross nor isolated, a mode that disagrees with `Seat::isolated`, or
/// cash in a cross bucket is `ChainIncomplete`.
fn load_buckets(row: &[u8], seat: &Seat, overflow: &mut Overflow) -> EngineResult<()> {
    let money = bucket_money(row)?;
    for slot in 0..SEAT_SLOTS {
        let from = money_at(slot)?;
        let cash = get_array(&money, from)
            .map(i64::from_le_bytes)
            .ok_or(EngineError::InvariantBroken)?;
        let isolated = match read_byte(&money, plus(from, 8)?)? {
            MODE_CROSS => false,
            MODE_ISOLATED => true,
            _ => return Err(EngineError::ChainIncomplete),
        };
        if isolated != seat.slot_is_isolated(slot) || (!isolated && cash != 0) {
            return Err(EngineError::ChainIncomplete);
        }
        *overflow
            .cash
            .get_mut(slot)
            .ok_or(EngineError::InvariantBroken)? = cash;
    }
    overflow.modes = seat.isolated;
    Ok(())
}

impl<'a> OverflowStore<'a> {
    /// `rows` are the sidecar's bytes after its prefix; `pages[p]` is the pool page `p + 1`
    /// after its account header, `None` when the call was not given it; `undo` is scratch
    /// for `OVERFLOW_UNDO_ENTRIES` bodies.
    pub fn new(
        rows: &'a mut [u8],
        pages: [Option<&'a mut [u8]>; HOME_PAGES],
        undo: &'a mut [BodyUndo],
    ) -> EngineResult<Self> {
        let mut pools: [Option<Pool<'a>>; HOME_PAGES] = core::array::from_fn(|_| None);
        for (pool, bytes) in pools.iter_mut().zip(pages) {
            if let Some(bytes) = bytes {
                *pool = Some(Pool::from_bytes(bytes)?);
            }
        }
        Ok(OverflowStore {
            rows,
            pages: pools,
            undo,
            undone: 0,
            pending: [NO_PENDING; PENDING_CLAIMS],
            places_open: false,
            places: [None; PENDING_CLAIMS],
            waits: None,
        })
    }

    /// The wait bits this call writes, when it succeeds, into each seat it touches
    /// (`docs/next-layout/08-loss-bounds.md`, 4.2). A call that changes a position through
    /// the store without them is refused (`wait_bits_after`).
    pub fn set_group_waits(&mut self, waits: GroupWaits) {
        self.waits = Some(waits);
    }

    /// The wait bits a call that succeeds writes into seat `seat`, a position of which
    /// changed in the call when `traded` (`GroupWaits`): none without `set_group_waits`, and
    /// then a change of position is `InvariantBroken`, so a caller that never says which
    /// groups wait cannot let a trade go unbound.
    pub(crate) fn wait_bits_after(&self, seat: u32, traded: bool) -> EngineResult<Option<u8>> {
        match self.waits {
            Some(waits) => Ok(Some(waits.written(wait_bits_of(self.rows, seat)?, traded))),
            None if traded => Err(EngineError::InvariantBroken),
            None => Ok(None),
        }
    }

    /// Writes what `wait_bits_after` gave for seat `seat`; none changes nothing.
    pub(crate) fn put_wait_bits(&mut self, seat: u32, bits: Option<u8>) -> EngineResult<()> {
        match bits {
            Some(bits) => set_wait_bits(self.rows, seat, bits),
            None => Ok(()),
        }
    }

    /// From now on in this call, a market slot of a seat other than seats 0 and 1 that
    /// comes into use with an empty list claims two places on the seat's home page, one for
    /// a take profit and one for a stop loss, each held by a placeholder until an exit of
    /// its kind takes it (`exits::set_exits`). The caller opens them while attached exits
    /// are open.
    pub fn open_places(&mut self) {
        self.places_open = true;
    }

    fn row(&self, seat: u32) -> EngineResult<&[u8]> {
        let start = index(seat)?
            .checked_mul(SIDECAR_ROW_LEN)
            .ok_or(EngineError::MathOverflow)?;
        let end = start
            .checked_add(SIDECAR_ROW_LEN)
            .ok_or(EngineError::MathOverflow)?;
        self.rows
            .get(start..end)
            .ok_or(EngineError::ChainIncomplete)
    }

    fn row_mut(&mut self, seat: u32) -> EngineResult<&mut [u8]> {
        let start = index(seat)?
            .checked_mul(SIDECAR_ROW_LEN)
            .ok_or(EngineError::MathOverflow)?;
        let end = start
            .checked_add(SIDECAR_ROW_LEN)
            .ok_or(EngineError::MathOverflow)?;
        self.rows
            .get_mut(start..end)
            .ok_or(EngineError::ChainIncomplete)
    }

    fn page(&self, seat: u32) -> EngineResult<&Pool<'a>> {
        self.pages
            .get(home_at(seat)?)
            .and_then(Option::as_ref)
            .ok_or(EngineError::ChainIncomplete)
    }

    /// Whether the call named the seat's home page.
    fn names_home(&self, seat: u32) -> EngineResult<bool> {
        Ok(self.pages.get(home_at(seat)?).is_some_and(Option::is_some))
    }

    fn page_mut(&mut self, seat: u32) -> EngineResult<&mut Pool<'a>> {
        self.pages
            .get_mut(home_at(seat)?)
            .and_then(Option::as_mut)
            .ok_or(EngineError::ChainIncomplete)
    }

    /// The number of overflow positions the seat's row records. Needs no page.
    pub fn count(&self, seat: u32) -> EngineResult<u8> {
        read_byte(self.row(seat)?, ROW_COUNT)
    }

    /// The seat's list `list`: its first node, how many exits it holds and which places its
    /// placeholders hold. An inline slot's bucket needs no page; a body that names no live
    /// position of the seat is `ChainIncomplete`.
    pub(crate) fn exit_list(&self, seat: u32, list: ExitList) -> EngineResult<ListHead> {
        let bytes = match list {
            ExitList::Inline(_) => self.row(seat)?,
            ExitList::Pool(handle) => self
                .page(seat)?
                .resolve_owned(handle, seat)
                .ok_or(EngineError::ChainIncomplete)?
                .as_slice(),
        };
        read_list(bytes, list)
    }

    /// Whether the seat's list `list` is still there: an inline slot's always is, an
    /// overflow position's while its body is live.
    pub(crate) fn has_list(&self, seat: u32, list: ExitList) -> EngineResult<bool> {
        Ok(match list {
            ExitList::Inline(_) => true,
            ExitList::Pool(handle) => self.page(seat)?.resolve_owned(handle, seat).is_some(),
        })
    }

    /// `exit_slots_of` on this store's rows.
    pub fn exit_slots(&self, seat: u32) -> EngineResult<[bool; SEAT_SLOTS]> {
        exit_slots_of(self.rows, seat)
    }

    pub(crate) fn set_exit_list(
        &mut self,
        seat: u32,
        list: ExitList,
        written: ListHead,
    ) -> EngineResult<()> {
        let bytes = match list {
            ExitList::Inline(_) => self.row_mut(seat)?,
            ExitList::Pool(handle) => self
                .page_mut(seat)?
                .resolve_owned_mut(handle, seat)
                .ok_or(EngineError::ChainIncomplete)?
                .as_mut_slice(),
        };
        write_list(bytes, list, written)
    }

    /// Releases the placeholders of a list that holds no exit: the nodes from `head`, one
    /// for each place `held` names, each checked to be a placeholder of the seat.
    fn release_placeholders(
        &mut self,
        seat: u32,
        head: Option<ExitHandle>,
        held: u8,
    ) -> EngineResult<()> {
        let mut at = head;
        for _ in 0..nodes_of(0, held) {
            let handle = at.ok_or(EngineError::ChainIncomplete)?;
            let body = self
                .page(seat)?
                .resolve_owned(handle, seat)
                .ok_or(EngineError::ChainIncomplete)?;
            if placeholder_kind(body)?.is_none() {
                return Err(EngineError::ChainIncomplete);
            }
            at = next_node(body)?;
            self.page_mut(seat)?.release(handle)?;
        }
        match at {
            None => Ok(()),
            Some(_) => Err(EngineError::ChainIncomplete),
        }
    }

    /// Releases the placeholders of every inline slot of `seat` that is no longer in use:
    /// no position, no open lots, no resting order, no cash in its bucket and no exit on
    /// its list. Such a slot then holds nothing and may be given to another market. A call
    /// that did not name the seat's home page leaves them: the slot stays a husk, which is
    /// never retagged (`exit_slots_of`), until a call that names the page.
    pub(crate) fn release_husks(&mut self, seat_index: u32, seat: &Seat) -> EngineResult<()> {
        for slot in 0..SEAT_SLOTS {
            self.release_husk(seat_index, seat, slot)?;
        }
        Ok(())
    }

    /// `release_husks` for the seat's inline slot `slot` alone.
    pub(crate) fn release_husk(
        &mut self,
        seat_index: u32,
        seat: &Seat,
        slot: usize,
    ) -> EngineResult<()> {
        if !self.names_home(seat_index)? {
            return Ok(());
        }
        let list = ExitList::Inline(slot);
        let listed = self.exit_list(seat_index, list)?;
        let cash_at = plus(bucket_at(slot)?, BUCKET_CASH)?;
        let cash: [u8; 8] =
            get_array(self.row(seat_index)?, cash_at).ok_or(EngineError::ChainIncomplete)?;
        let idle = seat.slot_is_empty(slot) && i64::from_le_bytes(cash) == 0;
        if listed.held != 0 && listed.count == 0 && idle {
            self.release_placeholders(seat_index, listed.head, listed.held)?;
            self.set_exit_list(seat_index, list, NO_LIST)?;
        }
        Ok(())
    }

    /// Where each of the seat's lists of exits is kept: the buckets of its inline slots,
    /// then the bodies of its overflow positions in chain order.
    pub(crate) fn exit_lists(&self, seat: u32) -> EngineResult<[Option<ExitList>; MAX_POSITIONS]> {
        let (chain, _) = self.chain(seat)?;
        let inline = (0..SEAT_SLOTS).map(ExitList::Inline);
        let pooled = chain.into_iter().flatten().map(ExitList::Pool);
        let mut lists = [None; MAX_POSITIONS];
        for (list, at) in lists.iter_mut().zip(inline.chain(pooled)) {
            *list = Some(at);
        }
        Ok(lists)
    }

    /// Gives back the slot of every overflow position of the seat that is no longer in use
    /// (no position, no open lots, no resting order and no exit listed), links its chain
    /// again, and returns how many positions it keeps. Only between calls: a call's own
    /// positions are settled when it ends (`commit`), and one still open is
    /// `InvariantBroken`.
    pub(crate) fn release_unused(&mut self, seat: u32) -> EngineResult<u8> {
        if self.undone != 0 || self.pending.iter().any(|p| p.seat.is_some()) {
            return Err(EngineError::InvariantBroken);
        }
        self.relink(seat)?;
        self.count(seat)
    }

    /// The seat's home page, which holds every pool slot the seat owns.
    pub(crate) fn home(&self, seat: u32) -> EngineResult<&Pool<'a>> {
        self.page(seat)
    }

    pub(crate) fn home_mut(&mut self, seat: u32) -> EngineResult<&mut Pool<'a>> {
        self.page_mut(seat)
    }

    /// The handles of the seat's chain, in chain order, each checked to name a live
    /// position slot of the seat on its home page: exactly `count` of them, then the end.
    fn chain(&self, seat: u32) -> EngineResult<([Option<PositionHandle>; OVERFLOW_SLOTS], usize)> {
        let row = self.row(seat)?;
        let count = usize::from(read_byte(row, ROW_COUNT)?);
        let mut handles = [None; OVERFLOW_SLOTS];
        let mut next = read_handle(row, ROW_HEAD)?;
        if count > OVERFLOW_SLOTS {
            return Err(EngineError::ChainIncomplete);
        }
        if count == 0 {
            return match next {
                None => Ok((handles, 0)),
                Some(_) => Err(EngineError::ChainIncomplete),
            };
        }
        let page = self.page(seat)?;
        for held in handles.iter_mut().take(count) {
            let handle = next.ok_or(EngineError::ChainIncomplete)?;
            let body = page
                .resolve_owned(handle, seat)
                .ok_or(EngineError::PoolStaleHandle)?;
            next = read_handle(body, BODY_NEXT)?;
            *held = Some(handle);
        }
        match next {
            None => Ok((handles, count)),
            Some(_) => Err(EngineError::ChainIncomplete),
        }
    }

    /// The seat's overflow positions: its chain on its home page, each body checked to
    /// carry the row's incarnation and a market no other slot of the seat has, then the
    /// positions this call opened for it.
    pub fn load(&self, seat_index: u32, seat: &Seat) -> EngineResult<Overflow> {
        let (handles, count) = self.chain(seat_index)?;
        let incarnation = read_u32(self.row(seat_index)?, ROW_INCARNATION)?;
        let mut overflow = NO_OVERFLOW;
        for (entry, handle) in handles.iter().take(count).enumerate() {
            let handle = handle.ok_or(EngineError::ChainIncomplete)?;
            let body = self
                .page(seat_index)?
                .resolve_owned(handle, seat_index)
                .ok_or(EngineError::PoolStaleHandle)?;
            if read_u32(body, BODY_INCARNATION)? != incarnation {
                return Err(EngineError::ChainIncomplete);
            }
            let tag = slot_tag(usize::from(read_byte(body, BODY_MARKET)?))
                .map_err(|_| EngineError::ChainIncomplete)?;
            if seat.slot_markets.contains(&tag) || overflow.markets.contains(&tag) {
                return Err(EngineError::ChainIncomplete);
            }
            let bit = 1u32
                .checked_shl(u32::try_from(entry).map_err(|_| EngineError::MathOverflow)?)
                .ok_or(EngineError::MathOverflow)?;
            *overflow
                .markets
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = tag;
            *overflow
                .orders
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = read_byte(body, BODY_ORDERS)?;
            *overflow
                .generations
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = read_u32(body, BODY_GENERATION)?;
            *overflow
                .handles
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = handle;
            *overflow
                .perp
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = read_perp(body)?;
            overflow.stored |= bit;
            if read_byte(body, BODY_EXIT_COUNT)? != 0 {
                overflow.listing |= bit;
            }
        }
        for pending in self.pending.iter().filter(|p| p.seat == Some(seat_index)) {
            let entry = overflow
                .markets
                .iter()
                .position(|t| *t == 0)
                .ok_or(EngineError::InvariantBroken)?;
            *overflow
                .markets
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = pending.tag;
            *overflow
                .orders
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = pending.orders;
            *overflow
                .generations
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = pending.generation;
            *overflow
                .perp
                .get_mut(entry)
                .ok_or(EngineError::InvariantBroken)? = pending.perp;
        }
        load_buckets(self.row(seat_index)?, seat, &mut overflow)?;
        Ok(overflow)
    }

    /// Refuses, with the pool's own error, unless the seat's home page can grant one more
    /// claim on top of the ones this call already holds there, and says whether that claim
    /// must be privileged. It is an ordinary claim while the page has a free slot above
    /// its reserve. Only a `takeover` may go on into the reserve, and only while the seat
    /// holds no reserve slot (`holds_reserve_slot`); otherwise the reserve refuses it as
    /// it refuses any ordinary claim, with `PoolReserveOnly`.
    pub(crate) fn admit(&self, seat: u32, takeover: bool) -> EngineResult<bool> {
        let (ordinary, reserved) = self.pending_on_home(seat)?;
        let places = self.places_on_home(seat)?;
        let page = self.page(seat)?;
        let one_more = ordinary.checked_add(1).ok_or(EngineError::MathOverflow)?;
        match page.admits_both(one_more, reserved, places) {
            Err(EngineError::PoolReserveOnly) if takeover && !self.holds_reserve_slot(seat)? => {
                let one_more = reserved.checked_add(1).ok_or(EngineError::MathOverflow)?;
                page.admits_both(ordinary, one_more, places)?;
                Ok(true)
            }
            admitted => admitted.map(|()| false),
        }
    }

    /// The place claims this call holds on the seat's home page: two for each market slot
    /// whose places are pending.
    fn places_on_home(&self, seat: u32) -> EngineResult<u32> {
        let home = home_at(seat)?;
        let mut places = 0u32;
        for (other, _) in self.places.iter().flatten() {
            if home_at(*other)? == home {
                places = places
                    .checked_add(u32::from(EXITS_PER_POSITION))
                    .ok_or(EngineError::MathOverflow)?;
            }
        }
        Ok(places)
    }

    /// Whether this call is to claim the places of the seat's slot of `market`, and whether
    /// it may: a market slot claims them only while the call has opened them
    /// (`open_places`) and only for a seat other than seats 0 and 1.
    pub(crate) fn places_wanted(&self, seat: u32, market: usize) -> EngineResult<bool> {
        let tag = slot_tag(market)?;
        let pending = self.places.contains(&Some((seat, tag)));
        Ok(self.places_open && seat > 1 && !pending)
    }

    /// Refuses, with the pool's own error, unless the seat's home page can grant the two
    /// place claims of one more market slot above its reserve, on top of every claim this
    /// call already holds there. A place never takes the reserve.
    pub(crate) fn admit_places(&self, seat: u32) -> EngineResult<()> {
        let (ordinary, reserved) = self.pending_on_home(seat)?;
        let places = self
            .places_on_home(seat)?
            .checked_add(u32::from(EXITS_PER_POSITION))
            .ok_or(EngineError::MathOverflow)?;
        self.page(seat)?.admits_both(ordinary, reserved, places)
    }

    /// Records that the seat's slot of `market` claims its places when the call succeeds.
    pub(crate) fn pend_places(&mut self, seat: u32, market: usize) -> EngineResult<()> {
        let tag = slot_tag(market)?;
        let free = self
            .places
            .iter_mut()
            .find(|pending| pending.is_none())
            .ok_or(EngineError::InvariantBroken)?;
        *free = Some((seat, tag));
        Ok(())
    }

    /// The call succeeded: each market slot whose places are pending and that is in use now
    /// with an empty list claims two slots of kind exit on its seat's home page and lists
    /// them, a take profit's placeholder then a stop loss's, as its places. A slot that is
    /// not in use any more, or whose list holds something, claims none.
    pub(crate) fn settle_places(&mut self, seats: &[Seat]) -> EngineResult<()> {
        let places = self.places;
        self.places = [None; PENDING_CLAIMS];
        for (seat_index, tag) in places.into_iter().flatten() {
            let seat = seats
                .get(index(seat_index)?)
                .ok_or(EngineError::SeatOutOfRange)?;
            let Some(list) = self.list_in_use(seat_index, seat, tag)? else {
                continue;
            };
            if self.exit_list(seat_index, list)? != NO_LIST {
                continue;
            }
            let market = tag.checked_sub(1).ok_or(EngineError::InvariantBroken)?;
            let stop_loss = self.listed_placeholder(seat_index, EXIT_STOP_LOSS, market, None)?;
            let take_profit =
                self.listed_placeholder(seat_index, EXIT_TAKE_PROFIT, market, Some(stop_loss))?;
            self.set_exit_list(
                seat_index,
                list,
                ListHead {
                    head: Some(take_profit),
                    count: 0,
                    held: BOTH_PLACES,
                },
            )?;
        }
        Ok(())
    }

    /// Claims one slot of kind exit on the seat's home page and writes a placeholder of
    /// `kind` into it, linked to `next`.
    fn listed_placeholder(
        &mut self,
        seat: u32,
        kind: u8,
        market: u8,
        next: Option<ExitHandle>,
    ) -> EngineResult<ExitHandle> {
        let page = self.page_mut(seat)?;
        let handle = page.claim::<ExitKind>(seat, false)?;
        *page
            .resolve_owned_mut(handle, seat)
            .ok_or(EngineError::PoolStaleHandle)? = placeholder(kind, market, next)?;
        Ok(handle)
    }

    /// The list of the seat's slot tagged `tag` while that slot is in use (a position,
    /// open lots, a resting order or cash in its bucket), and `None` otherwise.
    fn list_in_use(&self, seat_index: u32, seat: &Seat, tag: u8) -> EngineResult<Option<ExitList>> {
        if let Some(slot) = seat.slot_markets.iter().position(|t| *t == tag) {
            let cash_at = plus(bucket_at(slot)?, BUCKET_CASH)?;
            let cash: [u8; 8] =
                get_array(self.row(seat_index)?, cash_at).ok_or(EngineError::ChainIncomplete)?;
            let in_use = !seat.slot_is_empty(slot) || i64::from_le_bytes(cash) != 0;
            return Ok(in_use.then_some(ExitList::Inline(slot)));
        }
        let (chain, count) = self.chain(seat_index)?;
        let page = self.page(seat_index)?;
        for handle in chain.into_iter().take(count).flatten() {
            let body = page
                .resolve_owned(handle, seat_index)
                .ok_or(EngineError::PoolStaleHandle)?;
            if read_byte(body, BODY_MARKET)?.checked_add(1) == Some(tag) {
                let idle =
                    slot_is_flat_and_idle(&read_perp(body)?) && read_byte(body, BODY_ORDERS)? == 0;
                return Ok((!idle).then_some(ExitList::Pool(handle)));
            }
        }
        Ok(None)
    }

    /// The ordinary and the privileged claims this call holds on the seat's home page.
    fn pending_on_home(&self, seat: u32) -> EngineResult<(u32, u32)> {
        let home = home_at(seat)?;
        let mut ordinary = 0u32;
        let mut reserved = 0u32;
        for pending in &self.pending {
            if let Some(other) = pending.seat {
                if home_at(other)? == home {
                    let held = if pending.privileged {
                        &mut reserved
                    } else {
                        &mut ordinary
                    };
                    *held = held.checked_add(1).ok_or(EngineError::MathOverflow)?;
                }
            }
        }
        Ok((ordinary, reserved))
    }

    /// Whether the seat holds a slot of its home page that was taken from the reserve, or
    /// has a privileged claim pending in this call: one seat holds at most one reserve
    /// slot at a time.
    fn holds_reserve_slot(&self, seat: u32) -> EngineResult<bool> {
        let pending = self
            .pending
            .iter()
            .any(|p| p.seat == Some(seat) && p.privileged);
        if pending {
            return Ok(true);
        }
        let (chain, count) = self.chain(seat)?;
        let page = self.page(seat)?;
        for handle in chain.into_iter().take(count).flatten() {
            if page
                .from_reserve(handle)
                .ok_or(EngineError::PoolStaleHandle)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Marks the position the seat opened on `market` in this call as a liquidation
    /// takeover's that needs the reserve, so its claim at commit may use it.
    pub(crate) fn privilege(&mut self, seat: u32, market: usize) -> EngineResult<()> {
        let tag = slot_tag(market)?;
        let pending = self
            .pending
            .iter_mut()
            .find(|p| p.seat == Some(seat) && p.tag == tag)
            .ok_or(EngineError::InvariantBroken)?;
        pending.privileged = true;
        Ok(())
    }

    /// Writes `overflow` back for the seat: each stored entry into its body, keeping the
    /// body it overwrites, and each new one as pending. Reports whether any byte changed.
    pub(crate) fn write(&mut self, seat: u32, overflow: &Overflow) -> EngineResult<bool> {
        let mut changed = false;
        for entry in 0..OVERFLOW_SLOTS {
            let tag = *overflow
                .markets
                .get(entry)
                .ok_or(EngineError::InvariantBroken)?;
            let perp = *overflow
                .perp
                .get(entry)
                .ok_or(EngineError::InvariantBroken)?;
            let orders = *overflow
                .orders
                .get(entry)
                .ok_or(EngineError::InvariantBroken)?;
            let generation = *overflow
                .generations
                .get(entry)
                .ok_or(EngineError::InvariantBroken)?;
            if overflow.is_stored(entry) {
                let handle = *overflow
                    .handles
                    .get(entry)
                    .ok_or(EngineError::InvariantBroken)?;
                changed |= self.write_stored(seat, handle, &perp, orders, generation, tag)?;
            } else if tag != 0 {
                changed |= self.write_pending(seat, &perp, orders, generation, tag)?;
            }
        }
        changed |= self.write_buckets(seat, overflow)?;
        Ok(changed)
    }

    /// Writes the cash and mode of the seat's buckets into its row, keeping the row's
    /// money fields as they were before the call's first write of them.
    fn write_buckets(&mut self, seat: u32, overflow: &Overflow) -> EngineResult<bool> {
        let before = bucket_money(self.row(seat)?)?;
        let after = money_of(overflow)?;
        if after == before {
            return Ok(false);
        }
        let recorded = self
            .undo
            .iter()
            .take(self.undone)
            .any(|entry| entry.seat == seat && entry.index == ROW_UNDO);
        if !recorded {
            let entry = self
                .undo
                .get_mut(self.undone)
                .ok_or(EngineError::JournalFull)?;
            let mut kept = BodyUndo {
                seat,
                index: ROW_UNDO,
                generation: 0,
                _padding: 0,
                body: [0; POOL_BODY_SIZE],
            };
            put(&mut kept.body, 0, &before).ok_or(EngineError::InvariantBroken)?;
            *entry = kept;
            self.undone = self
                .undone
                .checked_add(1)
                .ok_or(EngineError::MathOverflow)?;
        }
        put_bucket_money(self.row_mut(seat)?, &after)?;
        Ok(true)
    }

    fn write_stored(
        &mut self,
        seat: u32,
        handle: PositionHandle,
        perp: &PerpSlot,
        orders: u8,
        generation: u32,
        tag: u8,
    ) -> EngineResult<bool> {
        let before = *self
            .page(seat)?
            .resolve_owned(handle, seat)
            .ok_or(EngineError::PoolStaleHandle)?;
        let mut after = before;
        if read_byte(&before, BODY_MARKET)?.checked_add(1) != Some(tag) {
            return Err(EngineError::InvariantBroken);
        }
        write_body(&mut after, perp, orders, generation, tag)?;
        if after == before {
            return Ok(false);
        }
        self.remember(seat, handle, &before)?;
        *self
            .page_mut(seat)?
            .resolve_owned_mut(handle, seat)
            .ok_or(EngineError::PoolStaleHandle)? = after;
        Ok(true)
    }

    fn write_pending(
        &mut self,
        seat: u32,
        perp: &PerpSlot,
        orders: u8,
        generation: u32,
        tag: u8,
    ) -> EngineResult<bool> {
        let found = self
            .pending
            .iter()
            .position(|p| p.seat == Some(seat) && p.tag == tag);
        let at = match found {
            Some(at) => at,
            None => self
                .pending
                .iter()
                .position(|p| p.seat.is_none())
                .ok_or(EngineError::InvariantBroken)?,
        };
        let slot = self
            .pending
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)?;
        let next = Pending {
            seat: Some(seat),
            tag,
            orders,
            generation,
            perp: *perp,
            privileged: slot.privileged,
        };
        let changed = found.is_none()
            || slot.orders != orders
            || slot.generation != generation
            || slot.perp != *perp;
        *slot = next;
        Ok(changed)
    }

    fn remember(
        &mut self,
        seat: u32,
        handle: PositionHandle,
        body: &[u8; POOL_BODY_SIZE],
    ) -> EngineResult<()> {
        let page = home_at(seat)?;
        let recorded = self
            .undo
            .iter()
            .take(self.undone)
            .any(|entry| home_at(entry.seat).ok() == Some(page) && entry.index == handle.index);
        if recorded {
            return Ok(());
        }
        let entry = self
            .undo
            .get_mut(self.undone)
            .ok_or(EngineError::JournalFull)?;
        *entry = BodyUndo {
            seat,
            index: handle.index,
            generation: handle.generation,
            _padding: 0,
            body: *body,
        };
        self.undone = self
            .undone
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
        Ok(())
    }

    /// Puts back every body this call overwrote and forgets the positions it opened.
    pub(crate) fn rollback(&mut self) {
        for at in (0..self.undone).rev() {
            let Some(entry) = self.undo.get(at).copied() else {
                continue;
            };
            if entry.index == ROW_UNDO {
                if let Ok(row) = self.row_mut(entry.seat) {
                    let _ = put_bucket_money(row, &entry.body);
                }
                continue;
            }
            let handle: PositionHandle = Handle::new(entry.index, entry.generation);
            if let Ok(page) = self.page_mut(entry.seat) {
                if let Some(body) = page.resolve_owned_mut(handle, entry.seat) {
                    *body = entry.body;
                }
            }
        }
        self.undone = 0;
        self.pending = [NO_PENDING; PENDING_CLAIMS];
        self.places = [None; PENDING_CLAIMS];
    }

    /// The call succeeded: for each seat it touched, every overflow position that is now
    /// empty gives its slot back, every position it opened that is not empty claims one,
    /// and the seat's chain is linked again in that order.
    pub(crate) fn commit(&mut self) -> EngineResult<()> {
        let mut touched = [None; OVERFLOW_UNDO_ENTRIES + PENDING_CLAIMS];
        let undone = self
            .undo
            .iter()
            .take(self.undone)
            .filter(|entry| entry.index != ROW_UNDO)
            .map(|entry| entry.seat);
        let opened = self.pending.iter().filter_map(|p| p.seat);
        for seat in undone.chain(opened) {
            if !touched.contains(&Some(seat)) {
                let free = touched
                    .iter_mut()
                    .find(|t| t.is_none())
                    .ok_or(EngineError::InvariantBroken)?;
                *free = Some(seat);
            }
        }
        for seat in touched.into_iter().flatten() {
            self.relink(seat)?;
        }
        self.undone = 0;
        self.pending = [NO_PENDING; PENDING_CLAIMS];
        Ok(())
    }

    fn relink(&mut self, seat: u32) -> EngineResult<()> {
        let (chain, count) = self.chain(seat)?;
        let incarnation = read_u32(self.row(seat)?, ROW_INCARNATION)?;
        let mut kept = [None; OVERFLOW_SLOTS];
        let mut len = 0usize;
        for handle in chain.into_iter().take(count).flatten() {
            let body = self
                .page(seat)?
                .resolve_owned(handle, seat)
                .ok_or(EngineError::PoolStaleHandle)?;
            let listed = read_list(body, ExitList::Pool(handle))?;
            let idle = slot_is_flat_and_idle(&read_perp(body)?)
                && read_byte(body, BODY_ORDERS)? == 0
                && listed.count == 0;
            if idle {
                self.release_placeholders(seat, listed.head, listed.held)?;
                self.page_mut(seat)?.release(handle)?;
            } else {
                *kept.get_mut(len).ok_or(EngineError::InvariantBroken)? = Some(handle);
                len = len.checked_add(1).ok_or(EngineError::MathOverflow)?;
            }
        }
        for at in 0..PENDING_CLAIMS {
            let pending = *self.pending.get(at).ok_or(EngineError::InvariantBroken)?;
            let opened = pending.seat == Some(seat)
                && !(slot_is_flat_and_idle(&pending.perp) && pending.orders == 0);
            if !opened {
                continue;
            }
            let page = self.page_mut(seat)?;
            let handle = page.claim::<PositionKind>(seat, pending.privileged)?;
            let body = page
                .resolve_owned_mut(handle, seat)
                .ok_or(EngineError::PoolStaleHandle)?;
            write_body(
                body,
                &pending.perp,
                pending.orders,
                pending.generation,
                pending.tag,
            )?;
            write_u32(body, BODY_INCARNATION, incarnation)?;
            *kept.get_mut(len).ok_or(EngineError::InvariantBroken)? = Some(handle);
            len = len.checked_add(1).ok_or(EngineError::MathOverflow)?;
        }
        for at in 0..len {
            let handle = kept
                .get(at)
                .copied()
                .flatten()
                .ok_or(EngineError::InvariantBroken)?;
            let following = at.checked_add(1).ok_or(EngineError::MathOverflow)?;
            let next = kept.get(following).copied().flatten();
            let body = self
                .page_mut(seat)?
                .resolve_owned_mut(handle, seat)
                .ok_or(EngineError::PoolStaleHandle)?;
            write_handle(body, BODY_NEXT, next)?;
        }
        let head = kept.first().copied().flatten();
        let count = u8::try_from(len).map_err(|_| EngineError::MathOverflow)?;
        let row = self.row_mut(seat)?;
        write_handle(row, ROW_HEAD, head)?;
        write_byte(row, ROW_COUNT, count)
    }
}
