//! The custody meter of the next layout
//! (docs/next-layout/02-money-margin-and-liquidation.md, 7.1) and the shortfall sweep it
//! carries (10.7). A scan reads the seat table a range at a time and, on the call that
//! reads the last seat, sets how much may come off the recorded shortfall; an apply then
//! takes it off one risk page a call, market 0 first. The scan and the apply are separate
//! calls, so a table of any size is read in calls that fit a transaction, and the page
//! accounts an apply writes are never all in one call.
//!
//! Why an apply never lowers a record below what flat seats owe: the scan's surplus is
//! the recorded sum less every flat seat's debt, read as the older sweep reads it
//! (`reconcile_shortfall`). Between the scan and each apply, a repayment only makes the
//! surplus too small, and a cover lowers the record by exactly the debt it pays. The one
//! event that adds debt a scan did not count is a liquidation that records a shortfall,
//! and that moves `debt_epoch`; so does a named reconcile that lowers a record. A pending
//! sweep applies only while `debt_epoch` is the one it was found at, so neither can make
//! an apply use a stale surplus.

use bytemuck::{Pod, Zeroable};

use crate::error::{EngineError, EngineResult};
use crate::overflow::OverflowStore;
use crate::risk_page::{RISK_PAGES, RISK_ROWS_PER_PAGE};
use crate::seats::{sweep_seats, Swept};
use crate::state::{LedgerMut, MarketParams};

/// The most seats one scan call reads. Derived, not measured: the older reconcile's 8,192
/// seats a call were measured with seats that hold no pool position; a scan also reads the
/// overflow chain of every seat that holds one, so it is given half the seats a call.
pub const SCAN_SEATS_PER_CALL: u16 = 4_096;

/// The most the meter may ever book (file 02 7.2).
pub const BOOKED_CEILING: u64 = 1 << 50;
/// The room under `BOOKED_CEILING` that only an insurance seat in distress may book into.
pub const RECAP_HEADROOM: u64 = 1 << 46;
/// The largest cap the setter accepts.
pub const MAX_CUSTODY_CAP: u64 = BOOKED_CEILING - RECAP_HEADROOM;
/// The last stage: 0 pilot, 1 widened, 2 open.
pub const LAST_STAGE: u8 = 2;

/// The meter's 72 bytes after the account's 16-byte header, at the offsets of file 02 7.1
/// less 16.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Meter {
    /// What custody owes the seats.
    pub booked: u64,
    pub cap: u64,
    pub high_water: u64,
    /// Every inflow `booked` took, wrapping.
    pub inflow_total: u64,
    /// Every outflow `booked` gave back, wrapping.
    pub outflow_total: u64,
    pub reserved: u64,
    pub baseline: u64,
    /// What the pending sweep may still take off the recorded shortfall; 0 when none is
    /// pending.
    pub sweep_surplus: u64,
    /// `debt_epoch` when the scan that set `sweep_surplus` ended.
    pub sweep_epoch: u32,
    pub stage: u8,
    /// The next risk page the sweep applies to, as its page number plus one; 0 when no
    /// sweep is pending.
    pub sweep_next: u8,
    pub reserved_tail: [u8; 2],
}

/// The length of `Meter`, and of the meter account less its header.
pub const METER_BODY_LEN: usize = 72;

const _: () = assert!(core::mem::size_of::<Meter>() == METER_BODY_LEN);

impl Meter {
    /// Whether a sweep found at `debt_epoch` is waiting to be applied.
    pub fn sweep_pending(&self, debt_epoch: u32) -> bool {
        self.sweep_next != 0 && self.sweep_epoch == debt_epoch
    }

    fn clear_sweep(&mut self) {
        self.sweep_surplus = 0;
        self.sweep_next = 0;
    }

    /// File 02 7.2 and 7.3: an inflow of `amount` of the collateral token into a seat
    /// raises `booked`, the inflow counter and the high water mark, in that order. One
    /// that would book more than `cap` is `CustodyCapReached`; a refused inflow changes
    /// nothing.
    pub fn book_inflow(&mut self, amount: u64) -> EngineResult<()> {
        self.book_inflow_within(amount, self.cap)
    }

    /// `fund_insurance_v4`'s inflow: held to the cap as any other, except that while the
    /// insurance seat owes `debt` (its collateral below zero) an inflow of at most that
    /// debt may pass the cap, never `BOOKED_CEILING`.
    pub fn book_insurance(&mut self, amount: u64, debt: u64) -> EngineResult<()> {
        let limit = if amount <= debt {
            BOOKED_CEILING.max(self.cap)
        } else {
            self.cap
        };
        self.book_inflow_within(amount, limit)
    }

