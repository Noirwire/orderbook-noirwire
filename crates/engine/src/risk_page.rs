//! Risk pages and the rows in them, over caller-provided byte slices.
//!
//! `docs/next-layout/05-markets-risk-funding-and-sessions.md`. A page is the
//! whole 800-byte account: 16 bytes of common header that this module never touches, a
//! 16-byte page header, and 8 rows of 96 bytes. Page `p` row `r` is market id
//! `8 * p + r`, so 7 pages cover the 56 market ids. A row is the small per-market
//! record that margin, liquidation and withdrawal read instead of loading whole market
//! accounts. Every integer is little-endian and every u64 and i64 sits at an offset
//! that is a multiple of 8 from the start of the page.
//!
//! Every offset is bounds-checked: bytes that are too short, or that contradict the
//! layout, return `RiskPageCorrupt` and never panic. A refused call changes nothing in
//! the page bytes. `read_risk_rows` is the single reader of rows.

use crate::bytes::{get_array, put as put_bytes};
use crate::error::{EngineError, EngineResult};
use crate::loss::RowWait;
use crate::margin::MarketRisk;
use crate::session::SESSION_CLOSED;
use crate::sizing::{group_of, Exposure, GROUPS};
use crate::state::{BookHeader, MarketParams, Price, MARKET_IDS, STATUS_PAUSED};

/// Pages that together cover every market id.
pub const RISK_PAGES: usize = 7;
pub const RISK_ROWS_PER_PAGE: usize = 8;
/// Market ids a risk table covers.
pub const RISK_MARKETS: usize = RISK_PAGES * RISK_ROWS_PER_PAGE;
/// The length of a page account: 32 header bytes and 8 rows.
pub const RISK_PAGE_SIZE: usize = 800;
pub const RISK_ROW_SIZE: usize = 96;

const PAGE_AT: usize = 16;
const PRESENT_AT: usize = 17;
const WIDE_AT: usize = 18;
const PAD_AT: usize = 22;
const PAD_END: usize = 24;
const WRITTEN_AT: usize = 24;
const ROWS_AT: usize = 32;

const MARK_AT: usize = 0;
const PUBLISH_TIME_AT: usize = 8;
const SHORTFALL_AT: usize = 16;
const FUNDING_INDEX_AT: usize = 24;
const REOPEN_UNTIL_AT: usize = 32;
const SESSION_CHANGED_AT: usize = 40;
const MAX_PRICE_AGE_AT: usize = 48;
const IM_BPS_AT: usize = 52;
const MM_BPS_AT: usize = 54;
const CLOSE_GUARD_AT: usize = 56;
const KIND_AT: usize = 58;
const STATUS_AT: usize = 59;
const HEALTH_AT: usize = 60;
const SESSION_AT: usize = 61;
const INCIDENT_AT: usize = 62;
const ASSET_CLASS_AT: usize = 63;
const OPEN_INTEREST_CAP_AT: usize = 64;
const LIQ_PENALTY_AT: usize = 72;
const LOSS_CAPPED_AT: usize = 74;
const DEBT_WAITS_AT: usize = 75;
const WOUND_DOWN_AT: usize = 76;
const OWING_AT: usize = 77;
const RESERVED_AT: usize = 78;
const RESERVED_END: usize = 80;
const INSURANCE_SPENT_AT: usize = 80;
const SETTLED_AT: usize = 88;

const KIND_SPOT_BYTE: u8 = 1;
const KIND_PERP_BYTE: u8 = 2;
const SESSION_MAX: u8 = 2;
const HEALTHY: u8 = 0;

/// Seconds a market must act in one stretch before its `owing` mark lapses
/// (`docs/next-layout/08-loss-bounds.md`, 4.5).
pub const OWING_LAPSE: i64 = 900;

const _: () = assert!(ROWS_AT + RISK_ROWS_PER_PAGE * RISK_ROW_SIZE == RISK_PAGE_SIZE);
const _: () = assert!(RISK_ROW_SIZE % 8 == 0 && ROWS_AT % 8 == 0 && RISK_PAGES <= 7);
const _: () = assert!(RISK_MARKETS <= u64::BITS as usize);
const _: () = assert!(RISK_MARKETS == MARKET_IDS);
/// A page holds as many rows as a byte has bits, so page `p` is byte `p` of a mask.
const _: () = assert!(RISK_ROWS_PER_PAGE == u8::BITS as usize);

