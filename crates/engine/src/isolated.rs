//! Isolated margin on the next layout
//! (`docs/next-layout/02-money-margin-and-liquidation.md`, section 4).
//!
//! A trader puts a market in isolated margin with `set_margin_mode` while the seat holds
//! nothing there. The market then keeps an inline slot whose money is the `cash` of the
//! slot's bucket in the seat's sidecar row, and `Seat::isolated` marks the slot so the
//! seat is never read without that row. Fills, fees, funding and liquidation on the market
//! move the bucket and never the cross collateral; every margin rule judges the slot on
//! its bucket alone (`Wide::focus`); the cross account never counts the bucket or the
//! slot. Money moves between the two only through `move_isolated`, through
//! `set_margin_mode` back to cross, and when the slot goes from in use to flat and idle,
//! which returns the bucket's positive cash to collateral (`close_buckets`). A bucket left
//! below zero by a liquidation is paid by the insurance seat, then the fee seat, and what
//! they cannot pay stays in the bucket as its debt and is recorded on the market, until
//! the owner repays it or `cover_shortfall` pays it (`cover_buckets`).

use crate::error::{EngineError, EngineResult};
use crate::journal::{commit_seat, commit_wide, Tx};
use crate::margin::{
    meets_initial_margin, require_fresh_positions, settle_in_focus, MarketRisk, Risk,
};
use crate::math::credit_signed;
use crate::overflow::{wide_of, At, ExitList, OverflowStore, Wide};
use crate::seats::{open_seat_at, owned_seat_mut, refuse_reserved_seat, seat_if_open, Env};
use crate::state::{
    LedgerMut, MarketParams, PerpSlot, Seat, Trader, FEE_SEAT, INSURANCE_SEAT, KIND_PERP,
    SEAT_SLOTS,
};

fn slot_bit(slot: usize) -> EngineResult<u8> {
    u32::try_from(slot)
        .ok()
        .and_then(|shift| 1u8.checked_shl(shift))
        .filter(|_| slot < SEAT_SLOTS)
        .ok_or(EngineError::InvariantBroken)
}

impl Wide {
    /// The inline slot of `market` when the seat holds the market in isolated margin.
    pub fn isolated_slot(&self, market: usize) -> EngineResult<Option<usize>> {
        Ok(match self.locate(market)? {
            Some(At::Inline(at)) if self.seat.slot_is_isolated(at) => Some(at),
            _ => None,
        })
    }

    pub(crate) fn holds_isolated(&self, market: usize) -> bool {
        matches!(self.isolated_slot(market), Ok(Some(_)))
    }

    /// The cash of the market's bucket: zero for a market in cross margin.
    pub fn bucket_cash(&self, market: usize) -> EngineResult<i64> {
        match self.isolated_slot(market)? {
            Some(slot) => self.cash_of(slot),
            None => Ok(0),
        }
    }

    fn cash_of(&self, slot: usize) -> EngineResult<i64> {
        self.overflow
            .cash
            .get(slot)
            .copied()
            .ok_or(EngineError::InvariantBroken)
    }

    fn cash_at(&mut self, slot: usize) -> EngineResult<&mut i64> {
        self.overflow
            .cash
            .get_mut(slot)
            .ok_or(EngineError::InvariantBroken)
    }

    /// The money a realized profit or loss, a fee or a liquidation on `market` lands in:
    /// the market's bucket when it is held in isolated margin, else collateral.
    pub(crate) fn cash_mut(&mut self, market: usize) -> EngineResult<&mut i64> {
        match self.isolated_slot(market)? {
            Some(slot) => self.cash_at(slot),
            None => Ok(&mut self.seat.collateral),
        }
    }

    /// Points the margin rules at the account that carries `market`: its bucket when the
    /// market is held in isolated margin, else the cross account.
    pub(crate) fn focus(&mut self, market: usize) -> EngineResult<()> {
        self.overflow.focus = match self.isolated_slot(market)? {
            Some(slot) => u8::try_from(slot)
                .ok()
                .and_then(|slot| slot.checked_add(1))
                .ok_or(EngineError::InvariantBroken)?,
            None => 0,
        };
        Ok(())
    }

    fn focused_slot(&self) -> Option<usize> {
        self.overflow.focus.checked_sub(1).map(usize::from)
    }

    /// The money the margin rules count: collateral for the cross account, the bucket's
    /// cash for a bucket.
    pub(crate) fn money(&self) -> EngineResult<i64> {
        match self.focused_slot() {
            Some(slot) => self.cash_of(slot),
            None => Ok(self.seat.collateral),
        }
    }

