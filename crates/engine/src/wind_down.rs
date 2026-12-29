//! The dead-feed wind-down (`docs/next-layout/05-markets-risk-funding-and-sessions.md`,
//! 7.9). A perp market whose feed has been silent for `dead_after` seconds is closed at
//! one settlement price, within the market's move band of its last accepted mark. From
//! then on anyone settles each seat's position on it at that price: its resting orders on
//! the market are released, the position is closed with the trade every fill uses, and a
//! debt the close leaves is paid as a liquidation's is. Nothing is divided, so nothing is
//! rounded, and money is kept to the atom whatever the order of the settlements.

use bytemuck::{Pod, Zeroable};

use crate::book::{release_seat_orders, remove_seat_orders, SeatRelease};
use crate::error::{EngineError, EngineResult};
use crate::journal::{Journal, Tx};
use crate::liquidation::settle_shortfall;
use crate::margin::{apply_trade, is_fresh, settle_slot, MarketRisk};
use crate::math::{add, count, mul, sub};
use crate::overflow::{wide_of, OverflowStore};
use crate::price::breaches_crossing_band;
use crate::session::SESSION_CLOSED;
use crate::state::{
    LedgerMut, MarketKind, MarketMut, Price, Seat, Side, MAX_PRICE, ORACLE_HEALTHY,
    ORACLE_SETTLING, STATUS_PAUSED,
};

/// What a wound-down market keeps in its extension: the settlement price, zero while the
/// market is not wound down, and the short lots not yet settled. The market's open
/// interest counts the long ones.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct WindDown {
    pub price: u64,
    pub short_lots: u64,
}

const _: () = assert!(core::mem::size_of::<WindDown>() == 16);

/// What a start reads of the market's feed besides its mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadFeed {
    pub now: i64,
    /// `Root4.dead_after`: the seconds the feed must have been silent. Zero lets no
    /// wind-down start.
    pub dead_after: u32,
    /// The newest observation the source gave, whether the mark took it or not
    /// (`SourceRecord::publish_time`); zero while the market has taken none since it was
    /// bound.
    pub source_publish_time: i64,
    /// The observation the bound oracle account holds now, read in the same call; none
    /// only for a market bound to no source, which a test network's build alone creates.
    pub observed_publish_time: Option<i64>,
    /// When the market's last incident opened (`Incident::since`): a change of source on
    /// a market that holds a position or an order opens one.
    pub incident_since: i64,
    /// The market's stored session (`RiskRow::session`) and when it last changed.
    pub session: u8,
    pub session_changed_at: i64,
}

/// Who asks for a wind-down to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starter {
    /// The exchange's admin: after `dead_after` of silence, at any price inside the band
    /// of the mark.
    Admin,
    /// Any other signer: after twice `dead_after` of silence, at the mark itself.
    Anyone,
}

impl Starter {
    /// How many times `dead_after` the feed must have been silent for this starter.
    const fn quiet_factor(self) -> i128 {
        match self {
            Starter::Admin => 1,
            Starter::Anyone => 2,
        }
    }

    /// Whether this starter may settle a market marked at `mark` at `price`, the move
    /// band aside.
    fn may_name(self, price: u64, mark: u64) -> bool {
        self == Starter::Admin || price == mark
    }
}

/// What one settlement did: all zero when the seat held nothing on the market.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindDownSettlement {
    /// The position closed, in lots, long positive.
    pub base: i64,
    /// The seat's resting orders on the market that were released.
    pub orders_cancelled: u32,
    /// What the insurance seat paid toward the debt the close left.
    pub insurance_paid: u64,
    /// What the fee seat paid toward it, after the insurance seat.
    pub fee_seat_paid: u64,
    /// What neither could pay, added to the market's recorded shortfall.
    pub uncovered: u64,
}

/// Entries one settlement can need: the seat, the insurance seat and the fee seat.
const SETTLEMENT_JOURNAL_ENTRIES: usize = 3;

