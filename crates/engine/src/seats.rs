use bytemuck::Zeroable;

use crate::book::{release_seat_orders, remove_seat_orders, SeatRelease};
use crate::error::{EngineError, EngineResult};
use crate::isolated::cover_buckets;
use crate::journal::{commit_seat, commit_wide};
use crate::loss::{set_principal, set_wait_bits, Hold};
use crate::margin::{
    meets_initial_margin_to_withdraw, require_withdrawal_prices, settle_positions, MarketRisk, Risk,
};
use crate::math::{count, credit_signed, credit_token, debit, increment, index, signed, sub};
use crate::overflow::{exit_slots_of, release_listing, wide_of, OverflowStore, Wide};
use crate::state::{
    listed_on, LedgerMut, MarketParams, Order, PerpBook, Seat, Side, Trader, ACCESS_MAKERS_LISTED,
    ACCESS_TAKERS_LISTED, FEE_SEAT, INSURANCE_SEAT, KIND_PERP, MARKETS, MAX_FREE_LINK,
    ORACLE_HEALTHY, RESERVED_SEATS, SEAT_OPEN, SEAT_SLOTS, STATUS_ACTIVE,
};

/// Which pool of a seat a deposit or withdrawal moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asset {
    /// RULES 6: cross-margin collateral for perpetuals.
    Collateral,
    /// RULES 5: one of the spot token balances, by token index.
    Spot(u8),
}

/// What the caller supplies besides the accounts: the time, the exchange pause flag,
/// the USDC guard, the step limit and every market's risk data. The engine never reads
/// a clock.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    /// Unix seconds.
    pub now: i64,
    pub exchange_paused: bool,
    /// RULES 9a: the USDC guard passes. While it does not, every perp takes
    /// reduce-only orders only.
    pub quote_ok: bool,
    /// RULES 4: `MAX_STEPS` for one `place_order`.
    pub max_steps: u32,
    /// Indexed by market id.
    pub markets: &'a [MarketRisk],
    pub hash: Sha256,
}

/// SHA-256 over one byte string, supplied by the caller (RULES 10).
pub type Sha256 = fn(&[u8]) -> [u8; 32];

/// The seat at `seat`, refused when there is no such seat or it is not open.
#[inline(always)]
pub(crate) fn seat_if_open(seats: &[Seat], seat: u32) -> EngineResult<&Seat> {
    let stored = seats.get(index(seat)?).ok_or(EngineError::SeatOutOfRange)?;
    if stored.is_open() {
        Ok(stored)
    } else {
        Err(EngineError::SeatNotOpen)
    }
}

/// The seat at `seat`, for writing, refused like `seat_if_open`.
#[inline(always)]
pub(crate) fn seat_if_open_mut(seats: &mut [Seat], seat: u32) -> EngineResult<&mut Seat> {
    let stored = seats
        .get_mut(index(seat)?)
        .ok_or(EngineError::SeatOutOfRange)?;
    if stored.is_open() {
        Ok(stored)
    } else {
        Err(EngineError::SeatNotOpen)
    }
}

/// RULES 13.3: only a seat's owner can trade, cancel, withdraw or close it.
pub(crate) fn owned_seat<'s>(seats: &'s [Seat], trader: Trader<'_>) -> EngineResult<&'s Seat> {
    let seat = seat_if_open(seats, trader.seat)?;
    if seat.owner != *trader.owner {
        return Err(EngineError::NotSeatOwner);
    }
    Ok(seat)
}

pub(crate) fn owned_seat_mut<'s>(
    seats: &'s mut [Seat],
    trader: Trader<'_>,
) -> EngineResult<&'s mut Seat> {
    owned_seat(seats, trader)?;
    seats
        .get_mut(index(trader.seat)?)
        .ok_or(EngineError::SeatOutOfRange)
}

fn occupy(ledger: &mut LedgerMut<'_>, seat_index: usize, owner: &[u8; 32]) -> EngineResult<u32> {
    let reported = count(seat_index)?;
    let open_seats = ledger
        .header
        .open_seats
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let seat = ledger
        .seats
        .get_mut(seat_index)
        .ok_or(EngineError::SeatOutOfRange)?;
    if seat.is_open() {
        return Err(EngineError::SeatAlreadyOpen);
    }
    let version = increment(seat.version)?;
    let kept = *seat;
    *seat = Seat::zeroed();
    seat.owner = *owner;
    seat.status = SEAT_OPEN;
    seat.version = version;
    seat.carry_identity(&kept);
    ledger.header.open_seats = open_seats;
    Ok(reported)
}

