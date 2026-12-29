use bytemuck::{Pod, Zeroable};
use core::mem::{align_of, offset_of, size_of};

use crate::error::{EngineError, EngineResult};

/// The seats a ledger is created with. A ledger may grow past this; the engine
/// takes any number of seats.
pub const MIN_SEATS: usize = 2_048;
pub const ORDERS_PER_SIDE: usize = 1_024;
/// The current layout's market ids, 0 to 7.
pub const MARKETS: usize = 8;
/// The next layout's market ids, 0 to 55: one row of a risk page each. A seat slot tag,
/// the id plus one, fits a byte for each of them, and a u64 mask has a bit for each.
pub const MARKET_IDS: usize = 56;
pub const SPOT_TOKENS: usize = 4;
pub const MAX_OPEN_ORDERS: usize = 32;
/// Upper bound for the `max_steps` argument of one `place_order` (RULES 4).
pub const MAX_FILLS: usize = 32;
/// The walk budget of one order under a stop: the most resting orders it walks past
/// without filling, because the fill would grow their maker. A skip writes nothing, so it
/// spends this budget and not the step limit; reaching it ends matching with its own
/// status (`docs/next-layout/07-orders-seats-and-trader-calls.md`, R1). A skip of a maker at
/// twelve positions costs about 4,700 compute units, so the whole budget about 450,000:
/// the most the order's record of passed orders holds beside `MAX_FILLS`, at a third of a
/// transaction's compute.
pub const MAX_SKIPS: usize = 96;

/// RULES 5: taker fees are credited to this seat.
pub const FEE_SEAT: u32 = 0;
/// RULES 8: liquidation shortfalls are paid from this seat.
pub const INSURANCE_SEAT: u32 = 1;
pub const RESERVED_SEATS: usize = 2;

pub const SEAT_FREE: u8 = 0;
pub const SEAT_OPEN: u8 = 1;

pub const KIND_SPOT: u8 = 1;
pub const KIND_PERP: u8 = 2;

pub const STATUS_ACTIVE: u8 = 0;
pub const STATUS_PAUSED: u8 = 1;
pub const STATUS_REDUCE_ONLY: u8 = 2;

/// RULES 9: what the market's price source last showed. Only `sync_price` sets it.
pub const ORACLE_HEALTHY: u8 = 0;
/// RULES 9: the source moved beyond the move limit and the mark did not follow.
pub const ORACLE_DISLOCATED: u8 = 1;
/// RULES 9: the mark jumped to the source; the window in which that is settled is open.
pub const ORACLE_SETTLING: u8 = 2;

/// RULES 9: why the last incident opened.
pub const INCIDENT_MOVE_BEYOND_LIMIT: u8 = 1;
pub const INCIDENT_SETTLED_GAP: u8 = 2;

pub const ORDER_FLAG_ASK: u8 = 1;
/// `Order.flags` bit 2: a shared-budget order, which locks nothing and is margined when it
/// fills (`docs/next-layout/02-money-margin-and-liquidation.md`, 6).
pub const ORDER_FLAG_SHARED: u8 = 4;

/// RULES 3a: `MarketParams.access` bit. On, an order that could rest needs its seat
/// listed as a maker on the market.
pub const ACCESS_MAKERS_LISTED: u8 = 1;
/// RULES 3a: `MarketParams.access` bit. On, an order that could match and is not
/// reduce-only needs its seat listed as a taker on the market.
pub const ACCESS_TAKERS_LISTED: u8 = 2;

/// RULES 6: the markets a seat can hold a position or resting orders on at once.
pub const SEAT_SLOTS: usize = 4;

const _: () = assert!(MARKETS <= u8::BITS as usize);
const _: () = assert!(MARKETS <= u8::MAX as usize);
const _: () = assert!(MARKETS <= MARKET_IDS && MARKET_IDS < u8::MAX as usize);
const _: () = assert!(MARKET_IDS <= u64::BITS as usize);
const _: () = assert!(MAX_OPEN_ORDERS <= u8::MAX as usize);

/// Whether bit `market_id` of a per-market list is set. An id past the list's bits
/// is never listed.
pub(crate) fn listed_on(list: u8, market_id: u8) -> bool {
    list.checked_shr(u32::from(market_id))
        .is_some_and(|shifted| shifted & 1 == 1)
}

const MAX_BPS: u16 = 10_000;
/// RULES 12.
pub const MAX_TAKER_FEE_BPS: u16 = 100;
/// RULES 3.3: the outer band. No order may be further from the mark in either direction.
pub const OUTER_BAND_BPS: u16 = 5_000;
/// The most one update may raise a market's maintenance margin, in bps
/// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 5.3).
pub const MAX_MM_RISE_BPS: u16 = 100;

/// RULES 12: the most a seat may hold of one token, and the most deposits, fees,
/// penalties and insurance may take its collateral in either direction. 2^62 atoms is 4.6 trillion nUSD at 6 decimals, far above any
/// real supply, and two capped amounts still add up inside 63 bits, so no credit to a
/// capped balance can overflow whatever the other side of a fill holds.
pub const BALANCE_CAP: u64 = 1 << 62;

/// RULES 9 and 12: the highest price a feed accepts, in quote atoms per lot. 2^35
/// atoms is about 34,000 nUSD at 6 decimals; a dearer asset takes a smaller lot.
pub const MAX_PRICE: u64 = 1 << 35;