/// Whether no time the feed shows is within `starter`'s wait (`dead_after`, twice for
/// anyone but the admin) of `now`: the mark's publish time, the source's newest, the
/// oracle account's, the opening of the last incident and the last change of session. A
/// time after `now` is never silent, and neither is a bound source the market has taken no
/// observation from, nor a closed session.
fn silent(mark: &Price, feed: &DeadFeed, starter: Starter) -> EngineResult<bool> {
    if feed.session == SESSION_CLOSED {
        return Ok(false);
    }
    let observed = match feed.observed_publish_time {
        Some(_) if feed.source_publish_time == 0 => return Ok(false),
        Some(observed) => observed,
        None => i64::MIN,
    };
    let newest = mark
        .publish_time
        .max(feed.source_publish_time)
        .max(observed)
        .max(feed.incident_since)
        .max(feed.session_changed_at);
    let quiet = sub(i128::from(feed.now), i128::from(newest))?;
    let needed = mul(i128::from(feed.dead_after), starter.quiet_factor())?;
    Ok(feed.dead_after > 0 && quiet >= needed)
}

/// Whether `price` may settle a market whose last accepted mark is `mark`: a price at
/// all, no more than `MAX_PRICE`, and no further from the mark than `max_move_bps`,
/// compared exactly. Above the mark that is the band a bid may not cross, below it the
/// band an ask may not.
fn settles_within_band(price: u64, mark: u64, max_move_bps: u16) -> EngineResult<bool> {
    if price == 0 || price > MAX_PRICE || mark == 0 {
        return Ok(false);
    }
    let above = breaches_crossing_band(Side::Bid, price, mark, max_move_bps)?;
    let below = breaches_crossing_band(Side::Ask, price, mark, max_move_bps)?;
    Ok(!above && !below)
}

/// SETTLING while any lot is still held on the market, so every collateral withdrawal
/// waits for the last debt to be recorded; HEALTHY once none is.
fn health_while(long_lots: u64, short_lots: u64) -> u8 {
    if long_lots == 0 && short_lots == 0 {
        ORACLE_HEALTHY
    } else {
        ORACLE_SETTLING
    }
}

/// Starts the wind-down of `market` at `price` for `starter`. Refused, changing nothing,
/// with `WindDownState` for a market that is not a perp or is wound down already,
/// `WindDownEarly` while the feed has not been silent for `dead_after` seconds (twice
/// that for `Starter::Anyone`), its bound source has given the market no observation, its
/// session is closed, `dead_after` is zero, or its mark is no older than `max_price_age`,
/// and `WindDownPrice` for a price that is zero, above `MAX_PRICE` or outside the market's
/// `max_move_bps` of its mark, a price other than the mark from `Starter::Anyone`, or a
/// market with no mark.
///
/// The market becomes PAUSED, and SETTLING while it holds a position, and `wind_down`
/// takes the price and, as the short lots to settle, the open interest, since total long
/// equals total short. No seat, order, mark or funding index changes: the caller settles
/// the funding clock first, and the market, paused, never charges funding again.
pub fn start_wind_down(
    market: &mut MarketMut<'_>,
    wind_down: &mut WindDown,
    feed: &DeadFeed,
    price: u64,
    starter: Starter,
) -> EngineResult<()> {
    if market.checked_kind()? != MarketKind::Perp || wind_down.price != 0 {
        return Err(EngineError::WindDownState);
    }
    let mark_reads_fresh = is_fresh(
        market.price.publish_time,
        market.params.max_price_age,
        feed.now,
    );
    if !silent(market.price, feed, starter)? || mark_reads_fresh {
        return Err(EngineError::WindDownEarly);
    }
    if !starter.may_name(price, market.price.price)
        || !settles_within_band(price, market.price.price, market.params.max_move_bps)?
    {
        return Err(EngineError::WindDownPrice);
    }
    let open_interest = market.book.open_interest;
    market.params.status = STATUS_PAUSED;
    market.params.oracle_health = health_while(open_interest, open_interest);
    *wind_down = WindDown {
        price,
        short_lots: open_interest,
    };
    Ok(())
}

struct SettlementPlan {
    outcome: WindDownSettlement,
    seat: u32,
    bids: SeatRelease,
    asks: SeatRelease,
    bid_len: usize,
    ask_len: usize,
    bid_count: u32,
    ask_count: u32,
    open_interest: u64,
    short_lots: u64,
    uncovered_shortfall: u64,
}