/// RULES 12: gives `owner` the seat at the head of the free list, which is the seat
/// freed last, or a seat that was never taken. A table with no free seat rejects with
/// `SeatTableFull`; nothing is evicted. The engine does not look for another seat of
/// the same owner: that one view holds one seat is the caller's rule. A head or link
/// that names a reserved, open or out-of-range seat fails closed with `InvariantBroken`.
pub fn take_seat(ledger: &mut LedgerMut<'_>, owner: &[u8; 32]) -> EngineResult<u32> {
    let popped = ledger
        .header
        .free_head
        .checked_sub(1)
        .ok_or(EngineError::SeatTableFull)?;
    let at = index(popped)?;
    let seat_count = ledger.seats.len();
    let head = ledger.seats.get(at).ok_or(EngineError::InvariantBroken)?;
    let link_in_range = usize::from(head.next_free) <= seat_count;
    if at < RESERVED_SEATS || head.is_open() || !link_in_range {
        return Err(EngineError::InvariantBroken);
    }
    let next = u32::from(head.next_free);
    let taken = occupy(ledger, at, owner)?;
    ledger.header.free_head = next;
    Ok(taken)
}

/// A free list link as a seat stores it. A link beyond `MAX_FREE_LINK` is a table the
/// seat format cannot list.
fn link(value: u32) -> EngineResult<u16> {
    u16::try_from(value)
        .ok()
        .filter(|stored| u32::from(*stored) <= MAX_FREE_LINK)
        .ok_or(EngineError::InvariantBroken)
}

/// RULES 12: puts a seat that holds nothing back on the free list. Version, list link,
/// seat epoch and position generations are the only bytes left in it.
fn release_seat(ledger: &mut LedgerMut<'_>, seat_index: usize) -> EngineResult<()> {
    if seat_index < RESERVED_SEATS {
        return Err(EngineError::ReservedSeat);
    }
    let open_seats = ledger
        .header
        .open_seats
        .checked_sub(1)
        .ok_or(EngineError::InvariantBroken)?;
    let head = ledger.header.free_head;
    let listed = count(seat_index)?
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let seat = ledger
        .seats
        .get_mut(seat_index)
        .ok_or(EngineError::SeatOutOfRange)?;
    if !seat.is_open() {
        return Err(EngineError::SeatNotOpen);
    }
    if !seat.holds_nothing() {
        return Err(EngineError::SeatNotEmpty);
    }
    let version = increment(seat.version)?;
    let next_free = link(head)?;
    let kept = *seat;
    *seat = Seat::zeroed();
    seat.version = version;
    seat.next_free = next_free;
    seat.carry_identity(&kept);
    ledger.header.free_head = listed;
    ledger.header.open_seats = open_seats;
    Ok(())
}

/// RULES 12: releases the seat when it holds nothing and is not pinned, and says
/// whether it did. A debtor, a seat with a list entry or a block, a reserved seat and a
/// seat that is not open stay as they are.
pub fn release_if_empty(ledger: &mut LedgerMut<'_>, seat: u32) -> bool {
    let Ok(at) = index(seat) else {
        return false;
    };
    let releasable = at >= RESERVED_SEATS
        && ledger.seats.get(at).is_some_and(|stored| {
            stored.is_open() && stored.holds_nothing() && !stored.is_pinned()
        });
    releasable && release_seat(ledger, at).is_ok()
}

/// `release_if_empty` on the next layout, where an inline slot may still list an exit:
/// `listing` is, for each inline slot of the seat, whether its list holds one
/// (`exit_slots_of`), or `None` when the call cannot see the lists. A seat that lists an
/// exit, or whose lists are not seen, is kept, so no record outlives its seat's owner.
pub fn release_if_empty_listing(
    ledger: &mut LedgerMut<'_>,
    seat: u32,
    listing: Option<&[bool; SEAT_SLOTS]>,
) -> bool {
    listing.is_some_and(|listed| !listed.contains(&true)) && release_if_empty(ledger, seat)
}

/// `close_seat` on the next layout: a seat whose inline slots still list an exit
/// (`listing`, as `exit_slots_of` reads it) is `SeatNotEmpty` until the exit is cancelled
/// or reaped.
pub fn close_seat_listing(
    ledger: &mut LedgerMut<'_>,
    trader: Trader<'_>,
    listing: &[bool; SEAT_SLOTS],
) -> EngineResult<()> {
    owned_seat(ledger.seats, trader)?;
    if listing.contains(&true) {
        return Err(EngineError::SeatNotEmpty);
    }
    close_seat(ledger, trader)
}

/// `close_seat_listing` once the pool is on, the seat's lists read from the sidecar's
/// `rows`: the seat given back has its principal and its wait bits set to zero, so its
/// next owner starts from nothing (`docs/next-layout/08-loss-bounds.md`, 4.1 and 4.2).
pub fn close_seat_pooled(
    ledger: &mut LedgerMut<'_>,
    trader: Trader<'_>,
    rows: &mut [u8],
) -> EngineResult<()> {
    close_seat_listing(ledger, trader, &exit_slots_of(rows, trader.seat)?)?;
    give_back_row(rows, trader.seat)
}

/// The sidecar row of a seat given back: its principal and wait bits set to zero.
fn give_back_row(rows: &mut [u8], seat: u32) -> EngineResult<()> {
    set_principal(rows, seat, 0)?;
    set_wait_bits(rows, seat, 0)
}

/// RULES 12: `release_if_empty` for each seat of `start..start + count` that exists.
/// Blind: it reports nothing, so a caller learns nothing about which seats it released,
/// and a seat that does not qualify is passed over without a trace.
pub fn release_empty_seats(ledger: &mut LedgerMut<'_>, start: u32, count: u16) {
    for seat in seats_in_range(ledger.seats.len(), start, count) {
        release_if_empty(ledger, seat);
    }
}