/// RULES 9: the shortest `settle_window` a market uses, in seconds. A shorter stored
/// value is read as this one, so a settled gap always holds the market settling for
/// long enough for liquidations at the new mark to run.
pub const MIN_SETTLE_WINDOW: i64 = 60;

/// RULES 9: how far ahead of the rollup's clock a price source's stamp may be, in
/// seconds, before the print is refused.
pub const MAX_CLOCK_LEAD: i64 = 2;

/// RULES 12: the highest `open_interest_cap` a market may have, in lots. A position is
/// at most its market's open interest, so a seat holding the cap in every one of its
/// slots, at the highest price, holds `BALANCE_CAP` of notional and no more.
pub const MAX_OPEN_INTEREST_CAP: u64 = 1 << 24;

const _: () = assert!(
    MAX_OPEN_INTEREST_CAP as u128 * MAX_PRICE as u128 * SEAT_SLOTS as u128 <= BALANCE_CAP as u128
);

/// RULES 7: funding is quoted per this many seconds, 8 hours.
pub const FUNDING_PERIOD: i64 = 28_800;
/// RULES 7: the carry counts fractions of an atom per lot in these units.
pub const FUNDING_CARRY_SCALE: i128 = 1 << 16;
/// RULES 7: `K`, how many times over the taker fees must pay for the funding they move.
pub const FUNDING_FEE_MARGIN: i128 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketKind {
    Spot,
    Perp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Bid,
    Ask,
}

impl Side {
    pub const fn opposite(self) -> Side {
        match self {
            Side::Bid => Side::Ask,
            Side::Ask => Side::Bid,
        }
    }
}

/// RULES 5: two disjoint amounts per token. Unsigned, so neither can go negative.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct TokenBalance {
    pub available: u64,
    pub locked: u64,
}

/// RULES 6: one perpetual position. `quote` is zero whenever `base` is zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PerpSlot {
    pub base: i64,
    pub quote: i64,
    pub funding_checkpoint: i64,
    pub open_bid_lots: u64,
    pub open_ask_lots: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Seat {
    pub owner: [u8; 32],
    /// Increases by one in every call that changes any other byte of the seat.
    pub version: u64,
    /// RULES 6: cross-margin collateral in quote atoms. Negative only after a loss that
    /// the insurance seat could not cover (RULES 8.5).
    pub collateral: i64,
    pub spot: [TokenBalance; SPOT_TOKENS],
    /// RULES 3a: bit `m` set lists the seat as a maker on market `m`.
    pub maker_markets: u8,
    /// Bytes 113..=119: the two high bytes of the generations of slots 0, 1 and 2, and
    /// the middle byte of slot 3's. See `Seat::generation`.
    pub generation_ext: [u8; 7],
    /// RULES 3a: bit `m` set lists the seat as a taker on market `m`.
    pub taker_markets: u8,
    /// Byte 121: the high byte of slot 3's generation.
    pub generation_ext_top: u8,
    /// Byte 122: how many overflow positions the seat holds in the pool, as its sidecar
    /// row counts them; zero on the current layout. A seat with any is read only together
    /// with its home page, and is never empty.
    pub overflow_count: u8,
    /// Byte 123: bit `k` set holds inline slot `k` in isolated margin, its money in the
    /// cash of the slot's bucket in the sidecar row, whose `mode` byte mirrors the bit
    /// (`crate::isolated`). Zero on the current layout. A seat with any bit set is read
    /// only together with its sidecar row, and is never empty.
    pub isolated: u8,
    /// RULES 12: counts the owner key resets of the seat and the generation rollovers.
    /// A trigger record carries the value it was set under. Carried through release and
    /// take of the seat, like `version`, never reset.
    pub seat_epoch: u32,
    /// RULES 6: the seat's `SEAT_SLOTS` market slots. Slot `k` belongs to the market
    /// `slot_markets[k] - 1`, empty or not.
    pub perp: [PerpSlot; SEAT_SLOTS],
    /// Market id plus one of slot `k`; zero means the slot is free.
    pub slot_markets: [u8; SEAT_SLOTS],
    /// Resting orders of the seat on the market of slot `k`. At most `MAX_OPEN_ORDERS`,
    /// so one byte each.
    pub slot_orders: [u8; SEAT_SLOTS],
    pub status: u8,
    /// RULES 3a: nonzero blocks the seat on every market. Any nonzero value blocks, so
    /// a byte that is not exactly 0 or 1 fails closed.
    pub blocked: u8,
    /// Low bytes of the position generations of slots 0 and 1. See `Seat::generation`.
    pub generation_low: [u8; 2],
    /// RULES 12: in a free seat, the index plus one of the next free seat, zero at the
    /// end of the list. Zero in every open seat. The index plus one of any seat of a
    /// ledger is at most `MAX_FREE_LINK`, so it fits.
    pub next_free: u16,
    /// Low bytes of the position generations of slots 2 and 3.
    pub generation_high: [u8; 2],
}

/// The largest position generation of a slot, 24 bits. One position end past it moves
/// the seat to its next epoch and starts every slot's generation again from zero.
pub const GENERATION_MAX: u32 = 0x00FF_FFFF;

/// The largest free list link: one past the highest seat index of the largest ledger.
pub const MAX_FREE_LINK: u32 = 34_493;
const _: () = assert!(MAX_FREE_LINK <= u16::MAX as u32);