    /// The slots the margin rules count: every slot in cross margin for the cross
    /// account, the bucket's own slot alone for a bucket.
    pub(crate) fn in_focus(&self) -> impl Iterator<Item = (usize, &PerpSlot)> {
        let focused = self.focused_slot();
        self.positions().filter(move |(market, _)| {
            let inline = self.seat.slot_index(*market);
            match focused {
                Some(slot) => inline == Some(slot),
                None => !inline.is_some_and(|at| self.seat.slot_is_isolated(at)),
            }
        })
    }

    fn set_mode(&mut self, slot: usize, isolated: bool) -> EngineResult<()> {
        let bit = slot_bit(slot)?;
        if isolated {
            self.seat.isolated |= bit;
        } else {
            self.seat.isolated &= !bit;
        }
        self.overflow.modes = self.seat.isolated;
        Ok(())
    }

    /// What the seat's buckets on flat slots owe: the residual debt of isolated margin.
    pub fn bucket_debt(&self) -> EngineResult<u64> {
        let mut owed = 0u64;
        for slot in 0..SEAT_SLOTS {
            owed = owed
                .checked_add(self.slot_debt(slot)?)
                .ok_or(EngineError::MathOverflow)?;
        }
        Ok(owed)
    }

    /// The debt of inline slot `slot`'s bucket: what its cash is below zero while the slot
    /// is isolated and flat, else zero. A live position's negative cash is not a debt.
    fn slot_debt(&self, slot: usize) -> EngineResult<u64> {
        let flat = self.seat.perp.get(slot).is_some_and(|held| held.base == 0);
        let cash = self.cash_of(slot)?;
        let in_debt = self.seat.slot_is_isolated(slot) && flat && cash < 0;
        Ok(if in_debt { cash.unsigned_abs() } else { 0 })
    }

    /// Whether the bucket of `market` has nothing left to back an order: the seat holds the
    /// market in isolated margin on a slot with no position, no open lot and no resting
    /// order, and the bucket holds no cash. After a fill this is a bucket the fill closed.
    pub(crate) fn bucket_spent(&self, market: usize) -> EngineResult<bool> {
        Ok(match self.isolated_slot(market)? {
            Some(slot) => self.seat.slot_is_empty(slot) && self.cash_of(slot)? <= 0,
            None => false,
        })
    }
}

/// Whether an order of seat `seat_index` on `market` needs `isolated_margin`: a perp order
/// that is not reduce-only, on a market the seat holds in isolated margin. Such an order
/// may open or grow the bucket's position; a reduce-only one only lowers it, so a close
/// never waits for the switch. Without the pool, `overflow`, a seat that holds an isolated
/// slot or a pool position is `ChainIncomplete`, so leaving the sidecar out never hides a
/// bucket. A seat that is not open is `SeatNotOpen`.
pub fn order_needs_isolated_margin(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    seat_index: u32,
    market: &MarketParams,
    reduce_only: bool,
) -> EngineResult<bool> {
    if market.kind != KIND_PERP || reduce_only {
        return Ok(false);
    }
    let seat = seat_if_open(seats, seat_index)?;
    let wide = wide_of(seat_index, seat, overflow)?;
    Ok(wide.isolated_slot(usize::from(market.market_id))?.is_some())
}

/// Whether putting `market` in isolated margin claims a slot for seat `seat_index`: the
/// seat holds no slot of the market, inline or in the pool, so `set_margin_mode` takes one,
/// as an order `order_may_claim` names does. A seat that holds the market's slot already,
/// whatever the slot holds, claims nothing. Without the pool a seat that holds an isolated
/// slot or a pool position is `ChainIncomplete`; a seat that is not open is `SeatNotOpen`.
pub fn isolating_may_claim(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    seat_index: u32,
    market: u8,
) -> EngineResult<bool> {
    crate::claims::holds_no_slot(seats, overflow, seat_index, market)
}

/// Closing an isolated position: a slot that `stored`, the seat as the call found it,
/// holds in use (a position, open lots or a resting order) and that `wide` leaves flat
/// and idle returns its bucket's positive cash to collateral. A bucket below zero keeps
/// its debt. A bucket that was idle already, such as one just funded, keeps its cash.
pub(crate) fn close_buckets(stored: &Seat, wide: &mut Wide) -> EngineResult<()> {
    if wide.seat.isolated == 0 {
        return Ok(());
    }
    for slot in 0..SEAT_SLOTS {
        let closed = wide.seat.slot_is_isolated(slot)
            && !stored.slot_is_empty(slot)
            && wide.seat.slot_is_empty(slot);
        let cash = wide.cash_of(slot)?;
        if closed && cash > 0 {
            credit_signed(&mut wide.seat.collateral, i128::from(cash))?;
            *wide.cash_at(slot)? = 0;
        }
    }
    Ok(())
}