/// The risk fields of one market, as a row holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RiskRow {
    /// `Price.price`, quote atoms per lot; 0 when no mark yet.
    pub mark: u64,
    pub publish_time: i64,
    pub uncovered_shortfall: u64,
    pub funding_index: i64,
    pub reopen_until: i64,
    pub session_changed_at: i64,
    pub max_price_age: u32,
    pub im_bps: u16,
    pub mm_bps: u16,
    pub close_guard_bps: u16,
    /// 1 spot, 2 perp.
    pub kind: u8,
    pub status: u8,
    pub oracle_health: u8,
    /// The stored session: 0, 1 or 2.
    pub session: u8,
    /// 1 exactly when `oracle_health` is not healthy.
    pub incident_open: u8,
    pub asset_class: u8,
    /// The market's open interest cap in lots and its liquidation penalty, which the
    /// sizing check of every other market reads (`docs/next-layout/08-loss-bounds.md`,
    /// 2.5).
    pub open_interest_cap: u64,
    pub liq_penalty_bps: u16,
    /// 1 while the market records a shortfall a liquidation recorded under its group's
    /// cap, which a cover then pays from the fee seat alone until the admin clears it
    /// (`docs/next-layout/08-loss-bounds.md`, 3.1); else 0.
    pub loss_capped: u8,
    /// 1 from when a takeover or a wind-down's settlement left an account a debt only legs
    /// whose mark may not act carry, one of them on this market, until a write finds this
    /// market's mark may act (`stamped`), which profit waits on
    /// (`docs/next-layout/08-loss-bounds.md`, 4.5); else 0.
    pub debt_waits: u8,
    /// 1 once the market is wound down, its mark then the price it settles at, which
    /// `mirrored` keeps (`docs/next-layout/08-loss-bounds.md`, 2.5); else 0.
    pub wound_down: u8,
    /// 1 from when a takeover or a wind-down's settlement left an account below zero while
    /// it held a leg on this market that may act (`owed`), or a write let a market with a
    /// debt mark act (`stamped`), until a write finds the market acting `OWING_LAPSE`
    /// after `settled_at`. While it is set the market is unsettled at every moment its
    /// mark may not act (`is_unsettled_at`), and `mirrored` keeps it
    /// (`docs/next-layout/08-loss-bounds.md`, 4.5); else 0.
    pub owing: u8,
    /// What the insurance seat has paid toward this market's shortfalls since the admin
    /// last cleared it (08, 3.1). No market account holds it or `loss_capped`, so
    /// `mirrored` keeps both.
    pub insurance_spent: u64,
    /// The last time a write found this market unsettled, before or after the write, or
    /// armed its `owing` mark (08, 4.2). `stamped` and `owed` set it; it never moves back.
    pub settled_at: i64,
}

/// The page header, without the common rollup header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiskPageHeader {
    /// 0..=6.
    pub page: u8,
    /// Bit `r` is set when row `r` holds a created market.
    pub present: u8,
    /// The last time a write of one of the page's rows found a record on it or left one, or
    /// armed an `owing` mark or wrote it again in the arming's second (`RiskRow::stamps_page`),
    /// in Unix seconds, written only while the group wait is on (`PageStamp`); 0 when never
    /// (`docs/next-layout/08-loss-bounds.md`, 4.2).
    pub wide_at: u32,
    /// Rollup time of the last write to any row.
    pub written_at: i64,
}

/// Whether a row write stamps its page's `wide_at`: the group wait's gate as the call
/// reads it. Off, no page byte moves, so an earlier build still reads every page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageStamp {
    #[default]
    Off,
    On,
}

/// Up to 56 rows indexed by market id, filled by `read_risk_rows`. A row is readable
/// only while its bit is set in `present`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiskTable {
    present: u64,
    rows: [RiskRow; RISK_MARKETS],
}

impl RiskTable {
    pub const EMPTY: RiskTable = RiskTable {
        present: 0,
        rows: [RiskRow {
            mark: 0,
            publish_time: 0,
            uncovered_shortfall: 0,
            funding_index: 0,
            reopen_until: 0,
            session_changed_at: 0,
            max_price_age: 0,
            im_bps: 0,
            mm_bps: 0,
            close_guard_bps: 0,
            kind: 0,
            status: 0,
            oracle_health: 0,
            session: 0,
            incident_open: 0,
            asset_class: 0,
            open_interest_cap: 0,
            liq_penalty_bps: 0,
            loss_capped: 0,
            debt_waits: 0,
            wound_down: 0,
            owing: 0,
            insurance_spent: 0,
            settled_at: 0,
        }; RISK_MARKETS],
    };