/// What a market without a slot reads as: flat, with no orders.
pub(crate) const EMPTY_SLOT: PerpSlot = PerpSlot {
    base: 0,
    quote: 0,
    funding_checkpoint: 0,
    open_bid_lots: 0,
    open_ask_lots: 0,
};

/// The tag of the slot that belongs to `market`: its id plus one, for any id of either
/// layout.
pub(crate) fn slot_tag(market: usize) -> EngineResult<u8> {
    if market >= MARKET_IDS {
        return Err(EngineError::InvalidMarketParams);
    }
    market
        .checked_add(1)
        .and_then(|tag| u8::try_from(tag).ok())
        .ok_or(EngineError::InvalidMarketParams)
}

impl Seat {
    pub fn is_open(&self) -> bool {
        self.status == SEAT_OPEN
    }

    /// RULES 3a: a blocked seat sends only reduce-only orders, on every market.
    pub fn is_blocked(&self) -> bool {
        self.blocked != 0
    }

    /// RULES 3a: the seat may rest an order on the market `params` describes: it is not
    /// blocked, and the market's maker list is off or lists it.
    pub fn may_make(&self, params: &MarketParams) -> bool {
        !self.is_blocked()
            && (params.access & ACCESS_MAKERS_LISTED == 0
                || listed_on(self.maker_markets, params.market_id))
    }

    /// RULES 3a: the seat may match an order that is not reduce-only on the market
    /// `params` describes: it is not blocked, and the market's taker list is off or
    /// lists it.
    pub fn may_take(&self, params: &MarketParams) -> bool {
        !self.is_blocked()
            && (params.access & ACCESS_TAKERS_LISTED == 0
                || listed_on(self.taker_markets, params.market_id))
    }

    pub(crate) fn token(&self, token: u8) -> EngineResult<&TokenBalance> {
        self.spot
            .get(usize::from(token))
            .ok_or(EngineError::InvalidToken)
    }

    pub(crate) fn token_mut(&mut self, token: u8) -> EngineResult<&mut TokenBalance> {
        self.spot
            .get_mut(usize::from(token))
            .ok_or(EngineError::InvalidToken)
    }

    /// RULES 6: a slot with no position, no open lots and no resting orders. Its tag,
    /// and the funding checkpoint it last held, do not count.
    pub fn slot_is_empty(&self, slot: usize) -> bool {
        match (self.perp.get(slot), self.slot_orders.get(slot)) {
            (Some(s), Some(orders)) => {
                s.base == 0
                    && s.quote == 0
                    && s.open_bid_lots == 0
                    && s.open_ask_lots == 0
                    && *orders == 0
            }
            _ => false,
        }
    }

    /// RULES 6: the slot tagged for `market`, empty or not.
    pub fn slot_index(&self, market: usize) -> Option<usize> {
        let tag = slot_tag(market).ok()?;
        self.slot_markets.iter().position(|t| *t == tag)
    }

    /// The position generation of slot `slot`, 24 bits: it rises by one whenever a
    /// nonzero position of the slot ends or flips, so no two positions the slot holds
    /// share one under the same `seat_epoch`. Past `GENERATION_MAX` the seat's epoch
    /// moves on and every slot starts again from zero. A trigger set on a position
    /// remembers the epoch and the generation. Both are carried through release and take
    /// of the seat, like `version`, never reset.
    ///
    /// The low byte of slot `k` sits beside the free list link (`generation_low` for
    /// slots 0 and 1, `generation_high` for 2 and 3); the two higher bytes sit in the
    /// bytes the access lists left over: slot 0 in 113 and 114, slot 1 in 115 and 116,
    /// slot 2 in 117 and 118, slot 3 in 119 and 121, least significant first.
    pub fn generation(&self, slot: usize) -> u32 {
        match self.generation_bytes(slot) {
            Some([low, mid, high]) => u32::from_le_bytes([low, mid, high, 0]),
            None => 0,
        }
    }

    /// The generations of all slots, in slot order.
    pub fn generations(&self) -> [u32; SEAT_SLOTS] {
        core::array::from_fn(|slot| self.generation(slot))
    }

    /// Writes the generation of every slot. A value past `GENERATION_MAX` is refused
    /// and nothing is written.
    pub fn set_generations(&mut self, generations: [u32; SEAT_SLOTS]) -> EngineResult<()> {
        if generations.iter().any(|g| *g > GENERATION_MAX) {
            return Err(EngineError::InvariantBroken);
        }
        for (slot, generation) in generations.into_iter().enumerate() {
            let [low, mid, high, _] = generation.to_le_bytes();
            self.set_generation_bytes(slot, [low, mid, high])?;
        }
        Ok(())
    }

    fn generation_bytes(&self, slot: usize) -> Option<[u8; 3]> {
        let [low_0, low_1] = self.generation_low;
        let [low_2, low_3] = self.generation_high;
        let [ext_0, ext_1, ext_2, ext_3, ext_4, ext_5, ext_6] = self.generation_ext;
        match slot {
            0 => Some([low_0, ext_0, ext_1]),
            1 => Some([low_1, ext_2, ext_3]),
            2 => Some([low_2, ext_4, ext_5]),
            3 => Some([low_3, ext_6, self.generation_ext_top]),
            _ => None,
        }
    }