/// `release_empty_seats` on the next layout: each seat that `keep`, given its index and
/// its bytes, does not keep goes through `release_if_empty_listing`. Once the pool is on,
/// `rows` holds the sidecar's rows: a seat whose row's flags keep it, or whose lists hold
/// an exit or a placeholder, stays (`release_listing`), and each seat given back has its
/// principal and wait bits set to zero (`docs/next-layout/08-loss-bounds.md`, 4.1 and
/// 4.2). Before, every seat's lists are empty. Blind, as `release_empty_seats` is.
pub fn release_empty_seats_listing(
    ledger: &mut LedgerMut<'_>,
    start: u32,
    count: u16,
    mut rows: Option<&mut [u8]>,
    mut keep: impl FnMut(u32, &Seat) -> bool,
) -> EngineResult<()> {
    for seat in seats_in_range(ledger.seats.len(), start, count) {
        let kept = index(seat)
            .ok()
            .and_then(|at| ledger.seats.get(at))
            .is_none_or(|stored| keep(seat, stored));
        if kept {
            continue;
        }
        let listing = match rows.as_deref() {
            Some(rows) => release_listing(rows, seat).ok().flatten(),
            None => Some([false; SEAT_SLOTS]),
        };
        if release_if_empty_listing(ledger, seat, listing.as_ref()) {
            if let Some(rows) = rows.as_deref_mut() {
                give_back_row(rows, seat)?;
            }
        }
    }
    Ok(())
}

/// RULES 12: puts the never-used seats `from..to` on the free list, `to - 1` first, so
/// that `from` is the next seat taken. They must be closed trader seats of the ledger.
pub fn push_new_seats(ledger: &mut LedgerMut<'_>, from: u32, to: u32) -> EngineResult<()> {
    let (from, to) = (index(from)?, index(to)?);
    let all_closed = ledger
        .seats
        .get(from..to)
        .is_some_and(|new| new.iter().all(|seat| !seat.is_open()));
    if from < RESERVED_SEATS || !all_closed {
        return Err(EngineError::InvariantBroken);
    }
    for at in (from..to).rev() {
        let head = ledger.header.free_head;
        let listed = count(at)?.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let seat = ledger
            .seats
            .get_mut(at)
            .ok_or(EngineError::InvariantBroken)?;
        seat.next_free = link(head)?;
        ledger.header.free_head = listed;
    }
    Ok(())
}

/// Opens the fee seat or the insurance seat. They are ordinary seats at fixed indices.
pub fn open_reserved_seat(
    ledger: &mut LedgerMut<'_>,
    seat: u32,
    owner: &[u8; 32],
) -> EngineResult<u32> {
    let seat_index = index(seat)?;
    if seat_index >= RESERVED_SEATS {
        return Err(EngineError::NotReservedSeat);
    }
    occupy(ledger, seat_index, owner)
}

/// Closes a seat that holds nothing: no balance, no position, no open order. The
/// owner leaving closes a pinned seat too; the seat goes back on the free list.
pub fn close_seat(ledger: &mut LedgerMut<'_>, trader: Trader<'_>) -> EngineResult<()> {
    let at = index(trader.seat)?;
    if at < RESERVED_SEATS {
        return Err(EngineError::ReservedSeat);
    }
    owned_seat(ledger.seats, trader)?;
    release_seat(ledger, at)
}

/// RULES 11: credits a seat. The caller moves the tokens in the same instruction.
/// Anyone may deposit into any open seat.
pub fn deposit(
    ledger: &mut LedgerMut<'_>,
    seat: u32,
    asset: Asset,
    amount: u64,
) -> EngineResult<()> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    let stored = seat_if_open_mut(ledger.seats, seat)?;
    let mut working = *stored;
    match asset {
        Asset::Collateral => credit_signed(&mut working.collateral, i128::from(amount))?,
        Asset::Spot(token) => credit_token(working.token_mut(token)?, u128::from(amount))?,
    }
    commit_seat(stored, working)
}

/// RULES 12a: no trader instruction acts for the fee seat or the insurance seat. No view
/// holds their index, and every entry point that takes a seat refuses it here; their
/// owner bytes play no part.
pub(crate) fn refuse_reserved_seat(seat: u32) -> EngineResult<()> {
    if index(seat)? < RESERVED_SEATS {
        Err(EngineError::ReservedSeat)
    } else {
        Ok(())
    }
}

pub(crate) fn open_seat_at<'s>(
    ledger: &'s mut LedgerMut<'_>,
    seat: u32,
) -> EngineResult<&'s mut Seat> {
    seat_if_open_mut(ledger.seats, seat)
}

fn debit_fee_seat(working: &mut Seat, asset: Asset, amount: u64) -> EngineResult<()> {
    match asset {
        Asset::Collateral => {
            if i128::from(working.collateral) < i128::from(amount) {
                return Err(EngineError::InsufficientCollateral);
            }
            credit_signed(&mut working.collateral, sub(0, i128::from(amount))?)
        }
        Asset::Spot(token) => debit(
            &mut working.token_mut(token)?.available,
            u128::from(amount),
            EngineError::InsufficientBalance,
        ),
    }
}