    /// The market ids that hold a row, as a mask.
    pub const fn present(&self) -> u64 {
        self.present
    }

    /// The row of `market_id`; `RiskRowMissing` when it was not read.
    pub fn get(&self, market_id: u8) -> EngineResult<&RiskRow> {
        let id = usize::from(market_id);
        if id >= RISK_MARKETS
            || self.present.checked_shr(u32::from(market_id)).unwrap_or(0) & 1 == 0
        {
            return Err(EngineError::RiskRowMissing);
        }
        self.rows.get(id).ok_or(EngineError::RiskRowMissing)
    }
}

/// The page and the row within it that hold `market_id`; `None` past the last market.
pub const fn risk_location(market_id: u8) -> Option<(u8, u8)> {
    if (market_id as usize) < RISK_MARKETS {
        Some((market_id / 8, market_id % 8))
    } else {
        None
    }
}

/// The bit of `market_id` in a mask of market ids; `None` past the last market, so no
/// shift by an id ever overflows.
pub const fn market_bit(market_id: u8) -> Option<u64> {
    if (market_id as usize) < RISK_MARKETS {
        Some(1u64 << market_id)
    } else {
        None
    }
}

/// Whether `mask` names `market_id`. An id past the last market is never named, whatever
/// the mask's high bits hold.
pub const fn has_market(mask: u64, market_id: u8) -> bool {
    match market_bit(market_id) {
        Some(bit) => mask & bit != 0,
        None => false,
    }
}

/// The pages that hold the rows of the markets in `markets`, bit `p` for page `p`. Bits
/// past the last market name no page.
pub fn risk_pages_of(markets: u64) -> u8 {
    let mut pages = 0u8;
    for (page, rows) in markets.to_le_bytes().iter().take(RISK_PAGES).enumerate() {
        if *rows != 0 {
            pages |= u32::try_from(page)
                .ok()
                .and_then(|page| 1u8.checked_shl(page))
                .unwrap_or(0);
        }
    }
    pages
}

fn corrupt<T>() -> EngineResult<T> {
    Err(EngineError::RiskPageCorrupt)
}

fn read_u8(bytes: &[u8], at: usize) -> EngineResult<u8> {
    bytes.get(at).copied().ok_or(EngineError::RiskPageCorrupt)
}

fn read_array<const N: usize>(bytes: &[u8], at: usize) -> EngineResult<[u8; N]> {
    get_array(bytes, at).ok_or(EngineError::RiskPageCorrupt)
}

fn read_u16(bytes: &[u8], at: usize) -> EngineResult<u16> {
    Ok(u16::from_le_bytes(read_array(bytes, at)?))
}

fn read_u32(bytes: &[u8], at: usize) -> EngineResult<u32> {
    Ok(u32::from_le_bytes(read_array(bytes, at)?))
}

fn read_u64(bytes: &[u8], at: usize) -> EngineResult<u64> {
    Ok(u64::from_le_bytes(read_array(bytes, at)?))
}

fn read_i64(bytes: &[u8], at: usize) -> EngineResult<i64> {
    Ok(i64::from_le_bytes(read_array(bytes, at)?))
}

fn put(bytes: &mut [u8], at: usize, value: &[u8]) -> EngineResult<()> {
    put_bytes(bytes, at, value).ok_or(EngineError::RiskPageCorrupt)
}

fn all_zero(bytes: &[u8], from: usize, to: usize) -> EngineResult<bool> {
    Ok(bytes
        .get(from..to)
        .ok_or(EngineError::RiskPageCorrupt)?
        .iter()
        .all(|byte| *byte == 0))
}

fn row_window(row: u8) -> EngineResult<(usize, usize)> {
    let start = usize::from(row)
        .checked_mul(RISK_ROW_SIZE)
        .and_then(|offset| offset.checked_add(ROWS_AT))
        .ok_or(EngineError::RiskPageCorrupt)?;
    let end = start
        .checked_add(RISK_ROW_SIZE)
        .ok_or(EngineError::RiskPageCorrupt)?;
    Ok((start, end))
}