    fn book_inflow_within(&mut self, amount: u64, limit: u64) -> EngineResult<()> {
        let booked = self
            .booked
            .checked_add(amount)
            .ok_or(EngineError::MathOverflow)?;
        if booked > limit {
            return Err(EngineError::CustodyCapReached);
        }
        self.booked = booked;
        self.inflow_total = self.inflow_total.wrapping_add(amount);
        self.high_water = self.high_water.max(booked);
        Ok(())
    }

    /// File 02 7.3: an outflow of `amount` of the collateral token out of custody lowers
    /// `booked` and raises the outflow counter. One larger than `booked` would pay out
    /// more than every seat is owed together, and is `InvariantBroken`, changing nothing.
    pub fn book_outflow(&mut self, amount: u64) -> EngineResult<()> {
        self.booked = self
            .booked
            .checked_sub(amount)
            .ok_or(EngineError::InvariantBroken)?;
        self.outflow_total = self.outflow_total.wrapping_add(amount);
        Ok(())
    }

    /// File 02 M2: `book_outflow` for an outflow that names custody, refused with
    /// `CustodyShort`, changing nothing, while `covered`, custody's token balance before
    /// the outflow plus the unswept inbox credit, holds less than `booked`: custody that
    /// no longer covers what the seats are owed pays no one first.
    pub fn book_covered_outflow(&mut self, amount: u64, covered: u128) -> EngineResult<()> {
        if !self.covered_by(covered) {
            return Err(EngineError::CustodyShort);
        }
        self.book_outflow(amount)
    }

    fn covered_by(&self, covered: u128) -> bool {
        covered >= u128::from(self.booked)
    }

    /// `set_custody_cap_v4` (file 02 7.2): sets `cap` and `stage`. Refused, in this order,
    /// with `CustodyCapInvalid` for a cap above `MAX_CUSTODY_CAP` or a stage that is
    /// neither the meter's nor the next one up to `LAST_STAGE`; with
    /// `CustodyCapBelowBooked` for a cap below `booked`; and with `CustodyShort` for a cap
    /// above the current one while `covered`, custody's token balance plus the unswept
    /// inbox credit, is below `booked`. A refused call changes nothing.
    pub fn set_cap(&mut self, cap: u64, stage: u8, covered: u128) -> EngineResult<()> {
        let next_stage = self.stage.saturating_add(1).min(LAST_STAGE);
        if cap > MAX_CUSTODY_CAP || stage < self.stage || stage > next_stage {
            return Err(EngineError::CustodyCapInvalid);
        }
        if cap < self.booked {
            return Err(EngineError::CustodyCapBelowBooked);
        }
        if cap > self.cap && !self.covered_by(covered) {
            return Err(EngineError::CustodyShort);
        }
        self.cap = cap;
        self.stage = stage;
        Ok(())
    }
}

/// What one scan call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// The cursor has not reached the end of the seat table.
    Reading,
    /// The scan read the last seat across a recorded debt or a sum that overflowed, and
    /// set nothing to apply.
    Discarded,
    /// The scan read the last seat and set `surplus` to come off the records; none is
    /// pending when it is 0.
    Finished { surplus: u64 },
}

/// The market ids of risk page `page` as a mask; `RiskPageMismatch` past the last page.
pub fn page_markets(page: u8) -> EngineResult<u64> {
    page_mask(usize::from(page))
}

fn page_mask(page: usize) -> EngineResult<u64> {
    let shift = page
        .checked_mul(RISK_ROWS_PER_PAGE)
        .and_then(|shift| u32::try_from(shift).ok())
        .filter(|_| page < RISK_PAGES)
        .ok_or(EngineError::RiskPageMismatch)?;
    0xFFu64
        .checked_shl(shift)
        .ok_or(EngineError::RiskPageMismatch)
}

/// The first risk page from `from` on that holds a market of `markets`, as the value
/// `sweep_next` stores for it: its number plus one, or 0 when there is none.
fn next_of(markets: u64, from: usize) -> EngineResult<u8> {
    for page in from..RISK_PAGES {
        if markets & page_mask(page)? != 0 {
            return u8::try_from(page)
                .ok()
                .and_then(|page| page.checked_add(1))
                .ok_or(EngineError::RiskPageMismatch);
        }
    }
    Ok(0)
}