    fn set_generation_bytes(&mut self, slot: usize, [low, mid, high]: [u8; 3]) -> EngineResult<()> {
        let [low_0, low_1] = &mut self.generation_low;
        let [low_2, low_3] = &mut self.generation_high;
        let [ext_0, ext_1, ext_2, ext_3, ext_4, ext_5, ext_6] = &mut self.generation_ext;
        let (low_at, mid_at, high_at) = match slot {
            0 => (low_0, ext_0, ext_1),
            1 => (low_1, ext_2, ext_3),
            2 => (low_2, ext_4, ext_5),
            3 => (low_3, ext_6, &mut self.generation_ext_top),
            _ => return Err(EngineError::InvariantBroken),
        };
        *low_at = low;
        *mid_at = mid;
        *high_at = high;
        Ok(())
    }

    /// RULES 12: copies the seat epoch and all twelve generation bytes of `from`, the
    /// only bytes besides `version` that survive a seat being zeroed on release or take.
    pub(crate) fn carry_identity(&mut self, from: &Seat) {
        self.seat_epoch = from.seat_epoch;
        self.generation_low = from.generation_low;
        self.generation_high = from.generation_high;
        self.generation_ext = from.generation_ext;
        self.generation_ext_top = from.generation_ext_top;
    }

    /// RULES 12: the seat's epoch. See the field.
    pub fn seat_epoch(&self) -> u32 {
        self.seat_epoch
    }

    /// RULES 12: moves the seat to its next epoch, which kills every trigger record set
    /// under an earlier one. Refused at `u32::MAX` with `SeatEpochExhausted`, and then
    /// nothing changes.
    pub(crate) fn next_epoch(&mut self) -> EngineResult<()> {
        self.seat_epoch = self
            .seat_epoch
            .checked_add(1)
            .ok_or(EngineError::SeatEpochExhausted)?;
        Ok(())
    }

    /// RULES 6, 12: a nonzero position of `slot` ended or flipped, so its generation
    /// rises. At `GENERATION_MAX` the seat's epoch rises instead and every slot's
    /// generation returns to zero. Refused with `SeatEpochExhausted` when the epoch
    /// cannot rise, and then nothing changes.
    pub(crate) fn bump_generation(&mut self, slot: usize) -> EngineResult<()> {
        let mut generations = self.generations();
        let one = generations
            .get_mut(slot)
            .ok_or(EngineError::InvariantBroken)?;
        if *one >= GENERATION_MAX {
            self.next_epoch()?;
            generations = [0; SEAT_SLOTS];
        } else {
            *one = one.checked_add(1).ok_or(EngineError::MathOverflow)?;
        }
        self.set_generations(generations)
    }

    /// RULES 6: the market's slot, or a flat slot with no orders when it has none, so
    /// every read treats a market the seat never touched as flat.
    pub fn slot(&self, market: usize) -> EngineResult<&PerpSlot> {
        let tag = slot_tag(market)?;
        Ok(self
            .slot_markets
            .iter()
            .zip(self.perp.iter())
            .find(|(t, _)| **t == tag)
            .map_or(&EMPTY_SLOT, |(_, slot)| slot))
    }

    /// RULES 6: the slots that belong to a market, with that market's id, empty ones
    /// included.
    pub(crate) fn tagged_slots(&self) -> impl Iterator<Item = (usize, &PerpSlot)> {
        self.slot_markets
            .iter()
            .zip(self.perp.iter())
            .filter_map(|(tag, slot)| tag.checked_sub(1).map(|market| (usize::from(market), slot)))
    }

    pub(crate) fn tagged_slots_mut(&mut self) -> impl Iterator<Item = (usize, &mut PerpSlot)> {
        self.slot_markets
            .iter()
            .zip(self.perp.iter_mut())
            .filter_map(|(tag, slot)| tag.checked_sub(1).map(|market| (usize::from(market), slot)))
    }