impl RiskRow {
    /// This row with every field a market account holds set from that market's own
    /// accounts: its settings, its price and its book's header. The fields only an
    /// extension record holds (reopening, session, close guard, asset class) keep the
    /// values the row had, and a wound-down row keeps its mark and publish time, which
    /// pin its settlement price whatever the feed holds. Refused when a value does not fit
    /// a row or the market's kind is neither spot nor perp.
    pub fn mirrored(
        self,
        params: &MarketParams,
        price: &Price,
        book: &BookHeader,
    ) -> EngineResult<RiskRow> {
        let (mark, publish_time) = if self.wound_down == 1 {
            (self.mark, self.publish_time)
        } else {
            (price.price, price.publish_time)
        };
        let row = RiskRow {
            mark,
            publish_time,
            uncovered_shortfall: params.uncovered_shortfall,
            funding_index: book.funding_index,
            max_price_age: u32::try_from(params.max_price_age)
                .map_err(|_| EngineError::RiskPageCorrupt)?,
            im_bps: params.im_bps,
            mm_bps: params.mm_bps,
            kind: params.kind,
            status: params.status,
            oracle_health: params.oracle_health,
            incident_open: u8::from(params.oracle_health != HEALTHY),
            open_interest_cap: params.open_interest_cap,
            liq_penalty_bps: params.liq_penalty_bps,
            ..self
        };
        row.check()?;
        Ok(row)
    }

    /// What the sizing check reads of this row: its group, mark, cap and penalty.
    pub fn exposure(&self) -> EngineResult<Exposure> {
        Ok(Exposure {
            group: group_of(self.asset_class)?,
            mark: self.mark,
            open_interest_cap: self.open_interest_cap,
            liq_penalty_bps: self.liq_penalty_bps,
        })
    }

    /// Whether this row is a perp market's.
    pub const fn is_perp(&self) -> bool {
        self.kind == KIND_PERP_BYTE
    }

    /// Whether the market is unsettled by what the row stores: its incident is open or it
    /// holds a record (`has_record`).
    pub const fn is_unsettled(&self) -> bool {
        self.incident_open != 0 || self.has_record()
    }

    /// Whether the row stores a record: a shortfall, or a debt that waits on its open.
    pub const fn has_record(&self) -> bool {
        self.uncovered_shortfall != 0 || self.debt_waits != 0
    }

    /// Whether the market holds a record at `now`, read at that moment: `has_record`, or an
    /// `owing` mark while the mark may not act, whose debt is then as unbooked as a debt
    /// mark's (`docs/next-layout/08-loss-bounds.md`, 4.2).
    pub fn has_record_at(&self, now: i64) -> bool {
        self.has_record() || (self.owing == 1 && !self.may_act(now))
    }

    /// Whether this row, written over `stored` at `now` before `stamped` runs, stamps its
    /// page's `wide_at` (`docs/next-layout/08-loss-bounds.md`, 4.2): `stored` holds a record
    /// at `now`, or this row does once stamped against `stored`, or this row carries an
    /// `owing` mark stamped at `now`, as the arming (`owed`) and every write in its second
    /// do. So every seat waits from the moment an unbooked debt is known.
    ///
    /// Each of these writes leaves `settled_at` at `now`, so a page is stamped no later than
    /// the `settled_at` of the row that stamped it, and the group wait never holds a seat
    /// the exchange-wide wait lets out. The record is read on the stamped row because a
    /// pausing write past the lapse holds a record before `stamped` runs and none after:
    /// `stamped` ends the mark there, as the lapse does, and leaves `settled_at` where it
    /// was, so that write does not stamp.
    pub fn stamps_page(&self, stored: &RiskRow, now: i64) -> bool {
        stored.has_record_at(now)
            || self.stamped(stored, now).has_record_at(now)
            || (self.owing == 1 && self.settled_at >= now)
    }

    /// Whether the market's mark may act at `now`: its session open, its status not paused,
    /// its health healthy, its market not wound down and its mark fresh.
    pub fn may_act(&self, now: i64) -> bool {
        self.session != SESSION_CLOSED
            && self.status != STATUS_PAUSED
            && self.oracle_health == HEALTHY
            && self.wound_down == 0
            && self.market_risk().is_fresh(now)
    }