/// RULES 12a: the admin moves collected perp fees, which are collateral, from the fee
/// seat to the insurance seat. Nothing leaves custody.
pub fn move_fees_to_insurance(ledger: &mut LedgerMut<'_>, amount: u64) -> EngineResult<()> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    let mut fees = *open_seat_at(ledger, FEE_SEAT)?;
    let mut insurance = *open_seat_at(ledger, INSURANCE_SEAT)?;
    debit_fee_seat(&mut fees, Asset::Collateral, amount)?;
    credit_signed(&mut insurance.collateral, i128::from(amount))?;
    let fee_version = increment(fees.version)?;
    let insurance_version = increment(insurance.version)?;
    fees.version = fee_version;
    insurance.version = insurance_version;
    *open_seat_at(ledger, FEE_SEAT)? = fees;
    *open_seat_at(ledger, INSURANCE_SEAT)? = insurance;
    Ok(())
}

/// RULES 12a: the admin takes collected fees out. This debits the fee seat; the caller
/// pays the same amount out of custody in the same instruction (RULES 11). RULES 6:
/// collateral is refused while any market in `markets`, which must be every perp
/// market, has a recorded uncovered shortfall, and RULES 9 while any of them is not
/// healthy.
pub fn collect_fees(
    ledger: &mut LedgerMut<'_>,
    markets: &[MarketParams],
    asset: Asset,
    amount: u64,
) -> EngineResult<()> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    let shortfall_recorded = markets.iter().any(|m| m.uncovered_shortfall > 0);
    if asset == Asset::Collateral && shortfall_recorded {
        return Err(EngineError::ShortfallOutstanding);
    }
    let incident_open = markets
        .iter()
        .any(|m| m.kind == KIND_PERP && m.oracle_health != ORACLE_HEALTHY);
    if asset == Asset::Collateral && incident_open {
        return Err(EngineError::OracleIncident);
    }
    let stored = open_seat_at(ledger, FEE_SEAT)?;
    let mut working = *stored;
    debit_fee_seat(&mut working, asset, amount)?;
    commit_seat(stored, working)
}

/// Moves as much of `payer`'s positive collateral as `owed` asks into `debtor`, both
/// copies, and returns the amount.
fn pay_debt(payer: &mut Seat, debtor: &mut Seat, owed: u64) -> EngineResult<u64> {
    let paid = owed.min(u64::try_from(payer.collateral).unwrap_or(0));
    if paid > 0 {
        credit_signed(&mut payer.collateral, sub(0, i128::from(paid))?)?;
        credit_signed(&mut debtor.collateral, i128::from(paid))?;
    }
    Ok(paid)
}

/// The seat indices a range call walks: `start` up to `count` further seats, never
/// past the last seat of the ledger. A range that starts beyond it is empty.
pub(crate) fn seats_in_range(seat_count: usize, start: u32, count: u16) -> core::ops::Range<u32> {
    let table_end = u32::try_from(seat_count).unwrap_or(u32::MAX);
    let end = start.saturating_add(u32::from(count)).min(table_end);
    start..end
}

/// RULES 8.6: `cover_shortfall` for each seat in `start..start + count` that exists,
/// in order, and the sum of what was paid. A seat that does not qualify adds nothing,
/// so the sweep of a whole table is the same calls in ranges a transaction can afford.
/// With the pool, `overflow`, each seat is read as `cover_shortfall` reads it with the
/// pool.
pub fn cover_shortfall_range(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    mut overflow: Option<&mut OverflowStore<'_>>,
    start: u32,
    count: u16,
) -> EngineResult<u64> {
    let mut total = 0u64;
    for seat in seats_in_range(ledger.seats.len(), start, count) {
        let paid = cover_shortfall(ledger, params, overflow.as_deref_mut(), seat)?;
        total = total.checked_add(paid).ok_or(EngineError::MathOverflow)?;
    }
    Ok(total)
}

/// RULES 8.6: anyone may call this for a seat with no cross position on any market and
/// negative collateral, or with an isolated slot that is flat and whose bucket is below
/// zero. The insurance seat pays what it can, then the fee seat, never more than the
/// market has recorded, and the market's recorded amount falls by the same; a bucket's
/// debt is paid into the bucket (`isolated::cover_buckets`), whatever market recorded
/// it, and needs the pool, which holds the buckets. Returns what was paid. A seat that
/// does not qualify is not an error: nothing changes and zero is returned, so the call
/// reveals nothing about the seat. A seat that holds an overflow position or an isolated
/// slot is not read without the pool, so it does not qualify without `overflow`; with the
/// pool it is read whole, and one that holds a cross position on an overflow market is
/// not flat and its collateral is not covered.
pub fn cover_shortfall(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    overflow: Option<&mut OverflowStore<'_>>,
    seat: u32,
) -> EngineResult<u64> {
    params.check_next_layout()?;
    let cross = cover_collateral(ledger, params, overflow.as_deref(), seat)?;
    let buckets = match overflow {
        Some(store) => cover_buckets(ledger, params, store, seat)?,
        None => 0,
    };
    cross.checked_add(buckets).ok_or(EngineError::MathOverflow)
}