    /// RULES 6: the slot of `market`, claiming one when it has none: the first free
    /// slot, else the first tagged slot that is empty and that `kept` does not mark,
    /// which is zeroed in full so a stale funding checkpoint never reaches the new market.
    /// A slot `kept` marks still lists an exit and stays its market's until the exit is
    /// gone. `SlotsFull` when all `SEAT_SLOTS` hold something. Every operation acts on one
    /// market per seat, so the slot it relies on is the one `slot_index` finds first.
    pub(crate) fn claim_slot(
        &mut self,
        market: usize,
        kept: &[bool; SEAT_SLOTS],
    ) -> EngineResult<usize> {
        let tag = slot_tag(market)?;
        if let Some(at) = self.slot_index(market) {
            return Ok(at);
        }
        let free = self.slot_markets.iter().position(|t| *t == 0);
        let at = match free {
            Some(at) => at,
            None => (0..SEAT_SLOTS)
                .find(|at| {
                    self.slot_is_empty(*at)
                        && kept.get(*at) == Some(&false)
                        && !self.slot_is_isolated(*at)
                })
                .ok_or(EngineError::SlotsFull)?,
        };
        *self.perp.get_mut(at).ok_or(EngineError::InvariantBroken)? = PerpSlot::zeroed();
        *self
            .slot_orders
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = 0;
        *self
            .slot_markets
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)? = tag;
        Ok(at)
    }

    /// RULES 6: resting orders of the seat on `market`; zero when it has no slot.
    pub fn open_order_count(&self, market: usize) -> EngineResult<u8> {
        slot_tag(market)?;
        Ok(self
            .slot_index(market)
            .and_then(|at| self.slot_orders.get(at))
            .copied()
            .unwrap_or(0))
    }

    /// Whether inline slot `slot` is held in isolated margin (`Seat::isolated`).
    pub fn slot_is_isolated(&self, slot: usize) -> bool {
        u32::try_from(slot)
            .ok()
            .and_then(|bit| 1u8.checked_shl(bit))
            .is_some_and(|bit| self.isolated & bit != 0)
    }

    /// RULES 12: no balance, no position, no open lot and no resting order, no overflow
    /// position and no slot in isolated margin. Tags do not count. A seat in debt holds
    /// something.
    pub fn holds_nothing(&self) -> bool {
        self.collateral == 0
            && self.overflow_count == 0
            && self.isolated == 0
            && self.spot.iter().all(|b| *b == TokenBalance::default())
            && (0..SEAT_SLOTS).all(|at| self.slot_is_empty(at))
    }

    /// RULES 12: the seat carries a list entry or a block, which only the owner leaving
    /// or the admin takes off. A pinned seat is never released automatically.
    pub fn is_pinned(&self) -> bool {
        self.maker_markets != 0 || self.taker_markets != 0 || self.blocked != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct LedgerHeader {
    /// Counts the two reserved seats too.
    pub open_seats: u32,
    /// RULES 12: the index plus one of the first free trader seat, zero when none.
    pub free_head: u32,
    /// RULES 8.6: counts, wrapping, every liquidation that raised a market's recorded
    /// shortfall, and on the next layout every reconcile of a named form that lowered one.
    /// A shortfall reconcile that spans such a liquidation applies nothing.
    pub debt_epoch: u32,
    /// RULES 8.6: the next seat a shortfall reconcile reads. Zero when no sweep is under way.
    pub reconcile_cursor: u32,
    /// RULES 8.6: `debt_epoch` when the sweep under way began.
    pub reconcile_epoch: u32,
    pub _reserved: [u8; 4],
    /// RULES 8.6: what the flat debtors among the seats the sweep has read owe. Stays at
    /// `u64::MAX` once the sum would overflow, and a sweep that ends there applies nothing.
    pub reconcile_owed: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Ledger {
    pub header: LedgerHeader,
    pub seats: [Seat; MIN_SEATS],
}

impl Ledger {
    pub fn as_mut(&mut self) -> LedgerMut<'_> {
        LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        }
    }
}

/// The ledger as the engine sees it: a header and any number of seats.
pub struct LedgerMut<'a> {
    pub header: &'a mut LedgerHeader,
    pub seats: &'a mut [Seat],
}

/// One resting order. An empty slot is all zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Order {
    pub price: u64,
    pub remaining: u64,
    pub sequence: u64,
    /// RULES 5: quote atoms still locked for a spot bid. Zero for every other order.
    pub locked: u64,
    /// RULES 4: unix seconds after which the order is removed when matching reaches
    /// it. Zero means it never expires.
    pub expiry: i64,
    pub secret: [u8; 16],
    pub seat: u32,
    pub flags: u8,
    pub _padding: [u8; 3],
}

impl Order {
    /// RULES 4: a resting order whose own expiry time has passed.
    pub fn is_expired(&self, now: i64) -> bool {
        self.expiry != 0 && now > self.expiry
    }