    /// Whether the market is unsettled at `now`, read at that moment: `is_unsettled`, or
    /// an `owing` mark while the mark may not act (`docs/next-layout/08-loss-bounds.md`,
    /// 4.5). A feed that stops writes nothing, so only a read at the moment sees it.
    pub fn is_unsettled_at(&self, now: i64) -> bool {
        self.is_unsettled() || (self.owing == 1 && !self.may_act(now))
    }

    /// This row with its `owing` mark armed at `now`, which stamps `settled_at` so the
    /// profit wait runs from the arming (`docs/next-layout/08-loss-bounds.md`, 4.5).
    pub fn owed(self, now: i64) -> RiskRow {
        RiskRow {
            owing: 1,
            settled_at: self.settled_at.max(now),
            ..self
        }
    }

    /// This row, about to replace `stored`, with `settled_at` at `now` when the market is
    /// unsettled at `now` in either (`is_unsettled_at`), and else the later of the two
    /// stamps: the last moment a write saw the market unsettled or armed its `owing` mark,
    /// which every later write keeps (`docs/next-layout/08-loss-bounds.md`, 4.2). A row whose
    /// mark may act at `now` loses its `debt_waits` and carries it as `owing` instead, and
    /// the `owing` mark lapses at a write that finds `stored` already acting `OWING_LAPSE`
    /// after that stamp (4.5). Every return to acting finds `stored` unsettled and stamps
    /// `now`, so the lapse counts from the latest one.
    pub fn stamped(self, stored: &RiskRow, now: i64) -> RiskRow {
        let may_act = self.may_act(now);
        let debt_waits = if may_act { 0 } else { self.debt_waits };
        let carried = self.owing | u8::from(self.debt_waits != 0 && may_act);
        let since = stored.settled_at.max(self.settled_at);
        let lapsed = stored.may_act(now) && now.saturating_sub(since) >= OWING_LAPSE;
        let owing = if lapsed { 0 } else { carried };
        let row = RiskRow {
            debt_waits,
            owing,
            ..self
        };
        let unsettled = stored.is_unsettled_at(now) || row.is_unsettled_at(now);
        RiskRow {
            settled_at: if unsettled { now } else { since },
            ..row
        }
    }

    /// What margin reads of this row, with no planned gap.
    pub fn market_risk(&self) -> MarketRisk {
        MarketRisk {
            is_perp: self.kind == KIND_PERP_BYTE,
            mark: self.mark,
            publish_time: self.publish_time,
            max_price_age: i64::from(self.max_price_age),
            funding_index: self.funding_index,
            uncovered_shortfall: self.uncovered_shortfall,
            im_bps: self.im_bps,
            mm_bps: self.mm_bps,
            oracle_health: self.oracle_health,
            session: self.session,
            session_changed_at: self.session_changed_at,
            gap_bps: 0,
            wound_down: self.wound_down == 1,
        }
    }

    /// `market_risk` with the planned gap of the row's group taken from `gaps`, each
    /// group's gap in basis points; 0 for a row of no group.
    pub fn market_risk_gapped(&self, gaps: &[u16; GROUPS]) -> MarketRisk {
        let gap_bps = group_of(self.asset_class)
            .ok()
            .and_then(|group| gaps.get(group))
            .copied()
            .unwrap_or(0);
        MarketRisk {
            gap_bps,
            ..self.market_risk()
        }
    }

    /// The values a row may hold: a known kind, a stored session of 0 to 2, flags of 0 or
    /// 1, and an incident flag that agrees with the health.
    fn check(&self) -> EngineResult<()> {
        let kind_known = self.kind == KIND_SPOT_BYTE || self.kind == KIND_PERP_BYTE;
        let incident = u8::from(self.oracle_health != HEALTHY);
        let flags_known = self.session <= SESSION_MAX
            && self.loss_capped <= 1
            && self.debt_waits <= 1
            && self.wound_down <= 1
            && self.owing <= 1;
        if kind_known && flags_known && self.incident_open == incident {
            Ok(())
        } else {
            corrupt()
        }
    }