/// The cross form of `cover_shortfall`: a cross-flat seat's negative collateral.
fn cover_collateral(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    overflow: Option<&OverflowStore<'_>>,
    seat: u32,
) -> EngineResult<u64> {
    let Some(debtor) = usize::try_from(seat).ok().and_then(|i| ledger.seats.get(i)) else {
        return Ok(0);
    };
    let flat = match overflow {
        None if debtor.overflow_count != 0 || debtor.isolated != 0 => false,
        store => wide_of(seat, debtor, store)?.is_flat(),
    };
    let reserved = seat == INSURANCE_SEAT || seat == FEE_SEAT;
    if !debtor.is_open() || !flat || debtor.collateral >= 0 || reserved {
        return Ok(0);
    }
    let mut debtor = *debtor;
    let mut insurance = *open_seat_at(ledger, INSURANCE_SEAT)?;
    let mut fees = *open_seat_at(ledger, FEE_SEAT)?;
    let owed = debtor
        .collateral
        .unsigned_abs()
        .min(params.uncovered_shortfall);
    let from_insurance = pay_debt(&mut insurance, &mut debtor, owed)?;
    let left = owed
        .checked_sub(from_insurance)
        .ok_or(EngineError::InvariantBroken)?;
    let from_fees = pay_debt(&mut fees, &mut debtor, left)?;
    let paid = from_insurance
        .checked_add(from_fees)
        .ok_or(EngineError::InvariantBroken)?;
    if paid == 0 {
        return Ok(0);
    }
    let recorded = params
        .uncovered_shortfall
        .checked_sub(paid)
        .ok_or(EngineError::InvariantBroken)?;
    commit_seat(open_seat_at(ledger, INSURANCE_SEAT)?, insurance)?;
    commit_seat(open_seat_at(ledger, FEE_SEAT)?, fees)?;
    commit_seat(open_seat_at(ledger, seat)?, debtor)?;
    params.uncovered_shortfall = recorded;
    Ok(paid)
}

/// RULES 8.6: anyone may call this. A debtor that repays by deposit no longer owes what
/// the markets still record. This lowers the records, market 0 first, until together
/// they equal what seats with no position on any market still owe, and returns the
/// amount removed. It never raises a record.
///
/// The table is read `count` seats a call, from where the last call stopped, so a
/// table too large for one transaction is swept over several. The header holds the
/// sweep: the next seat to read, the `debt_epoch` it started at and what the flat
/// debtors read so far owe. A call only moves the cursor forward, so no call restarts
/// or rewinds a sweep. The call that reads the last seat applies the sweep, if
/// `debt_epoch` has not moved since it started, and then clears it; before that a call
/// changes no record and returns 0.
///
/// Why a sweep never lowers a record below what flat seats truly owe, though the sum
/// is taken over several transactions. It is short only if debt moved to a seat the
/// sweep had already read. A debtor that repays by deposit, or that `cover_shortfall`
/// pays, leaves a read seat over-counted, which lowers the records less, and an unread
/// seat is read at its new value; `cover_shortfall` lowers the record by the debt it
/// removed. A seat released or taken holds no debt. The one event that puts debt on a
/// read seat is a liquidation that leaves it in debt, and that raises a record, which
/// bumps `debt_epoch`, so the sweep it falls in applies nothing.
///
/// The sum of debts is held in a `u64`. If it would overflow it stays at `u64::MAX`
/// for the rest of the sweep, and a sweep that ends there applies nothing: a sum that
/// saturated would be less than what the seats truly owe, and lowering the records to
/// it could take them below that.
pub fn reconcile_shortfall(
    ledger: &mut LedgerMut<'_>,
    markets: &mut [MarketParams],
    count: u16,
) -> EngineResult<u64> {
    reconcile_in(ledger, markets, None, count)
}

/// `reconcile_shortfall` on the next layout, whose calls may name only some of the perp
/// markets (a range of ids). With the pool, a seat counts as flat only when no overflow
/// position holds a position either.
///
/// The sweep is shared by every caller and every range, and the call that reads the last
/// seat applies it to its own markets alone. A call in which no market records a
/// shortfall could lower nothing, but it would still move the sweep, and by finishing it
/// take from another range the completion that range was reading toward, so a record of a
/// debt since repaid would stay. Such a call is `NoShortfallRecorded` and changes nothing.
/// The form that names every perp market is refused the same way: with no record there is
/// nothing to lower, and a sweep left in the middle of the table waits until a record
/// exists again.
///
/// A call that lowers a record moves `debt_epoch`, as a liquidation that raises one does.
/// A surplus the custody meter's scan found (`scan_shortfall`) is then no longer the
/// apply's to take, so the same surplus never comes off the records twice.
pub fn reconcile_shortfall_named(
    ledger: &mut LedgerMut<'_>,
    markets: &mut [MarketParams],
    overflow: Option<&OverflowStore<'_>>,
    count: u16,
) -> EngineResult<u64> {
    if markets.iter().all(|market| market.uncovered_shortfall == 0) {
        return Err(EngineError::NoShortfallRecorded);
    }
    let removed = reconcile_in(ledger, markets, overflow, count)?;
    if removed > 0 {
        ledger.header.debt_epoch = ledger.header.debt_epoch.wrapping_add(1);
    }
    Ok(removed)
}