    /// A shared-budget order: its lots are not counted in its seat's open lots.
    pub fn is_shared(&self) -> bool {
        self.flags & ORDER_FLAG_SHARED != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BookHeader {
    pub next_order_seq: u64,
    pub next_fill_seq: u64,
    /// RULES 7: cumulative funding index `F`, signed quote atoms per lot.
    pub funding_index: i64,
    pub last_funding_time: i64,
    pub bid_count: u32,
    pub ask_count: u32,
    pub market_id: u8,
    pub _padding: [u8; 3],
    /// RULES 7: the part of a funding step below one atom per lot, in
    /// 1/`FUNDING_CARRY_SCALE` of an atom. Its magnitude stays below one atom.
    pub funding_carry: i32,
    /// RULES 7: `P`, the sum of `size * clamp(price - mark_at_fill, -c, +c)` over the
    /// counted fills since the last funding update.
    pub traded_premium: i64,
    /// RULES 7: `V`, the sum of the counted fill sizes since the last funding update.
    pub traded_size: u64,
    /// RULES 6: total long size on this market in lots, which equals total short size.
    pub open_interest: u64,
}

/// RULES 4: each side is kept sorted worst first, so the best order is the last live
/// element. Within one price the lowest sequence is nearest the end.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Book {
    pub header: BookHeader,
    pub bids: [Order; ORDERS_PER_SIDE],
    pub asks: [Order; ORDERS_PER_SIDE],
}

impl Book {
    pub fn as_market<'a>(
        &'a mut self,
        params: &'a mut MarketParams,
        price: &'a Price,
    ) -> MarketMut<'a> {
        MarketMut {
            params,
            book: &mut self.header,
            bids: &mut self.bids,
            asks: &mut self.asks,
            price,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct MarketParams {
    pub tick: u64,
    pub base_lot: u64,
    pub min_size: u64,
    pub min_notional: u64,
    /// RULES 8.5: loss the insurance seat could not cover, for the admin to resolve.
    pub uncovered_shortfall: u64,
    pub funding_interval: i64,
    /// RULES 9: a feed older than this blocks orders that add exposure and withdrawals.
    pub max_price_age: i64,
    pub _reserved: [u8; 8],
    /// RULES 6: the most total long size, in lots, that fills may build up.
    pub open_interest_cap: u64,
    /// RULES 9: seconds a settled gap keeps the market `ORACLE_SETTLING`, and so keeps
    /// collateral from leaving any seat.
    pub settle_window: i64,
    /// RULES 6: the largest position, long or short in lots, that a fill may build on
    /// one seat.
    pub position_cap: u64,
    /// RULES 3.3: the crossing band.
    pub band_bps: u16,
    pub im_bps: u16,
    pub mm_bps: u16,
    pub taker_fee_bps: u16,
    pub liq_penalty_bps: u16,
    /// RULES 7: the most funding can charge in one `FUNDING_PERIOD`, in bps of the mark.
    pub funding_cap_bps: u16,
    pub max_move_bps: u16,
    pub max_open_orders: u16,
    /// RULES 8.3: a liquidation aims this far above maintenance margin.
    pub liq_buffer_bps: u16,
    /// RULES 8.3a: the insurance seat's share of a liquidation penalty.
    pub liq_insurance_share_bps: u16,
    /// RULES 5: the insurance seat's share of every taker fee.
    pub fee_insurance_share_bps: u16,
    /// RULES 9: seconds that must pass between two published prices.
    pub min_publish_gap: u16,
    pub kind: u8,
    pub status: u8,
    pub market_id: u8,
    pub base_token: u8,
    pub quote_token: u8,
    /// RULES 9: `ORACLE_HEALTHY`, `ORACLE_DISLOCATED` or `ORACLE_SETTLING`.
    pub oracle_health: u8,
    /// RULES 3a: `ACCESS_MAKERS_LISTED` and `ACCESS_TAKERS_LISTED`. Always zero on spot.
    pub access: u8,
    /// Nonzero once maintenance margin has risen since the market was last resumed: the
    /// next layout lets it rise once per restriction (`change_leverage`), and only
    /// `resume_market` clears it.
    pub margin_risen: u8,
}

impl MarketParams {
    pub fn kind(&self) -> EngineResult<MarketKind> {
        match self.kind {
            KIND_SPOT => Ok(MarketKind::Spot),
            KIND_PERP => Ok(MarketKind::Perp),
            _ => Err(EngineError::InvalidMarketParams),
        }
    }

    /// RULES 12: the settings every market of the current layout must satisfy, spot or
    /// perp, with an id below `MARKETS`.
    pub fn check(&self) -> EngineResult<MarketKind> {
        self.checked_below(MARKETS)
    }

    /// `check` with the next layout's ids, below `MARKET_IDS`. Every entry point that runs
    /// on a stored market checks it with this, so a market of either layout passes and a
    /// market that fails is refused before anything else is read; the current layout
    /// creates no id past `MARKETS`.
    pub fn check_next_layout(&self) -> EngineResult<MarketKind> {
        self.checked_below(MARKET_IDS)
    }

    fn checked_below(&self, ids: usize) -> EngineResult<MarketKind> {
        let kind = self.kind()?;
        let margins = 0 < self.mm_bps && self.mm_bps < self.im_bps && self.im_bps <= MAX_BPS;
        let margin_gap = self.im_bps.saturating_sub(self.mm_bps);
        let after_penalty = self.mm_bps.saturating_sub(self.liq_penalty_bps);
        let costs = u32::from(self.liq_penalty_bps).saturating_add(u32::from(self.taker_fee_bps));
        let ratios = costs < u32::from(self.mm_bps)
            && 0 < self.band_bps
            && self.band_bps <= margin_gap
            && self.funding_cap_bps <= margin_gap
            && self.taker_fee_bps <= MAX_TAKER_FEE_BPS
            && self.liq_insurance_share_bps <= MAX_BPS
            && self.fee_insurance_share_bps <= MAX_BPS;
        let positive = self.tick > 0
            && self.base_lot > 0
            && self.min_size > 0
            && self.funding_interval > 0
            && self.min_publish_gap > 0
            && (1..=MAX_OPEN_INTEREST_CAP).contains(&self.open_interest_cap)
            && (1..=MAX_OPEN_INTEREST_CAP).contains(&self.position_cap)
            && self.max_price_age > 0;
        let layout = self.status <= STATUS_REDUCE_ONLY
            && self.oracle_health <= ORACLE_SETTLING
            && self.access & !(ACCESS_MAKERS_LISTED | ACCESS_TAKERS_LISTED) == 0
            && self.settle_window >= 0
            && usize::from(self.market_id) < ids
            && usize::from(self.max_open_orders) <= MAX_OPEN_ORDERS;
        let by_kind = match kind {
            MarketKind::Spot => {
                self.max_move_bps < after_penalty
                    && usize::from(self.base_token) < SPOT_TOKENS
                    && usize::from(self.quote_token) < SPOT_TOKENS
                    && self.base_token != self.quote_token
                    && self.access == 0
            }
            MarketKind::Perp => self.funding_fits(after_penalty),
        };
        if margins && ratios && positive && layout && by_kind {
            Ok(kind)
        } else {
            Err(EngineError::InvalidMarketParams)
        }
    }

    /// Whether the margins may move from what the market holds to `im_bps` and `mm_bps`
    /// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 5.3): only while the
    /// market is reduce-only or paused, so no order opens at a ratio that is about to
    /// change, and maintenance rises by `MAX_MM_RISE_BPS` at most and only once until the
    /// market is resumed, so the seats one restriction makes liquidatable are bounded
    /// however many updates it holds. A fall is not limited. A change that raises the
    /// maximum leverage, a lower `im_bps`, never raises maintenance in the same update: a
    /// liquidation reads maintenance alone, so raising the maximum makes no position
    /// liquidatable that was not.
    pub fn check_leverage_change(&self, im_bps: u16, mm_bps: u16) -> EngineResult<()> {
        let changed = im_bps != self.im_bps || mm_bps != self.mm_bps;
        let restricted = self.status == STATUS_REDUCE_ONLY || self.status == STATUS_PAUSED;
        let rises = mm_bps > self.mm_bps;
        let rise_fits = !rises
            || (self.margin_risen == 0 && mm_bps <= self.mm_bps.saturating_add(MAX_MM_RISE_BPS));
        let raises_leverage = im_bps < self.im_bps;
        if !changed || (restricted && rise_fits && !(raises_leverage && rises)) {
            Ok(())
        } else {
            Err(EngineError::LeverageChangeUnsafe)
        }
    }

    /// `check_leverage_change`, and a rise of maintenance is recorded so the restriction
    /// takes no second one.
    pub fn change_leverage(&mut self, im_bps: u16, mm_bps: u16) -> EngineResult<()> {
        self.check_leverage_change(im_bps, mm_bps)?;
        if mm_bps > self.mm_bps {
            self.margin_risen = 1;
        }
        Ok(())
    }

    /// RULES 12, perps: the interval is at most one period, funding at a nonzero cap
    /// costs a taker fee, and one price update plus one interval at the cap leave a seat
    /// that was at maintenance with more than the penalty, both measured at the moved
    /// mark. A short is the worse side: a rise of `m` costs it `m` of the old notional
    /// while its penalty and funding grow by `1 + m`. So with `f = funding_cap_bps *
    /// funding_interval`, `f * (10000 + m) + m * period * (10000 + penalty) < (mm -
    /// penalty) * period * 10000`.
    fn funding_fits(&self, after_penalty: u16) -> bool {
        let interval_fits = 0 < self.funding_interval && self.funding_interval <= FUNDING_PERIOD;
        let paid_for = self.funding_cap_bps == 0 || self.taker_fee_bps > 0;
        let bps = u128::from(MAX_BPS);
        let interval = u128::from(self.funding_interval.unsigned_abs());
        let period = u128::from(FUNDING_PERIOD.unsigned_abs());
        let moved = u128::from(self.max_move_bps);
        let funding = u128::from(self.funding_cap_bps).saturating_mul(interval);
        let penalty = u128::from(self.liq_penalty_bps);
        let worst = funding
            .saturating_mul(bps.saturating_add(moved))
            .saturating_add(
                moved
                    .saturating_mul(period)
                    .saturating_mul(bps.saturating_add(penalty)),
            );
        let room = u128::from(after_penalty)
            .saturating_mul(period)
            .saturating_mul(bps);
        interval_fits && paid_for && worst < room
    }
}

/// RULES 9: the mark price, when it was published and the rollup time it was
/// accepted, unix seconds.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Price {
    pub price: u64,
    pub publish_time: i64,
    pub accepted_at: i64,
}

/// RULES 9: the newest observation the price source gave, whether or not the mark
/// followed it. `target` is `raw_price` in quote atoms per lot and `observed_at` the
/// rollup time it was read. `publish_time` only ever rises.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SourceRecord {
    pub raw_price: i64,
    pub _reserved: [u8; 8],
    pub publish_time: i64,
    pub target: u64,
    pub observed_at: i64,
}