    /// Decodes the 96 bytes of one row. Bytes that break the layout, or that hold a
    /// value a row never holds, are `RiskPageCorrupt`.
    pub fn decode(bytes: &[u8]) -> EngineResult<RiskRow> {
        if bytes.len() != RISK_ROW_SIZE || !all_zero(bytes, RESERVED_AT, RESERVED_END)? {
            return corrupt();
        }
        let row = RiskRow {
            mark: read_u64(bytes, MARK_AT)?,
            publish_time: read_i64(bytes, PUBLISH_TIME_AT)?,
            uncovered_shortfall: read_u64(bytes, SHORTFALL_AT)?,
            funding_index: read_i64(bytes, FUNDING_INDEX_AT)?,
            reopen_until: read_i64(bytes, REOPEN_UNTIL_AT)?,
            session_changed_at: read_i64(bytes, SESSION_CHANGED_AT)?,
            max_price_age: read_u32(bytes, MAX_PRICE_AGE_AT)?,
            im_bps: read_u16(bytes, IM_BPS_AT)?,
            mm_bps: read_u16(bytes, MM_BPS_AT)?,
            close_guard_bps: read_u16(bytes, CLOSE_GUARD_AT)?,
            kind: read_u8(bytes, KIND_AT)?,
            status: read_u8(bytes, STATUS_AT)?,
            oracle_health: read_u8(bytes, HEALTH_AT)?,
            session: read_u8(bytes, SESSION_AT)?,
            incident_open: read_u8(bytes, INCIDENT_AT)?,
            asset_class: read_u8(bytes, ASSET_CLASS_AT)?,
            open_interest_cap: read_u64(bytes, OPEN_INTEREST_CAP_AT)?,
            liq_penalty_bps: read_u16(bytes, LIQ_PENALTY_AT)?,
            loss_capped: read_u8(bytes, LOSS_CAPPED_AT)?,
            debt_waits: read_u8(bytes, DEBT_WAITS_AT)?,
            wound_down: read_u8(bytes, WOUND_DOWN_AT)?,
            owing: read_u8(bytes, OWING_AT)?,
            insurance_spent: read_u64(bytes, INSURANCE_SPENT_AT)?,
            settled_at: read_i64(bytes, SETTLED_AT)?,
        };
        row.check()?;
        Ok(row)
    }

    /// Writes the row into 96 bytes, zeroing the reserved tail. Refuses a row whose
    /// values `decode` would refuse, and then changes nothing.
    pub fn encode(&self, bytes: &mut [u8]) -> EngineResult<()> {
        self.check()?;
        if bytes.len() != RISK_ROW_SIZE {
            return corrupt();
        }
        put(bytes, MARK_AT, &self.mark.to_le_bytes())?;
        put(bytes, PUBLISH_TIME_AT, &self.publish_time.to_le_bytes())?;
        put(bytes, SHORTFALL_AT, &self.uncovered_shortfall.to_le_bytes())?;
        put(bytes, FUNDING_INDEX_AT, &self.funding_index.to_le_bytes())?;
        put(bytes, REOPEN_UNTIL_AT, &self.reopen_until.to_le_bytes())?;
        put(
            bytes,
            SESSION_CHANGED_AT,
            &self.session_changed_at.to_le_bytes(),
        )?;
        put(bytes, MAX_PRICE_AGE_AT, &self.max_price_age.to_le_bytes())?;
        put(bytes, IM_BPS_AT, &self.im_bps.to_le_bytes())?;
        put(bytes, MM_BPS_AT, &self.mm_bps.to_le_bytes())?;
        put(bytes, CLOSE_GUARD_AT, &self.close_guard_bps.to_le_bytes())?;
        put(
            bytes,
            KIND_AT,
            &[
                self.kind,
                self.status,
                self.oracle_health,
                self.session,
                self.incident_open,
                self.asset_class,
            ],
        )?;
        put(
            bytes,
            OPEN_INTEREST_CAP_AT,
            &self.open_interest_cap.to_le_bytes(),
        )?;
        put(bytes, LIQ_PENALTY_AT, &self.liq_penalty_bps.to_le_bytes())?;
        put(bytes, LOSS_CAPPED_AT, &[self.loss_capped])?;
        put(bytes, DEBT_WAITS_AT, &[self.debt_waits])?;
        put(bytes, WOUND_DOWN_AT, &[self.wound_down])?;
        put(bytes, OWING_AT, &[self.owing])?;
        bytes
            .get_mut(RESERVED_AT..RESERVED_END)
            .ok_or(EngineError::RiskPageCorrupt)?
            .fill(0);
        put(
            bytes,
            INSURANCE_SPENT_AT,
            &self.insurance_spent.to_le_bytes(),
        )?;
        put(bytes, SETTLED_AT, &self.settled_at.to_le_bytes())
    }
}