fn reconcile_in(
    ledger: &mut LedgerMut<'_>,
    markets: &mut [MarketParams],
    overflow: Option<&OverflowStore<'_>>,
    count: u16,
) -> EngineResult<u64> {
    if count == 0 {
        return Err(EngineError::ZeroAmount);
    }
    let Swept::Owed(owed) = sweep_seats(ledger, overflow, count)? else {
        return Ok(0);
    };
    let recorded = markets
        .iter()
        .map(|market| u128::from(market.uncovered_shortfall))
        .fold(0u128, u128::saturating_add);
    let surplus = recorded.saturating_sub(u128::from(owed));
    let mut to_remove = u64::try_from(surplus).unwrap_or(u64::MAX);
    let mut removed = 0u64;
    for market in markets.iter_mut() {
        let cut = market.uncovered_shortfall.min(to_remove);
        market.uncovered_shortfall = market.uncovered_shortfall.saturating_sub(cut);
        to_remove = to_remove.saturating_sub(cut);
        removed = removed.saturating_add(cut);
    }
    Ok(removed)
}

/// Where a sweep of the seat table stands after one call reads its seats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Swept {
    /// The call did not read the last seat.
    Reading,
    /// The call read the last seat, but a debt was recorded since the sweep began or the
    /// sum overflowed, so the sweep says nothing.
    Discarded,
    /// The call read the last seat: what every seat with no position on any market owes.
    Owed(u64),
}

/// RULES 8.6: the seat reading every shortfall sweep shares, whichever form calls it. It
/// reads the next `count` seats from the ledger's cursor, starting a sweep at the current
/// `debt_epoch` when none is under way, and adds what the flat debtors among them owe. The
/// call that reads the last seat clears the sweep and says what it found.
pub(crate) fn sweep_seats(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&OverflowStore<'_>>,
    count: u16,
) -> EngineResult<Swept> {
    if ledger.header.reconcile_cursor == 0 {
        ledger.header.reconcile_epoch = ledger.header.debt_epoch;
        ledger.header.reconcile_owed = 0;
    }
    let seats = seats_in_range(ledger.seats.len(), ledger.header.reconcile_cursor, count);
    let mut owed = Some(ledger.header.reconcile_owed);
    for seat_index in seats.clone() {
        let seat = ledger
            .seats
            .get(index(seat_index)?)
            .ok_or(EngineError::InvariantBroken)?;
        let debtor =
            seat.is_open() && seat.collateral < 0 && wide_of(seat_index, seat, overflow)?.is_flat();
        if debtor {
            owed = owed.and_then(|sum| sum.checked_add(seat.collateral.unsigned_abs()));
        }
        if seat.is_open() && seat.isolated != 0 {
            let in_buckets = wide_of(seat_index, seat, overflow)?.bucket_debt()?;
            owed = owed.and_then(|sum| sum.checked_add(in_buckets));
        }
    }
    let owed = owed.unwrap_or(u64::MAX);
    ledger.header.reconcile_owed = owed;
    ledger.header.reconcile_cursor = seats.end;
    if index(seats.end)? < ledger.seats.len() {
        return Ok(Swept::Reading);
    }
    let applies = ledger.header.debt_epoch == ledger.header.reconcile_epoch
        && ledger.header.reconcile_owed != u64::MAX;
    ledger.header.reconcile_cursor = 0;
    ledger.header.reconcile_owed = 0;
    Ok(if applies {
        Swept::Owed(owed)
    } else {
        Swept::Discarded
    })
}

/// RULES 8.6 and 9: the admin returns a market to normal status. Refused while this
/// market or any market in `markets`, which must be every perp market, still has a
/// recorded shortfall, and while this market's price source is not healthy. A record
/// says where a debt was recorded, not whose it is: `cover_shortfall` lowers the
/// market it names and `reconcile_shortfall` market 0 first, so only their sum is a
/// fact about what flat seats owe. Resuming ends the restriction, so the next one may
/// raise maintenance once again (`MarketParams::change_leverage`).
pub fn resume_market(params: &mut MarketParams, markets: &[MarketParams]) -> EngineResult<()> {
    params.check_next_layout()?;
    let shortfall_recorded = markets.iter().any(|m| m.uncovered_shortfall > 0);
    if params.uncovered_shortfall != 0 || shortfall_recorded {
        return Err(EngineError::ShortfallOutstanding);
    }
    if params.oracle_health != ORACLE_HEALTHY {
        return Err(EngineError::OracleIncident);
    }
    params.status = STATUS_ACTIVE;
    params.margin_risen = 0;
    Ok(())
}