/// What `payer`'s collateral pays toward `owed` into the bucket of `slot` of `target`,
/// as far as it is above zero.
fn pay_into_bucket(
    tx: &mut Tx<'_, '_, '_, '_>,
    payer: u32,
    target: u32,
    slot: usize,
    owed: u64,
) -> EngineResult<u64> {
    let funds = match tx.seat(payer) {
        Ok(seat) => u64::try_from(seat.collateral).unwrap_or(0),
        Err(_) => 0,
    };
    let paid = owed.min(funds);
    if paid > 0 {
        let amount = i128::from(paid);
        let refund = amount.checked_neg().ok_or(EngineError::MathOverflow)?;
        credit_signed(&mut tx.seat_mut(payer)?.collateral, refund)?;
        tx.update(target, |wide| credit_signed(wide.cash_at(slot)?, amount))?;
    }
    Ok(paid)
}

/// RULES 8.5 for a bucket: a liquidation that leaves the isolated slot `slot` of `target`
/// flat with its bucket below zero has the insurance seat pay into the bucket, then the
/// fee seat. Returns what each paid and what neither could, which the market records as a
/// shortfall. The target's collateral is never read or touched.
pub(crate) fn settle_bucket_shortfall(
    tx: &mut Tx<'_, '_, '_, '_>,
    target: u32,
    slot: usize,
) -> EngineResult<(u64, u64, u64)> {
    let wide = tx.wide(target)?;
    let flat = wide.seat.perp.get(slot).is_some_and(|held| held.base == 0);
    let cash = wide.cash_of(slot)?;
    if !flat || cash >= 0 {
        return Ok((0, 0, 0));
    }
    let shortfall = cash.unsigned_abs();
    let insurance = pay_into_bucket(tx, INSURANCE_SEAT, target, slot, shortfall)?;
    let left = shortfall
        .checked_sub(insurance)
        .ok_or(EngineError::InvariantBroken)?;
    let fee_seat = pay_into_bucket(tx, FEE_SEAT, target, slot, left)?;
    let uncovered = left
        .checked_sub(fee_seat)
        .ok_or(EngineError::InvariantBroken)?;
    Ok((insurance, fee_seat, uncovered))
}

/// What `payer`'s positive collateral gives toward `owed`, taken from it.
fn draw(payer: &mut Seat, owed: u64) -> EngineResult<u64> {
    let paid = owed.min(u64::try_from(payer.collateral).unwrap_or(0));
    let debit = i128::from(paid)
        .checked_neg()
        .ok_or(EngineError::MathOverflow)?;
    credit_signed(&mut payer.collateral, debit)?;
    Ok(paid)
}

/// RULES 8.6 for buckets (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.6):
/// every isolated slot of seat `seat` that is flat with its bucket below zero is paid
/// into that bucket, by the insurance seat and then the fee seat, each from its positive
/// collateral, never more than the bucket's debt or what `params` still records, and the
/// record falls by what was paid. Returns the amount. The seat's collateral and its cross
/// slots are never read for it, so a seat that holds cross positions or a cross debt is
/// covered all the same. A seat that does not qualify changes nothing and returns zero.
pub(crate) fn cover_buckets(
    ledger: &mut LedgerMut<'_>,
    params: &mut MarketParams,
    store: &mut OverflowStore<'_>,
    seat: u32,
) -> EngineResult<u64> {
    let reserved = seat == INSURANCE_SEAT || seat == FEE_SEAT;
    let Some(debtor) = usize::try_from(seat)
        .ok()
        .and_then(|at| ledger.seats.get(at))
    else {
        return Ok(0);
    };
    if reserved || !debtor.is_open() || debtor.isolated == 0 || params.uncovered_shortfall == 0 {
        return Ok(0);
    }
    let mut working = wide_of(seat, debtor, Some(&*store))?;
    let mut insurance = *open_seat_at(ledger, INSURANCE_SEAT)?;
    let mut fees = *open_seat_at(ledger, FEE_SEAT)?;
    let mut paid = 0u64;
    for slot in 0..SEAT_SLOTS {
        let recorded = params
            .uncovered_shortfall
            .checked_sub(paid)
            .ok_or(EngineError::InvariantBroken)?;
        let owed = working.slot_debt(slot)?.min(recorded);
        let from_insurance = draw(&mut insurance, owed)?;
        let left = owed
            .checked_sub(from_insurance)
            .ok_or(EngineError::InvariantBroken)?;
        let from_fees = draw(&mut fees, left)?;
        let into = from_insurance
            .checked_add(from_fees)
            .ok_or(EngineError::MathOverflow)?;
        credit_signed(working.cash_at(slot)?, i128::from(into))?;
        paid = paid.checked_add(into).ok_or(EngineError::MathOverflow)?;
    }
    if paid == 0 {
        return Ok(0);
    }
    let recorded = params
        .uncovered_shortfall
        .checked_sub(paid)
        .ok_or(EngineError::InvariantBroken)?;
    commit_wide(open_seat_at(ledger, seat)?, seat, Some(store), working)?;
    commit_seat(open_seat_at(ledger, INSURANCE_SEAT)?, insurance)?;
    commit_seat(open_seat_at(ledger, FEE_SEAT)?, fees)?;
    params.uncovered_shortfall = recorded;
    Ok(paid)
}