impl SettlementPlan {
    fn apply(&self, market: &mut MarketMut<'_>, wind_down: &mut WindDown) {
        remove_seat_orders(market.bids, self.bid_len, self.seat, self.bids.from);
        remove_seat_orders(market.asks, self.ask_len, self.seat, self.asks.from);
        market.book.bid_count = self.bid_count;
        market.book.ask_count = self.ask_count;
        market.book.open_interest = self.open_interest;
        market.params.uncovered_shortfall = self.uncovered_shortfall;
        market.params.oracle_health = health_while(self.open_interest, self.short_lots);
        wind_down.short_lots = self.short_lots;
    }
}

/// The seat's side of a settlement, on the journal: none when the seat is not open or
/// holds neither a position nor an order on the market.
fn plan_settlement(
    tx: &mut Tx<'_, '_, '_, '_>,
    market: &MarketMut<'_>,
    wind_down: &WindDown,
    seat: u32,
    room: Option<u64>,
) -> EngineResult<Option<SettlementPlan>> {
    let mut wide = match tx.wide(seat) {
        Ok(wide) => wide,
        Err(EngineError::SeatNotOpen) => return Ok(None),
        Err(error) => return Err(error),
    };
    let params = &*market.params;
    let market_index = usize::from(params.market_id);
    if !wide.holds_slot(market_index)? {
        return Ok(None);
    }
    let base = wide.slot(market_index)?.base;
    let (bids_live, asks_live) = (market.live(Side::Bid)?, market.live(Side::Ask)?);
    let bids = release_seat_orders(&mut wide, params, Side::Bid, bids_live, seat, usize::MAX)?;
    let asks = release_seat_orders(&mut wide, params, Side::Ask, asks_live, seat, usize::MAX)?;
    let released = bids
        .released
        .checked_add(asks.released)
        .ok_or(EngineError::MathOverflow)?;
    if base == 0 && released == 0 {
        return Ok(None);
    }
    let collateral_before = wide.seat.collateral;
    if base != 0 {
        settle_slot(wide.slot_mut(market_index)?, market.book.funding_index)?;
        apply_trade(
            &mut wide,
            market_index,
            sub(0, i128::from(base))?,
            wind_down.price,
        )?;
    }
    tx.put(seat, &wide)?;
    let paid = settle_shortfall(tx, seat, market_index, room, collateral_before)?;

    let (long, short) = if base > 0 {
        (base.unsigned_abs(), 0)
    } else {
        (0, base.unsigned_abs())
    };
    let broken = EngineError::InvariantBroken;
    let open_interest = market.book.open_interest.checked_sub(long).ok_or(broken)?;
    let short_lots = wind_down.short_lots.checked_sub(short).ok_or(broken)?;
    let uncovered_shortfall = params
        .uncovered_shortfall
        .checked_add(paid.uncovered)
        .ok_or(EngineError::MathOverflow)?;
    let bids_left = bids_live.len().checked_sub(bids.released).ok_or(broken)?;
    let asks_left = asks_live.len().checked_sub(asks.released).ok_or(broken)?;
    Ok(Some(SettlementPlan {
        outcome: WindDownSettlement {
            base,
            orders_cancelled: count(released)?,
            insurance_paid: paid.insurance,
            fee_seat_paid: paid.fee_seat,
            uncovered: paid.uncovered,
        },
        seat,
        bids,
        asks,
        bid_len: bids_live.len(),
        ask_len: asks_live.len(),
        bid_count: count(bids_left)?,
        ask_count: count(asks_left)?,
        open_interest,
        short_lots,
        uncovered_shortfall,
    }))
}

/// Whether a settlement's refusal is the seat's own numbers (05, 7.9): its money beyond
/// the balance cap, or beyond 64 bits on the way.
fn is_seats_own(error: EngineError) -> bool {
    matches!(
        error,
        EngineError::BalanceCapExceeded | EngineError::MathOverflow
    )
}