/// Reads and checks the page header: the length, the zero pad after `wide_at` (bytes 22
/// and 23), a page number below 7 and a present byte whose bits are all rows of the page.
pub fn page_header(page_bytes: &[u8]) -> EngineResult<RiskPageHeader> {
    if page_bytes.len() != RISK_PAGE_SIZE || !all_zero(page_bytes, PAD_AT, PAD_END)? {
        return corrupt();
    }
    let page = read_u8(page_bytes, PAGE_AT)?;
    if usize::from(page) >= RISK_PAGES {
        return corrupt();
    }
    Ok(RiskPageHeader {
        page,
        present: read_u8(page_bytes, PRESENT_AT)?,
        wide_at: read_u32(page_bytes, WIDE_AT)?,
        written_at: read_i64(page_bytes, WRITTEN_AT)?,
    })
}

impl PageStamp {
    /// After a call wrote `written` over `stored`, a row of the page in `page_bytes`, at
    /// `now`: when the stamp is on and the write stamps its page (`RiskRow::stamps_page`,
    /// `written` read before `stamped`), raises the page's `wide_at` to `now`; else no byte
    /// moves.
    pub fn apply(
        self,
        page_bytes: &mut [u8],
        stored: &RiskRow,
        written: &RiskRow,
        now: i64,
    ) -> EngineResult<()> {
        if self == PageStamp::Off || !written.stamps_page(stored, now) {
            return Ok(());
        }
        let at = u32::try_from(now.max(0)).unwrap_or(u32::MAX);
        let wide_at = page_header(page_bytes)?.wide_at.max(at);
        put(page_bytes, WIDE_AT, &wide_at.to_le_bytes())
    }
}

/// Turns `page_bytes` into the empty page `page`: no row present, every row zero. The
/// 16 common header bytes are left alone.
pub fn init_page(page_bytes: &mut [u8], page: u8) -> EngineResult<()> {
    if page_bytes.len() != RISK_PAGE_SIZE || usize::from(page) >= RISK_PAGES {
        return corrupt();
    }
    page_bytes
        .get_mut(PAGE_AT..RISK_PAGE_SIZE)
        .ok_or(EngineError::RiskPageCorrupt)?
        .fill(0);
    put(page_bytes, PAGE_AT, &[page])
}

/// The page header of `page_bytes` checked to be the page that holds `market_id`, and
/// the row of the market within it.
fn locate(page_bytes: &[u8], market_id: u8) -> EngineResult<(RiskPageHeader, u8)> {
    let (page, row) = risk_location(market_id).ok_or(EngineError::RiskRowMissing)?;
    let header = page_header(page_bytes)?;
    if header.page != page {
        return Err(EngineError::RiskPageMismatch);
    }
    Ok((header, row))
}

/// The row of `market_id` in its page. `RiskRowMissing` when the market id is past the
/// last market or its present bit is clear; `RiskPageMismatch` when the page is not the
/// one that holds the market.
pub fn row(page_bytes: &[u8], market_id: u8) -> EngineResult<RiskRow> {
    let (header, row) = locate(page_bytes, market_id)?;
    if header.present.checked_shr(u32::from(row)).unwrap_or(0) & 1 == 0 {
        return Err(EngineError::RiskRowMissing);
    }
    let (start, end) = row_window(row)?;
    RiskRow::decode(
        page_bytes
            .get(start..end)
            .ok_or(EngineError::RiskPageCorrupt)?,
    )
}

/// Mirrors a market's risk fields into its row: encodes `values`, sets the present
/// bit and stamps `written_at`. Refused values and refused pages change nothing.
pub fn write_row(
    page_bytes: &mut [u8],
    market_id: u8,
    values: &RiskRow,
    now: i64,
) -> EngineResult<()> {
    let (header, row) = locate(page_bytes, market_id)?;
    values.check()?;
    let bit = 1u8.checked_shl(u32::from(row)).unwrap_or(0);
    let present = header.present | bit;
    let (start, end) = row_window(row)?;
    values.encode(
        page_bytes
            .get_mut(start..end)
            .ok_or(EngineError::RiskPageCorrupt)?,
    )?;
    put(page_bytes, PRESENT_AT, &[present])?;
    put(page_bytes, WRITTEN_AT, &now.to_le_bytes())
}