/// Puts `market` in isolated margin on an inline slot: the one it holds, or one claimed as
/// `Seat::claim_slot` claims, passing over the slots `listing` marks as listing an exit.
fn isolate(working: &mut Wide, market: usize, listing: &[bool; SEAT_SLOTS]) -> EngineResult<()> {
    let slot = match working.locate(market)? {
        Some(At::Overflow(_)) => return Err(EngineError::MarginModeLocked),
        Some(At::Inline(at)) => {
            if !working.seat.slot_is_empty(at) || listing.get(at) != Some(&false) {
                return Err(EngineError::MarginModeLocked);
            }
            at
        }
        None => match working.seat.claim_slot(market, listing) {
            Ok(at) => at,
            Err(EngineError::SlotsFull) => return Err(EngineError::IsolatedNeedsInlineSlot),
            Err(error) => return Err(error),
        },
    };
    working.set_mode(slot, true)
}

/// Returns the isolated slot `slot` to cross margin, its bucket's cash to collateral. A
/// list that holds an exit locks the mode; one that holds only the slot's two places does
/// not, and they are released with the slot (`OverflowStore::release_husks`).
fn join_cross(working: &mut Wide, slot: usize, lists_exit: bool) -> EngineResult<()> {
    if !working.seat.slot_is_empty(slot) || lists_exit {
        return Err(EngineError::MarginModeLocked);
    }
    let cash = working.cash_of(slot)?;
    if cash < 0 {
        return Err(EngineError::IsolatedDebtOutstanding);
    }
    credit_signed(&mut working.seat.collateral, i128::from(cash))?;
    *working.cash_at(slot)? = 0;
    working.set_mode(slot, false)
}

/// Sets the margin mode of `market` for the open trader seat at `trader.seat`, which
/// `trader.owner` must own: isolated when `isolated`, else cross. Allowed only while the
/// seat holds no position, no open lot, no resting order and no exit on that market; the
/// mode of a market where it does is `MarginModeLocked`. Isolated margin needs an inline
/// slot: a market held in the pool is `MarginModeLocked`, and a seat whose four inline
/// slots all hold something is `IsolatedNeedsInlineSlot`. Back to cross, the bucket's cash
/// joins collateral, and the two places an isolated position's slot keeps for its exits
/// (`Tx::claim_slot`) do not lock it; a bucket in debt is `IsolatedDebtOutstanding`. The
/// fee and insurance seats are `ReservedSeat`. Setting the mode a market already has
/// changes nothing. Needs the sidecar (`ChainIncomplete` without it), and reads no price.
pub fn set_margin_mode(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    trader: Trader<'_>,
    market: u8,
    isolated: bool,
) -> EngineResult<()> {
    refuse_reserved_seat(trader.seat)?;
    let store = overflow.ok_or(EngineError::ChainIncomplete)?;
    let market = usize::from(market);
    let listing = store.exit_slots(trader.seat)?;
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let mut working = wide_of(trader.seat, stored, Some(&*store))?;
    match (working.isolated_slot(market)?, isolated) {
        (Some(_), true) | (None, false) => return Ok(()),
        (None, true) => isolate(&mut working, market, &listing)?,
        (Some(slot), false) => {
            let lists_exit = store.exit_list(trader.seat, ExitList::Inline(slot))?.count != 0;
            join_cross(&mut working, slot, lists_exit)?;
        }
    }
    commit_wide(stored, trader.seat, Some(store), working)
}