/// Settles `seat` on the wound-down `market` at `wind_down.price`, for anyone. Every
/// resting order of the seat on the market is released, shared quotes included; the
/// position's funding is settled at the market's index, which no longer moves; and the
/// position is closed at the price with `apply_trade`, so its quote and `base * price`
/// land in the money it lives in: collateral for a cross position, the bucket's cash for
/// an isolated one, whose positive cash then returns to collateral as at every close. A
/// debt the close leaves is paid as a liquidation's is (`settle_shortfall`): a cross
/// account left flat below zero, or a bucket left flat below zero, by the insurance seat,
/// up to `room` when there is one and of a cross account only what this close lost, then
/// by the fee seat, and what neither pays is added to the market's recorded shortfall and
/// moves `debt_epoch`. The status stays PAUSED. The open interest falls by a long
/// position's lots and `wind_down.short_lots` by a short one's; once both are zero the
/// market is HEALTHY again.
///
/// No fee, penalty or reward is taken or paid, and nothing is divided, so each seat moves
/// by exactly its position's value at the price. A seat that is not open, or holds neither
/// a position nor an order on the market, is a success that changes nothing, so a seat is
/// settled once however often it is named.
///
/// Two kinds of refusal. The outer error refuses the call: `WindDownState` on a market
/// that is not a wound-down perp, a journal too short, a refusal that is no seat's own
/// (a broken invariant, a pool that does not read), or a write that did not land once the
/// seat's settlement was planned, after which nothing of the call may stand. The inner
/// error refuses the seat alone, for its own numbers only (`is_seats_own`): it comes
/// before anything is written, every seat and pool position is as it was, and another
/// seat may still be settled in the same call.
pub fn settle_wound_down(
    ledger: &mut LedgerMut<'_>,
    market: &mut MarketMut<'_>,
    journal: &mut Journal<'_>,
    mut overflow: Option<&mut OverflowStore<'_>>,
    wind_down: &mut WindDown,
    seat: u32,
    room: Option<u64>,
) -> EngineResult<Result<WindDownSettlement, EngineError>> {
    if market.checked_kind()? != MarketKind::Perp || wind_down.price == 0 {
        return Err(EngineError::WindDownState);
    }
    journal.require_capacity(SETTLEMENT_JOURNAL_ENTRIES)?;
    journal.begin();
    let planned = {
        let mut tx = Tx {
            seats: &mut *ledger.seats,
            journal: &mut *journal,
            overflow: overflow.as_deref_mut(),
        };
        plan_settlement(&mut tx, market, wind_down, seat, room)
    };
    let plan = match planned {
        Ok(Some(plan)) => plan,
        Ok(None) => {
            journal.undo(ledger.seats, overflow);
            return Ok(Ok(WindDownSettlement::default()));
        }
        Err(error) => {
            journal.undo(ledger.seats, overflow);
            return if is_seats_own(error) {
                Ok(Err(error))
            } else {
                Err(error)
            };
        }
    };
    let plan = journal.conclude(ledger.seats, overflow, Ok(plan))?;
    plan.apply(market, wind_down);
    if plan.outcome.uncovered > 0 {
        ledger.header.debt_epoch = ledger.header.debt_epoch.wrapping_add(1);
    }
    Ok(Ok(plan.outcome))
}

/// The money a wind-down of `market` keeps: over every open seat, its collateral, the cash
/// of every bucket and every position's quote with its funding settled at its market's
/// index in `markets`, each position on `market` also valued at `wind_down.price`. Before
/// the start and after the last settlement the price adds nothing, since total long
/// equals total short, and this is the mark-free book value; in between no settlement
/// changes it (`docs/next-layout/02-money-margin-and-liquidation.md`, 2.2).
pub fn wound_down_value(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    markets: &[MarketRisk],
    market: usize,
    wind_down: &WindDown,
) -> EngineResult<i128> {
    let mut total = 0i128;
    for (at, stored) in seats.iter().enumerate() {
        if !stored.is_open() {
            continue;
        }
        let wide = wide_of(count(at)?, stored, overflow)?;
        total = add(total, i128::from(wide.seat.collateral))?;
        for cash in wide.overflow.cash {
            total = add(total, i128::from(cash))?;
        }
        for (held, slot) in wide.positions() {
            let risk = markets.get(held).ok_or(EngineError::MarketDataMissing)?;
            let mut settled = *slot;
            settle_slot(&mut settled, risk.funding_index)?;
            total = add(total, i128::from(settled.quote))?;
            if held == market {
                let at_price = mul(i128::from(settled.base), i128::from(wind_down.price))?;
                total = add(total, at_price)?;
            }
        }
    }
    Ok(total)
}