/// RULES 6: a collateral withdrawal needs collateral that covers it and equity after it
/// of at least initial margin, and is refused for everyone while any market in
/// `env.markets` has a recorded uncovered shortfall or, RULES 9, any perp in it is not
/// healthy. RULES 9: a stale or dislocated feed on any market where the trader holds a
/// perp position blocks every withdrawal. With the pool, `overflow`, the margin check
/// values the overflow positions too, and their funding is settled with the inline ones.
pub fn withdraw(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    asset: Asset,
    amount: u64,
) -> EngineResult<()> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    refuse_reserved_seat(trader.seat)?;
    let shortfall_recorded = env.markets.iter().any(|m| m.uncovered_shortfall > 0);
    if asset == Asset::Collateral && shortfall_recorded {
        return Err(EngineError::ShortfallOutstanding);
    }
    let incident_open = env.markets.iter().any(MarketRisk::has_incident);
    if asset == Asset::Collateral && incident_open {
        return Err(EngineError::OracleIncident);
    }
    withdraw_unheld(ledger, overflow, env, trader, asset, amount, None)
}

/// `withdraw` after its hold: the hold the caller applied instead (`loss::withdraw_held`)
/// has passed, and the seat's own checks remain. With `valuation`, the hold that names
/// each wound-down market's settlement price and each group's planned gap, a cross
/// position is valued as file 05, 7.5 says for a withdrawal (`require_withdrawal_prices`,
/// `meets_initial_margin_to_withdraw`).
pub(crate) fn withdraw_unheld(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    asset: Asset,
    amount: u64,
    valuation: Option<&Hold<'_>>,
) -> EngineResult<()> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    refuse_reserved_seat(trader.seat)?;
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let mut working = wide_of(trader.seat, stored, overflow.as_deref())?;
    let risk = Risk::new(env.markets);
    require_withdrawal_prices(&working, &risk, env.now, valuation)?;
    settle_positions(&mut working, &risk)?;
    match asset {
        Asset::Collateral => {
            if i128::from(working.seat.collateral) < i128::from(amount) {
                return Err(EngineError::InsufficientCollateral);
            }
            let debit_amount = signed(u128::from(amount))?
                .checked_neg()
                .ok_or(EngineError::MathOverflow)?;
            credit_signed(&mut working.seat.collateral, debit_amount)?;
            if !meets_initial_margin_to_withdraw(&working, &risk, env.now, valuation)? {
                return Err(EngineError::InsufficientMargin);
            }
        }
        Asset::Spot(token) => debit(
            &mut working.seat.token_mut(token)?.available,
            u128::from(amount),
            EngineError::InsufficientBalance,
        )?,
    }
    commit_wide(stored, trader.seat, overflow, working)
}

/// RULES 12: moves the open trader seat at `trader.seat`, which `trader.owner` must own,
/// to its next epoch. Every trigger record set under an earlier epoch is dead from then
/// on, in every market, without any trigger book being read. Called when the owner
/// replaces the order keys after a leak. Bumps the seat's `version` like any change.
/// Refused with `SeatEpochExhausted` when the epoch is at `u32::MAX`; nothing changes.
pub fn reset_seat_epoch(ledger: &mut LedgerMut<'_>, trader: Trader<'_>) -> EngineResult<()> {
    if index(trader.seat)? < RESERVED_SEATS {
        return Err(EngineError::SeatNotOpen);
    }
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let mut working = *stored;
    working.next_epoch()?;
    commit_seat(stored, working)
}

/// RULES 3a: a seat's lists and block flag, which `set_seat_access` sets together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeatAccess {
    /// Bit `m` lists the seat as a maker on market `m`.
    pub maker_markets: u8,
    /// Bit `m` lists the seat as a taker on market `m`.
    pub taker_markets: u8,
    pub blocked: bool,
}

/// What clearing a maker bit takes off one book, worked out before anything is written.
#[derive(Clone, Copy)]
struct BookCancel {
    book: usize,
    bids: SeatRelease,
    asks: SeatRelease,
    bid_len: usize,
    ask_len: usize,
    bid_count: u32,
    ask_count: u32,
}

/// The perp market `market_id` as `release_order` reads it: its kind and its id.
fn perp_settings(market_id: u8) -> MarketParams {
    MarketParams {
        kind: KIND_PERP,
        market_id,
        ..MarketParams::zeroed()
    }
}

fn live(orders: &[Order], live_count: u32) -> EngineResult<&[Order]> {
    orders
        .get(..index(live_count)?)
        .ok_or(EngineError::InvariantBroken)
}

/// Releases every resting order of `seat` on book `at` into `working`, bids first, and
/// says what to drop from the book once the call is certain to succeed. A book that
/// does not hold every order the seat counts on that market is refused with
/// `InvariantBroken`.
fn plan_book_cancel(
    working: &mut Wide,
    seat: u32,
    at: usize,
    book: &PerpBook<'_>,
) -> EngineResult<BookCancel> {
    let params = perp_settings(book.book.market_id);
    let open = usize::from(working.open_order_count(usize::from(book.book.market_id))?);
    let bids = live(book.bids, book.book.bid_count)?;
    let asks = live(book.asks, book.book.ask_count)?;
    let from_bids = release_seat_orders(working, &params, Side::Bid, bids, seat, open)?;
    let ask_budget = open
        .checked_sub(from_bids.released)
        .ok_or(EngineError::InvariantBroken)?;
    let from_asks = release_seat_orders(working, &params, Side::Ask, asks, seat, ask_budget)?;
    if working.open_order_count(usize::from(book.book.market_id))? != 0 {
        return Err(EngineError::InvariantBroken);
    }
    let kept = |len: usize, released: usize| {
        len.checked_sub(released)
            .ok_or(EngineError::InvariantBroken)
            .and_then(count)
    };
    Ok(BookCancel {
        book: at,
        bids: from_bids,
        asks: from_asks,
        bid_len: bids.len(),
        ask_len: asks.len(),
        bid_count: kept(bids.len(), from_bids.released)?,
        ask_count: kept(asks.len(), from_asks.released)?,
    })
}