/// RULES 9: the one source a market reads and how its numbers become quote atoms per
/// lot. Set when the market is created; `account`, `feed` and `expo` change only
/// while the market is paused.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SourceBinding {
    pub account: [u8; 32],
    pub feed: u32,
    pub _reserved: [u8; 28],
    pub expo: i32,
    pub _reserved_after_expo: [u8; 2],
    pub base_decimals: u8,
    pub quote_decimals: u8,
}

/// RULES 9: the last incident. It is kept after the market is healthy again; the
/// market's `oracle_health` says whether it is still open.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Incident {
    /// When the source was first seen beyond the move limit.
    pub since: i64,
    /// While `ORACLE_SETTLING`, the end of the settlement window. A dislocation opened
    /// while settling keeps it, so the window cannot end early; one opened while healthy
    /// has 0.
    pub settle_until: i64,
    /// How far the source was from the mark, in bps of the mark, rounded down.
    pub gap_bps: u16,
    /// `INCIDENT_MOVE_BEYOND_LIMIT` or `INCIDENT_SETTLED_GAP`.
    pub reason: u8,
    pub _padding: [u8; 5],
}

/// RULES 9: one market's price feed: the mark every decision uses, what the source
/// last said, which source that is, and the last incident.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct PriceFeed {
    pub price: Price,
    pub source: SourceRecord,
    pub binding: SourceBinding,
    pub incident: Incident,
}

/// One market as the engine sees it: settings, book header, both sides, mark price.
pub struct MarketMut<'a> {
    pub params: &'a mut MarketParams,
    pub book: &'a mut BookHeader,
    pub bids: &'a mut [Order],
    pub asks: &'a mut [Order],
    pub price: &'a Price,
}