/// Moves `amount` between the seat's collateral and the bucket of `market`, which the
/// seat must hold in isolated margin (`NotIsolated`), and returns the bucket's cash after.
/// Positive adds to the bucket: the collateral must hold it (`InsufficientCollateral`) and
/// the cross account must meet initial margin after it, on fresh prices of every cross
/// position (`InsufficientMargin`, `StalePrice`). While `inflow_open` is false it may only
/// repay a bucket's debt, at most to zero (`IsolatedInflowClosed`). Beyond a repayment it
/// is held, as a collateral withdrawal is, while any market has a recorded shortfall
/// (`ShortfallOutstanding`) or an unhealthy price source (`OracleIncident`); a repayment
/// is not, since it lowers the debt the hold protects. Negative removes from the bucket,
/// at most its cash, and, while the slot holds a position, open lots or a resting order,
/// only so far that the bucket still meets initial margin at a usable mark of the market
/// (`IsolatedBucketShort`, `StalePrice`, `OracleDislocated`); a pause never holds a move
/// out. A bucket that meets initial margin is above maintenance, so nothing is removed
/// from a liquidatable bucket. Requirements are compared multiplied by 10,000, unrounded,
/// so no rounding ever favours the trader. The
/// funding of the account a move is judged on is settled first, the cross positions for
/// money in and the bucket's own for money out; a market outside it is never read, so a
/// dislocated cross market never holds a bucket's move out. Needs the sidecar
/// (`ChainIncomplete` without it).
pub fn move_isolated(
    ledger: &mut LedgerMut<'_>,
    overflow: Option<&mut OverflowStore<'_>>,
    env: &Env<'_>,
    trader: Trader<'_>,
    market: u8,
    amount: i64,
    inflow_open: bool,
) -> EngineResult<i64> {
    if amount == 0 {
        return Err(EngineError::ZeroAmount);
    }
    refuse_reserved_seat(trader.seat)?;
    let store = overflow.ok_or(EngineError::ChainIncomplete)?;
    let market_index = usize::from(market);
    let stored = owned_seat_mut(ledger.seats, trader)?;
    let mut working = wide_of(trader.seat, stored, Some(&*store))?;
    let slot = working
        .isolated_slot(market_index)?
        .ok_or(EngineError::NotIsolated)?;
    let risk = Risk::new(env.markets);
    if amount < 0 {
        working.focus(market_index)?;
    }
    settle_in_focus(&mut working, &risk)?;
    let cash = working.cash_of(slot)?;
    let moved = i128::from(amount);
    let after = cash.checked_add(amount).ok_or(EngineError::MathOverflow)?;
    if amount > 0 {
        let repays = after <= 0;
        if !inflow_open && !repays {
            return Err(EngineError::IsolatedInflowClosed);
        }
        if !repays && env.markets.iter().any(|m| m.uncovered_shortfall > 0) {
            return Err(EngineError::ShortfallOutstanding);
        }
        if !repays && env.markets.iter().any(MarketRisk::has_incident) {
            return Err(EngineError::OracleIncident);
        }
        if working.seat.collateral < amount {
            return Err(EngineError::InsufficientCollateral);
        }
        let debit = moved.checked_neg().ok_or(EngineError::MathOverflow)?;
        credit_signed(&mut working.seat.collateral, debit)?;
        credit_signed(working.cash_at(slot)?, moved)?;
        require_fresh_positions(&working, &risk, env.now)?;
        if !meets_initial_margin(&working, &risk, None)? {
            return Err(EngineError::InsufficientMargin);
        }
    } else {
        if after < 0 {
            return Err(EngineError::IsolatedBucketShort);
        }
        let taken = moved.checked_neg().ok_or(EngineError::MathOverflow)?;
        credit_signed(working.cash_at(slot)?, moved)?;
        credit_signed(&mut working.seat.collateral, taken)?;
        if !working.seat.slot_is_empty(slot) {
            if risk.priced(market_index)?.usable_mark(env.now).is_none() {
                return Err(EngineError::StalePrice);
            }
            if !meets_initial_margin(&working, &risk, None)? {
                return Err(EngineError::IsolatedBucketShort);
            }
        }
    }
    commit_wide(stored, trader.seat, Some(store), working)?;
    Ok(after)
}
