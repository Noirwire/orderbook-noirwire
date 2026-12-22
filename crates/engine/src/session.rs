//! Market sessions: open, closed and reopening
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md` section 7).
//!
//! Everything here is pure. The stored session is a byte on the market's extension and its
//! risk row; the session in force is computed from it at the time of use and never stored.
//! The purpose table answers, for every purpose in every state, what may be done; it is data
//! so a test can print it and compare it with the contract row by row.

use crate::error::{EngineError, EngineResult};
use crate::state::{ORACLE_DISLOCATED, ORACLE_HEALTHY, STATUS_PAUSED};

/// Stored session code: trading as normal.
pub const SESSION_OPEN: u8 = 0;
/// Stored session code: the market is shut and its mark is frozen.
pub const SESSION_CLOSED: u8 = 1;
/// Stored session code: the market has reopened and only reduces until the oracle moves on.
pub const SESSION_REOPENING: u8 = 2;

/// Asset class of a market that never changes session.
pub const ASSET_CRYPTO: u8 = 0;
/// The highest asset class (stock 1, index 2, metal 3).
pub const ASSET_CLASS_MAX: u8 = 3;

/// The longest a closed market's frozen mark values a position, in seconds (7 days).
pub const CLOSED_VALUATION_MAX: i64 = 604_800;
/// Seconds after `funding_due` at which funding is stale for new exposure.
pub const FUNDING_GRACE: i64 = 900;

/// The largest `close_guard_bps` and `jump_band_bps`.
pub const MAX_SESSION_BPS: u16 = 5_000;
/// The longest reopening window, in seconds.
pub const MAX_REOPEN_WINDOW: u32 = 3_600;

const BPS_DENOMINATOR: u128 = 10_000;

/// The three sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Open,
    Closed,
    Reopening,
}

impl Session {
    pub const fn from_code(code: u8) -> Option<Session> {
        match code {
            SESSION_OPEN => Some(Session::Open),
            SESSION_CLOSED => Some(Session::Closed),
            SESSION_REOPENING => Some(Session::Reopening),
            _ => None,
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Session::Open => SESSION_OPEN,
            Session::Closed => SESSION_CLOSED,
            Session::Reopening => SESSION_REOPENING,
        }
    }
}

/// Why a session call or a purpose was refused. The names are the contract's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRefusal {
    /// 192: the market is closed or reopening and the purpose adds exposure or acts at a
    /// price that is not live.
    SessionClosed,
    /// The existing health, status and staleness rules refuse (`OracleDislocated`,
    /// `OracleIncident`, `StalePrice`, `MarketPaused`), whichever applies.
    ExistingRules,
    /// 274: a session setting is out of range.
    SessionParamsInvalid,
    /// 278: the market's asset class cannot change session.
    SessionNotAllowed,
    /// 279: the change of session is not one the table allows.
    SessionTransitionInvalid,
    /// 280: the market is paused or its feed is dislocated.
    ReopenRefused,
    /// 281: the observation is not newer than the frozen mark.
    ReopenNeedsFreshPrice,
}

/// The session fields of a market extension and its risk row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionFields {
    /// 0 crypto, 1 stock, 2 index, 3 metal.
    pub asset_class: u8,
    /// The stored session code.
    pub session: u8,
    /// Time of the last session change.
    pub session_changed_at: i64,
    /// End of the reopening window; 0 when not reopening.
    pub reopen_until: i64,
    /// Seconds of reopening.
    pub reopen_window: u32,
    /// The oldest mark, in seconds, a close may freeze.
    pub close_age_max: u32,
    /// The reopening gap accepted without an incident, in basis points.
    pub jump_band_bps: u16,
    /// Initial margin added on a closed market's positions, in basis points.
    pub close_guard_bps: u16,
}

/// The price fields of a market's risk row that a valuation reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PriceFields {
    /// Quote atoms per lot; 0 when no mark yet.
    pub mark: u64,
    pub publish_time: i64,
    pub max_price_age: u32,
    pub oracle_health: u8,
    /// 1 when `oracle_health` is not healthy.
    pub incident_open: u8,
}

/// RULES 7.3: the session in force. A reopening ends when its window has passed and the
/// mark was published after the reopening began.
pub fn effective_session(
    stored: Session,
    reopen_until: i64,
    session_changed_at: i64,
    publish_time: i64,
    now: i64,
) -> Session {
    if stored == Session::Reopening && now >= reopen_until && publish_time > session_changed_at {
        Session::Open
    } else {
        stored
    }
}

/// The age of a mark in seconds, or `None` when it is stamped after `now`.
pub fn mark_age(now: i64, publish_time: i64) -> Option<u64> {
    u64::try_from(now.checked_sub(publish_time)?).ok()
}

impl SessionFields {
    /// The stored session, or `InvalidMarketParams` for a code that is not one.
    pub fn stored(&self) -> EngineResult<Session> {
        Session::from_code(self.session).ok_or(EngineError::InvalidMarketParams)
    }

    /// The session in force for a mark published at `publish_time`.
    pub fn effective(&self, publish_time: i64, now: i64) -> EngineResult<Session> {
        Ok(effective_session(
            self.stored()?,
            self.reopen_until,
            self.session_changed_at,
            publish_time,
            now,
        ))
    }

    /// RULES 5.2 and 7.2: the settings are in range, against the market's `max_price_age`
    /// and `max_move_bps`.
    pub fn check_settings(
        &self,
        max_price_age: u32,
        max_move_bps: u16,
    ) -> Result<(), SessionRefusal> {
        let in_range = self.jump_band_bps >= 1
            && self.jump_band_bps <= MAX_SESSION_BPS
            && self.jump_band_bps >= max_move_bps
            && self.close_guard_bps <= MAX_SESSION_BPS
            && self.reopen_window >= 1
            && self.reopen_window <= MAX_REOPEN_WINDOW
            && self.close_age_max >= 1
            && self.close_age_max <= max_price_age;
        if in_range {
            Ok(())
        } else {
            Err(SessionRefusal::SessionParamsInvalid)
        }
    }

    fn can_change_session(&self) -> bool {
        self.asset_class > ASSET_CRYPTO && self.asset_class <= ASSET_CLASS_MAX
    }

    /// RULES 7.1: open or reopening to closed. The market must be of a class that has
    /// sessions, healthy, not paused, without an incident, with a mark no older than
    /// `close_age_max`.
    pub fn check_close(
        &self,
        price: &PriceFields,
        status: u8,
        now: i64,
    ) -> Result<(), SessionRefusal> {
        if !self.can_change_session() {
            return Err(SessionRefusal::SessionNotAllowed);
        }
        let from_ok = matches!(
            Session::from_code(self.session),
            Some(Session::Open | Session::Reopening)
        );
        let fresh = mark_age(now, price.publish_time)
            .is_some_and(|age| age <= u64::from(self.close_age_max));
        let clean = price.oracle_health == ORACLE_HEALTHY
            && price.incident_open == 0
            && status != STATUS_PAUSED;
        if from_ok && fresh && clean {
            Ok(())
        } else {
            Err(SessionRefusal::SessionTransitionInvalid)
        }
    }

    /// RULES 7.2: the stored change of an accepted close. The mark is not touched.
    pub fn apply_close(&mut self, now: i64) {
        self.session = SESSION_CLOSED;
        self.session_changed_at = now;
        self.reopen_until = 0;
    }

    /// RULES 7.2 step 4: after the oracle step, the market reopens only when its health is
    /// healthy; otherwise nothing changes and the call still succeeds. Returns whether it
    /// reopened.
    pub fn apply_reopening(&mut self, now: i64, health_after: u8) -> EngineResult<bool> {
        if health_after != ORACLE_HEALTHY {
            return Ok(false);
        }
        let until = now
            .checked_add(i64::from(self.reopen_window))
            .ok_or(EngineError::MathOverflow)?;
        self.session = SESSION_REOPENING;
        self.session_changed_at = now;
        self.reopen_until = until;
        Ok(true)
    }

    /// RULES 7.5: the price a seat's position in this market is valued at, if any.
    ///
    /// A live mark is healthy, fresh and read in an open effective session. A closed
    /// market's frozen mark values a position for at most `CLOSED_VALUATION_MAX` after the
    /// close; a reopening market's mark does once it was published at or after the
    /// reopening. A zero mark is never a price, and nothing values a position while the
    /// health is not healthy.
    pub fn valuation_mark(&self, price: &PriceFields, now: i64) -> Option<u64> {
        let session = self.effective(price.publish_time, now).ok()?;
        let healthy = price.oracle_health == ORACLE_HEALTHY && price.incident_open == 0;
        if price.mark == 0 || !healthy {
            return None;
        }
        let fresh = mark_age(now, price.publish_time)
            .is_some_and(|age| age <= u64::from(price.max_price_age));
        let held_since_close = mark_age(now, self.session_changed_at)
            .is_some_and(|age| age <= CLOSED_VALUATION_MAX.unsigned_abs());
        let usable = match session {
            Session::Open => fresh,
            Session::Closed => held_since_close,
            Session::Reopening => price.publish_time >= self.session_changed_at,
        };
        usable.then_some(price.mark)
    }
}

/// RULES 7.5: the initial margin rate of a position, in basis points: the market's, plus
/// the close guard while the effective session is closed or reopening.
pub fn initial_margin_bps(im_bps: u16, close_guard_bps: u16, session: Session) -> u32 {
    match session {
        Session::Open => u32::from(im_bps),
        Session::Closed | Session::Reopening => {
            u32::from(im_bps).saturating_add(u32::from(close_guard_bps))
        }
    }
}

/// RULES 7.5: initial margin in quote atoms of `notional`, rounded up, with the close guard
/// included while the session is closed or reopening.
pub fn guarded_initial_margin(
    notional: u128,
    im_bps: u16,
    close_guard_bps: u16,
    session: Session,
) -> EngineResult<u128> {
    let bps = u128::from(initial_margin_bps(im_bps, close_guard_bps, session));
    let scaled = notional.checked_mul(bps).ok_or(EngineError::MathOverflow)?;
    let floor = scaled
        .checked_div(BPS_DENOMINATOR)
        .ok_or(EngineError::MathOverflow)?;
    let exact = floor
        .checked_mul(BPS_DENOMINATOR)
        .ok_or(EngineError::MathOverflow)?
        == scaled;
    if exact {
        Ok(floor)
    } else {
        floor.checked_add(1).ok_or(EngineError::MathOverflow)
    }
}

/// RULES 7.4: funding is stale for new exposure at or after `funding_due + FUNDING_GRACE`.
pub fn funding_stale(now: i64, funding_due: i64) -> bool {
    now >= funding_due.saturating_add(FUNDING_GRACE)
}

/// RULES 7.6: a position change is a reduction under the unwind rule when it does not
/// grow the absolute position and does not flip its sign.
pub fn reduces_without_flip(before: i64, after: i64) -> bool {
    after.unsigned_abs() <= before.unsigned_abs() && (after == 0 || (after > 0) == (before > 0))
}

/// RULES 7.6: a fill in a closed or reopening market passes only when both
/// counterparties' positions pass `reduces_without_flip`.
pub fn unwind_fill_allowed(taker: (i64, i64), maker: (i64, i64)) -> bool {
    reduces_without_flip(taker.0, taker.1) && reduces_without_flip(maker.0, maker.1)
}

/// How a reopening observation compares with the frozen mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReopenPath {
    /// Within `max_move_bps`: the ordinary price step; the mark follows.
    Ordinary,
    /// Beyond `max_move_bps` and within `jump_band_bps`: accepted as the mark in one step.
    OneStep,
    /// Beyond `jump_band_bps`: the ordinary step opens an incident; the call succeeds and
    /// the session stays closed.
    Incident,
}

/// What a reopening call reads before it syncs the oracle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReopenRequest {
    pub status: u8,
    pub oracle_health: u8,
    pub frozen_mark: u64,
    pub frozen_publish_time: i64,
    pub observed_target: u64,
    pub observed_publish_time: i64,
    pub max_move_bps: u16,
}

impl SessionFields {
    /// RULES 7.2 steps 1 to 3: the market must be closed, not paused and not dislocated,
    /// the observation newer than the frozen mark, and the gap is compared by exact
    /// cross-product, never as a floored basis-point number. A frozen mark of zero has no
    /// gap to measure and takes the ordinary first-price path.
    pub fn plan_reopen(&self, request: &ReopenRequest) -> Result<ReopenPath, SessionRefusal> {
        if !self.can_change_session() {
            return Err(SessionRefusal::SessionNotAllowed);
        }
        if Session::from_code(self.session) != Some(Session::Closed) {
            return Err(SessionRefusal::SessionTransitionInvalid);
        }
        if request.status == STATUS_PAUSED || request.oracle_health == ORACLE_DISLOCATED {
            return Err(SessionRefusal::ReopenRefused);
        }
        if request.observed_publish_time <= request.frozen_publish_time {
            return Err(SessionRefusal::ReopenNeedsFreshPrice);
        }
        let scaled_gap = u128::from(request.frozen_mark.abs_diff(request.observed_target))
            .saturating_mul(BPS_DENOMINATOR);
        if request.frozen_mark == 0 {
            return Ok(ReopenPath::Ordinary);
        }
        let beyond = |band_bps: u16| {
            scaled_gap > u128::from(band_bps).saturating_mul(u128::from(request.frozen_mark))
        };
        Ok(if !beyond(request.max_move_bps) {
            ReopenPath::Ordinary
        } else if !beyond(self.jump_band_bps) {
            ReopenPath::OneStep
        } else {
            ReopenPath::Incident
        })
    }
}

/// Every purpose the contract's table of 7.6 lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    PlaceAddsExposure,
    PlaceReduces,
    Cancel,
    FillAsTaker,
    FillAsMaker,
    LiquidateThisMarket,
    LiquidateOtherMarket,
    Withdraw,
    FundOrDeposit,
    VaultValuation,
    EntryFire,
    ExitFire,
    MoveIsolatedIn,
    MoveIsolatedOut,
    FundingStep,
    SyncPrice,
}

/// The cases the table names that are neither a plain allow nor a plain refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    /// Only a reduction under the unwind rule; a maker whose fill would grow its exposure
    /// is released and the match continues.
    UnwindOnly,
    /// Only reductions.
    ReductionsOnly,
    /// Allowed unless funding is stale (7.4); a stale market releases a growing maker.
    UnlessFundingStale,
    /// Allowed, each leg here valued at `valuation_mark`, with the close guard in initial
    /// margin where an initial requirement is computed.
    AtValuationMark,
    /// Allowed only if every leg has a `valuation_mark`; otherwise refused, and for a
    /// liquidation the unconditional liquidation guarantee is withdrawn for that seat.
    OnlyWithValuationMark,
    /// Allowed only with a synced healthy mark published after the reopening, and the
    /// order's own price bound.
    NeedsFreshSyncedMark,
    /// Refused while the vault holds a position in this market.
    RefusedWhileHolding,
    /// No step runs and the index does not move.
    Suspended,
}

/// The answer for one purpose in one state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allowed,
    Refused(SessionRefusal),
    Special(Special),
}

/// One row of the table of 7.6: the contract's four columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub purpose: Purpose,
    pub closed: Answer,
    pub reopening: Answer,
    pub open: Answer,
    pub incident: Answer,
}

/// What the table is asked about: the session in force and whether the market has an
/// incident (`oracle_health` not healthy, or a stale feed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketState {
    pub session: Session,
    pub incident: bool,
}

const ALLOWED: Answer = Answer::Allowed;
const CLOSED: Answer = Answer::Refused(SessionRefusal::SessionClosed);
const RULES: Answer = Answer::Refused(SessionRefusal::ExistingRules);
const UNWIND: Answer = Answer::Special(Special::UnwindOnly);
const REDUCTIONS: Answer = Answer::Special(Special::ReductionsOnly);
const FUNDING_GATED: Answer = Answer::Special(Special::UnlessFundingStale);
const VALUATED: Answer = Answer::Special(Special::AtValuationMark);
const NEEDS_VALUATION: Answer = Answer::Special(Special::OnlyWithValuationMark);
const NEEDS_FRESH_MARK: Answer = Answer::Special(Special::NeedsFreshSyncedMark);
const HOLDING: Answer = Answer::Special(Special::RefusedWhileHolding);
const SUSPENDED: Answer = Answer::Special(Special::Suspended);

const fn row(
    purpose: Purpose,
    closed: Answer,
    reopening: Answer,
    open: Answer,
    incident: Answer,
) -> Row {
    Row {
        purpose,
        closed,
        reopening,
        open,
        incident,
    }
}

/// RULES 7.6: the table, one row per purpose.
pub const PURPOSE_TABLE: [Row; 16] = [
    row(
        Purpose::PlaceAddsExposure,
        CLOSED,
        CLOSED,
        FUNDING_GATED,
        RULES,
    ),
    row(Purpose::PlaceReduces, UNWIND, UNWIND, ALLOWED, ALLOWED),
    row(Purpose::Cancel, ALLOWED, ALLOWED, ALLOWED, ALLOWED),
    row(Purpose::FillAsTaker, UNWIND, UNWIND, ALLOWED, REDUCTIONS),
    row(
        Purpose::FillAsMaker,
        UNWIND,
        UNWIND,
        FUNDING_GATED,
        REDUCTIONS,
    ),
    row(Purpose::LiquidateThisMarket, CLOSED, CLOSED, ALLOWED, RULES),
    row(
        Purpose::LiquidateOtherMarket,
        VALUATED,
        VALUATED,
        ALLOWED,
        NEEDS_VALUATION,
    ),
    row(
        Purpose::Withdraw,
        VALUATED,
        VALUATED,
        ALLOWED,
        NEEDS_VALUATION,
    ),
    row(Purpose::FundOrDeposit, ALLOWED, ALLOWED, ALLOWED, ALLOWED),
    row(Purpose::VaultValuation, HOLDING, CLOSED, ALLOWED, RULES),
    row(Purpose::EntryFire, CLOSED, CLOSED, FUNDING_GATED, RULES),
    row(Purpose::ExitFire, CLOSED, NEEDS_FRESH_MARK, ALLOWED, RULES),
    row(Purpose::MoveIsolatedIn, CLOSED, CLOSED, ALLOWED, RULES),
    row(
        Purpose::MoveIsolatedOut,
        VALUATED,
        VALUATED,
        ALLOWED,
        NEEDS_VALUATION,
    ),
    row(Purpose::FundingStep, SUSPENDED, SUSPENDED, ALLOWED, RULES),
    row(Purpose::SyncPrice, CLOSED, ALLOWED, ALLOWED, ALLOWED),
];

fn reduction_purpose(purpose: Purpose) -> bool {
    matches!(
        purpose,
        Purpose::PlaceReduces | Purpose::FillAsTaker | Purpose::FillAsMaker
    )
}

/// RULES 7.6: the answer for `purpose` in `state`. Every purpose has one in every state.
///
/// While a market has an incident the incident column answers, except that a reduction in
/// a closed or reopening market still passes through the unwind rule: the incident column
/// would otherwise let a reduction at a stale price build exposure on the other side.
pub fn answer(purpose: Purpose, state: MarketState) -> Answer {
    let Some(found) = PURPOSE_TABLE.iter().find(|row| row.purpose == purpose) else {
        return Answer::Refused(SessionRefusal::ExistingRules);
    };
    let by_session = match state.session {
        Session::Closed => found.closed,
        Session::Reopening => found.reopening,
        Session::Open => found.open,
    };
    let unwinding = state.session != Session::Open && reduction_purpose(purpose);
    if state.incident && !unwinding {
        found.incident
    } else {
        by_session
    }
}