/// The single reader of rows: the rows of exactly the markets in `needed`.
///
/// `pages[p]` is page `p` or `None` when the transaction did not pass it; more than 7
/// entries is `RiskPageMismatch`. Every page that is passed must name its own position
/// (a page in the wrong place, or one passed twice, disagrees with its position) and
/// its present byte must equal that page's slice of `created_mask`. A needed market
/// whose page is not passed is `RiskPageMismatch`; a needed market that is not created
/// has no row and is `RiskRowMissing`. `out` holds the rows afterward; on a refusal it
/// holds none.
pub fn read_risk_rows(
    pages: &[Option<&[u8]>],
    created_mask: u64,
    needed: u64,
    out: &mut RiskTable,
) -> EngineResult<()> {
    out.present = 0;
    let read = each_risk_row(pages, created_mask, needed, |market, decoded| {
        if let Some(slot) = out.rows.get_mut(usize::from(market)) {
            *slot = decoded;
            out.present |= 1u64 << market;
        }
        Ok(())
    });
    if read.is_err() {
        out.present = 0;
    }
    read
}

/// `read_risk_rows` with no table: each row of a market in `needed` is handed to `take`
/// as it is read, in market order, so a caller that keeps a few rows holds no table of
/// 56. The checks are `read_risk_rows`'s; a refusal may come after `take` was handed
/// rows of earlier pages, which the caller then drops with the call.
pub fn each_risk_row(
    pages: &[Option<&[u8]>],
    created_mask: u64,
    needed: u64,
    mut take: impl FnMut(u8, RiskRow) -> EngineResult<()>,
) -> EngineResult<()> {
    each_paged_row(pages, created_mask, needed, |market, row, _| {
        take(market, row)
    })
}

/// `each_risk_row` that hands each row with its page's `wide_at`, as the profit wait reads
/// them (`RowWait`, `wait_scope`).
pub fn each_row_wait(
    pages: &[Option<&[u8]>],
    created_mask: u64,
    needed: u64,
    mut take: impl FnMut(u8, RowWait) -> EngineResult<()>,
) -> EngineResult<()> {
    each_paged_row(pages, created_mask, needed, |market, row, header| {
        take(
            market,
            RowWait {
                row,
                wide_at: header.wide_at,
            },
        )
    })
}

fn each_paged_row(
    pages: &[Option<&[u8]>],
    created_mask: u64,
    needed: u64,
    mut take: impl FnMut(u8, RiskRow, &RiskPageHeader) -> EngineResult<()>,
) -> EngineResult<()> {
    if pages.len() > RISK_PAGES || created_mask >> RISK_MARKETS != 0 {
        return Err(EngineError::RiskPageMismatch);
    }
    if needed >> RISK_MARKETS != 0 || needed & !created_mask != 0 {
        return Err(EngineError::RiskRowMissing);
    }
    for page in 0..RISK_PAGES {
        let shift = u32::try_from(page.saturating_mul(RISK_ROWS_PER_PAGE))
            .map_err(|_| EngineError::RiskPageMismatch)?;
        let created = u8::try_from(created_mask.checked_shr(shift).unwrap_or(0) & 0xFF)
            .map_err(|_| EngineError::RiskPageMismatch)?;
        let wanted = u8::try_from(needed.checked_shr(shift).unwrap_or(0) & 0xFF)
            .map_err(|_| EngineError::RiskPageMismatch)?;
        let slot = pages.get(page).copied().flatten();
        let Some(bytes) = slot else {
            if wanted != 0 {
                return Err(EngineError::RiskPageMismatch);
            }
            continue;
        };
        let header = page_header(bytes)?;
        if usize::from(header.page) != page || header.present != created {
            return Err(EngineError::RiskPageMismatch);
        }
        for row_index in 0..RISK_ROWS_PER_PAGE {
            let bit = 1u8 << row_index;
            if wanted & bit == 0 {
                continue;
            }
            let market =
                u8::try_from((page << 3) | row_index).map_err(|_| EngineError::RiskPageMismatch)?;
            take(market, row(bytes, market)?, &header)?;
        }
    }
    Ok(())
}