impl MarketMut<'_> {
    pub(crate) fn checked_kind(&self) -> EngineResult<MarketKind> {
        let kind = self.params.check_next_layout()?;
        if self.book.market_id == self.params.market_id {
            Ok(kind)
        } else {
            Err(EngineError::MarketMismatch)
        }
    }

    pub(crate) fn live(&self, side: Side) -> EngineResult<&[Order]> {
        let (orders, count) = match side {
            Side::Bid => (&*self.bids, self.book.bid_count),
            Side::Ask => (&*self.asks, self.book.ask_count),
        };
        usize::try_from(count)
            .ok()
            .and_then(|len| orders.get(..len))
            .ok_or(EngineError::InvariantBroken)
    }

    pub(crate) fn capacity(&self, side: Side) -> usize {
        match side {
            Side::Bid => self.bids.len(),
            Side::Ask => self.asks.len(),
        }
    }

    pub(crate) fn side_mut(&mut self, side: Side) -> (&mut [Order], &mut u32) {
        match side {
            Side::Bid => (&mut *self.bids, &mut self.book.bid_count),
            Side::Ask => (&mut *self.asks, &mut self.book.ask_count),
        }
    }

    pub fn best_bid(&self) -> Option<u64> {
        self.live(Side::Bid).ok()?.last().map(|order| order.price)
    }

    pub fn best_ask(&self) -> Option<u64> {
        self.live(Side::Ask).ok()?.last().map(|order| order.price)
    }
}

/// RULES 3a: one perp market's book as `set_seat_access` cancels from it, the header
/// and both sides. It needs no settings and no price, so a caller names the book alone.
pub struct PerpBook<'a> {
    pub book: &'a mut BookHeader,
    pub bids: &'a mut [Order],
    pub asks: &'a mut [Order],
}

/// A trader acting on a seat: the seat index and the key that claims to own it.
/// RULES 13.3: every call made for a trader checks the claim against the seat.
#[derive(Clone, Copy, Debug)]
pub struct Trader<'a> {
    pub seat: u32,
    pub owner: &'a [u8; 32],
}

const _: () = assert!(size_of::<TokenBalance>() == 16);
const _: () = assert!(size_of::<PerpSlot>() == 40);
const _: () = assert!(size_of::<Seat>() == 304);
const _: () = assert!(size_of::<LedgerHeader>() == 32);
const _: () = assert!(size_of::<Ledger>() == 32 + MIN_SEATS * 304);
const _: () = assert!(size_of::<Order>() == 64);
const _: () = assert!(size_of::<BookHeader>() == 72);
const _: () = assert!(size_of::<Book>() == 72 + 2 * ORDERS_PER_SIDE * 64);
const _: () = assert!(size_of::<MarketParams>() == 120);
const _: () = assert!(offset_of!(Seat, maker_markets) == 112);
const _: () = assert!(offset_of!(Seat, generation_ext) == 113);
const _: () = assert!(offset_of!(Seat, taker_markets) == 120);
const _: () = assert!(offset_of!(Seat, generation_ext_top) == 121);
const _: () = assert!(offset_of!(Seat, overflow_count) == 122);
const _: () = assert!(offset_of!(Seat, isolated) == 123);
const _: () = assert!(offset_of!(Seat, seat_epoch) == 124);
const _: () = assert!(offset_of!(Seat, perp) == 128);
const _: () = assert!(offset_of!(Seat, slot_markets) == 288);
const _: () = assert!(offset_of!(Seat, slot_orders) == 292);
const _: () = assert!(offset_of!(Seat, status) == 296);
const _: () = assert!(offset_of!(Seat, blocked) == 297);
const _: () = assert!(offset_of!(Seat, generation_low) == 298);
const _: () = assert!(offset_of!(Seat, next_free) == 300);
const _: () = assert!(offset_of!(Seat, generation_high) == 302);
const _: () = assert!(offset_of!(MarketParams, max_price_age) == 48);
const _: () = assert!(offset_of!(MarketParams, _reserved) == 56);
const _: () = assert!(offset_of!(MarketParams, open_interest_cap) == 64);
const _: () = assert!(offset_of!(MarketParams, oracle_health) == 117);
const _: () = assert!(offset_of!(MarketParams, access) == 118);
const _: () = assert!(offset_of!(MarketParams, margin_risen) == 119);
const _: () = assert!(size_of::<Price>() == 24);
const _: () = assert!(size_of::<SourceRecord>() == 40);
const _: () = assert!(size_of::<SourceBinding>() == 72);
const _: () = assert!(offset_of!(SourceRecord, publish_time) == 16);
const _: () = assert!(offset_of!(SourceRecord, target) == 24);
const _: () = assert!(offset_of!(SourceRecord, observed_at) == 32);
const _: () = assert!(offset_of!(SourceBinding, feed) == 32);
const _: () = assert!(offset_of!(SourceBinding, expo) == 64);
const _: () = assert!(offset_of!(SourceBinding, base_decimals) == 70);
const _: () = assert!(offset_of!(SourceBinding, quote_decimals) == 71);
const _: () = assert!(size_of::<Incident>() == 24);
const _: () = assert!(size_of::<PriceFeed>() == 160);
const _: () = assert!(align_of::<PriceFeed>() == 8);
const _: () = assert!(align_of::<Seat>() == 8);
const _: () = assert!(align_of::<Ledger>() == 8);
const _: () = assert!(align_of::<Order>() == 8);
const _: () = assert!(align_of::<Book>() == 8);
const _: () = assert!(align_of::<MarketParams>() == 8);
const _: () = assert!(align_of::<Price>() == 8);