/// `reconcile_scan_v4`: anyone reads the next `count` seats, 1 to `SCAN_SEATS_PER_CALL`,
/// of the sweep the ledger's header holds, which every reconcile form shares, and starts
/// one at the current `debt_epoch` when none is under way. A seat counts as it does for
/// `reconcile_shortfall_named`: open, below zero and flat on every market, in the pool
/// too.
///
/// `recorded` is the sum of every perp market's recorded shortfall, saturating, which
/// only the call that reads the last seat uses, and `perp_markets` the perp markets'
/// mask. That call, when no debt was recorded since the sweep began and the sum did not
/// overflow, sets the meter's sweep: `sweep_surplus` the recorded sum beyond what flat
/// seats owe, `sweep_epoch` the current `debt_epoch`, and `sweep_next` the first risk page
/// that holds a perp market. A surplus of 0 leaves no sweep pending.
///
/// No call runs over a pending sweep (`SweepPending`): the apply calls end it first. A
/// sweep left pending at an older epoch is cleared by the next scan call. A refused call
/// changes nothing.
pub fn scan_shortfall(
    ledger: &mut LedgerMut<'_>,
    meter: &mut Meter,
    overflow: Option<&OverflowStore<'_>>,
    perp_markets: u64,
    recorded: u64,
    count: u16,
) -> EngineResult<Scan> {
    if count == 0 || count > SCAN_SEATS_PER_CALL {
        return Err(EngineError::ScanRange);
    }
    let first_page = next_of(perp_markets, 0)?;
    if meter.sweep_pending(ledger.header.debt_epoch) {
        return Err(EngineError::SweepPending);
    }
    let swept = sweep_seats(ledger, overflow, count)?;
    meter.clear_sweep();
    let owed = match swept {
        Swept::Reading => return Ok(Scan::Reading),
        Swept::Discarded => return Ok(Scan::Discarded),
        Swept::Owed(owed) => owed,
    };
    let surplus = recorded.saturating_sub(owed);
    if surplus > 0 && first_page != 0 {
        meter.sweep_surplus = surplus;
        meter.sweep_epoch = ledger.header.debt_epoch;
        meter.sweep_next = first_page;
    }
    Ok(Scan::Finished {
        surplus: meter.sweep_surplus,
    })
}

/// `reconcile_apply_v4`: anyone applies the pending sweep to risk page `page`, which must
/// be the page `sweep_next` names (`ApplyOutOfOrder`, and the same while no sweep is
/// pending). A sweep found at an older `debt_epoch` is cleared instead, and the call
/// changes nothing else.
///
/// `markets` must be exactly the perp markets of `perp_markets` on the page, by rising
/// id, each once (`RiskRowMissing`). In that order each record falls by what it holds or
/// what the sweep has left, whichever is less. `sweep_next` then names the next page that
/// holds a perp market, and the sweep ends, its surplus cleared, after the last such page
/// or once nothing is left. Returns what came off the records. A refused call changes
/// nothing.
pub fn apply_sweep(
    meter: &mut Meter,
    debt_epoch: u32,
    perp_markets: u64,
    page: u8,
    markets: &mut [MarketParams],
) -> EngineResult<u64> {
    let named = u16::from(page).checked_add(1) == Some(u16::from(meter.sweep_next));
    if meter.sweep_next == 0 || !named {
        return Err(EngineError::ApplyOutOfOrder);
    }
    if meter.sweep_epoch != debt_epoch {
        meter.clear_sweep();
        return Ok(0);
    }
    let page = usize::from(page);
    let wanted = perp_markets & page_mask(page)?;
    let mut seen = 0u64;
    for market in markets.iter() {
        let bit = 1u64
            .checked_shl(u32::from(market.market_id))
            .filter(|bit| wanted & bit != 0 && seen < *bit)
            .ok_or(EngineError::RiskRowMissing)?;
        seen |= bit;
    }
    if seen != wanted {
        return Err(EngineError::RiskRowMissing);
    }
    let next = next_of(
        perp_markets,
        page.checked_add(1).ok_or(EngineError::MathOverflow)?,
    )?;
    let mut left = meter.sweep_surplus;
    for market in markets.iter_mut() {
        let cut = market.uncovered_shortfall.min(left);
        market.uncovered_shortfall = market.uncovered_shortfall.saturating_sub(cut);
        left = left.saturating_sub(cut);
    }
    let removed = meter.sweep_surplus.saturating_sub(left);
    meter.sweep_surplus = left;
    meter.sweep_next = next;
    if left == 0 || next == 0 {
        meter.clear_sweep();
    }
    Ok(removed)
}