/// RULES 3a: the admin sets the lists and the block flag of the open trader seat at
/// `trader.seat`, which `trader.owner` must own, all three at once, and returns its
/// index. The fee and insurance seats are never found. An identical setting changes
/// nothing, not even the version. Clearing a maker bit cancels the seat's resting
/// orders on that market in the same call, whether or not the market's maker list is
/// on, so an order cancelled by a delisting never comes back with a relisting. Setting
/// a bit, changing the taker list or blocking cancels nothing: an order its owner may
/// no longer make with stays on the book until matching reaches it, and can fill again
/// if its owner may make again first.
///
/// `books` must be the books of perp markets, each the book its own `market_id`
/// names. The engine cannot tell a spot book or a book under another market's id
/// from the real one; the caller must, and the program checks both against each
/// account's validated header. The program passes every perp book the exchange has. A
/// cleared maker bit whose book is not among them is refused with
/// `MarketDataMissing`, and one whose book does not hold every order the seat counts
/// there with `InvariantBroken`. No price, no pause and no settings are read: this
/// works on any market at any time. With the pool, `overflow`, the seat may rest orders
/// on overflow positions.
pub fn set_seat_access(
    ledger: &mut LedgerMut<'_>,
    books: &mut [PerpBook<'_>],
    overflow: Option<&mut OverflowStore<'_>>,
    trader: Trader<'_>,
    access: SeatAccess,
) -> EngineResult<u32> {
    if index(trader.seat)? < RESERVED_SEATS {
        return Err(EngineError::SeatNotOpen);
    }
    let seat = trader.seat;
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let cleared = stored.maker_markets & !access.maker_markets;
    let mut working = wide_of(seat, stored, overflow.as_deref())?;
    let mut cancels: [Option<BookCancel>; MARKETS] = [None; MARKETS];
    for (market, cancel) in cancels.iter_mut().enumerate() {
        let market_id = u8::try_from(market).map_err(|_| EngineError::InvariantBroken)?;
        if !listed_on(cleared, market_id) {
            continue;
        }
        let at = books
            .iter()
            .position(|book| book.book.market_id == market_id)
            .ok_or(EngineError::MarketDataMissing)?;
        let book = books.get(at).ok_or(EngineError::InvariantBroken)?;
        *cancel = Some(plan_book_cancel(&mut working, seat, at, book)?);
    }
    working.seat.maker_markets = access.maker_markets;
    working.seat.taker_markets = access.taker_markets;
    working.seat.blocked = u8::from(access.blocked);
    commit_wide(stored, seat, overflow, working)?;
    for cancel in cancels.iter().flatten() {
        if let Some(book) = books.get_mut(cancel.book) {
            remove_seat_orders(book.bids, cancel.bid_len, seat, cancel.bids.from);
            remove_seat_orders(book.asks, cancel.ask_len, seat, cancel.asks.from);
            book.book.bid_count = cancel.bid_count;
            book.book.ask_count = cancel.ask_count;
        }
    }
    Ok(seat)
}

/// RULES 3a: the admin switches a perp market's maker list and taker list on or off,
/// at any status and any source health. A spot market takes neither: its switches stay
/// off and turning one on is refused with `InvalidMarketParams`, which changes nothing.
pub fn set_market_access(
    params: &mut MarketParams,
    makers_listed: bool,
    takers_listed: bool,
) -> EngineResult<()> {
    let mut changed = *params;
    changed.access = (if makers_listed {
        ACCESS_MAKERS_LISTED
    } else {
        0
    }) | (if takers_listed {
        ACCESS_TAKERS_LISTED
    } else {
        0
    });
    changed.check_next_layout()?;
    *params = changed;
    Ok(())
}

/// RULES 3a on the next layout: `set_market_access`, except that a list is never switched
/// on for a market id of 8 or more (`AccessListUnavailable`, which changes nothing). A
/// seat's maker and taker lists hold one bit per id 0 to 7, so no seat could be listed
/// there and the market would take no order a list reads. Switching both off is always
/// allowed.
pub fn set_next_market_access(
    params: &mut MarketParams,
    makers_listed: bool,
    takers_listed: bool,
) -> EngineResult<()> {
    let switched_on = makers_listed || takers_listed;
    if switched_on && usize::from(params.market_id) >= MARKETS {
        return Err(EngineError::AccessListUnavailable);
    }
    set_market_access(params, makers_listed, takers_listed)
}
