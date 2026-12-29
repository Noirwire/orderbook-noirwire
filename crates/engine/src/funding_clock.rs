//! The next layout's funding clock and market sessions
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, sections 6 and 7).
//!
//! A perp market's funding index moves only when a step ends. The first step ends on the
//! first multiple of the market's funding interval after the clock starts, and each next
//! one an interval later. A step charges the rate `funding_rate_micro_bp` gives for the
//! users' net position averaged over the seconds of the step the session was open, for
//! exactly those seconds, at the mark in force when the step ends. A step whose mark is
//! missing, unhealthy or older than the market's price age at its end charges nothing.
//! While the session is closed, or the market or the exchange is paused (an exchange pause
//! as the clock sees it, below), no second counts, so such a span is never charged, then
//! or later, and the reopening or the resume moves nothing.
//!
//! Why no caller moves the rate or the index by timing, repeating or skipping calls: every
//! input of a step (the users' net position, the session, the market's pause, the mark,
//! its time and its health) changes only through a call that settles the clock up to that
//! moment first. So the inputs are constant between two such calls, each step that ended
//! in that time is written once with the inputs that held at its end, and the step in
//! progress is only counted, second by second. A call that changes no input writes only
//! steps the next call would write the same way: it changes when a step is written, never
//! what. The steps a call finds ended are written together in closed form
//! (`apply_steps`), equal to writing them one at a time, so a call does bounded work
//! however long the clock went untouched. The one input that changes without a settle is
//! the exchange's pause, which the exchange records as it changes (`PauseRecord`): a
//! settle splits the span since the last one at the recorded changes and counts only the
//! unpaused parts (`pause_spans`), so a paused second is never charged.
//!
//! The index is one thing and what each seat pays is another: a seat pays the moves of the
//! index while it holds, so a call that changes a base settles the clock before it, and
//! whoever held when a step ended pays that step.

use bytemuck::{Pod, Zeroable};

use crate::error::{EngineError, EngineResult};
use crate::funding_rate::{funding_rate_micro_bp, FundingRateParams, FUNDING_MICRO};
use crate::margin::is_fresh;
use crate::orders::Trading;
use crate::overflow::{wide_of, OverflowStore};
use crate::session::{ASSET_CLASS_MAX, ASSET_CRYPTO, SESSION_CLOSED, SESSION_OPEN};
use crate::state::{
    BookHeader, MarketParams, Price, Seat, FUNDING_CARRY_SCALE, ORACLE_HEALTHY, STATUS_PAUSED,
};

/// The asset class of an index market, which is always open like a crypto market.
pub const ASSET_INDEX: u8 = 2;
/// `FundingClock::state` while the new rule is off: nothing is counted or charged.
pub const CLOCK_IDLE: u8 = 0;
/// `FundingClock::state` while the clock counts and charges.
pub const CLOCK_RUNNING: u8 = 1;
/// The divisor of a step's units: micro-basis-points in one basis point (10^6), basis
/// points in one (10^4), and the seconds of the eight hours a rate is quoted for (28,800).
pub const STEP_DENOMINATOR: i128 = 288_000_000_000_000;

/// One market's funding clock, as its extension stores it. 72 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct FundingClock {
    /// The end of the step in progress.
    pub due: i64,
    /// The time up to which the step in progress is counted.
    pub touch: i64,
    /// The end of the last step written, or the time the clock started.
    pub stepped_at: i64,
    /// The rate the last step charged, in micro-basis-points per eight hours, positive
    /// when longs pay; zero when it charged nothing.
    pub rate: i64,
    /// The house seats' net position in lots; the users together hold the opposite.
    pub house_net_lots: i64,
    /// The users' net lots times each open second of the step in progress, an `i128`
    /// little endian.
    pub integral: [u8; 16],
    /// The seconds of the step in progress that counted (`FundingClock::counts`): the
    /// session open, and neither the market nor the exchange paused.
    pub open_seconds: u32,
    /// `CLOCK_IDLE` or `CLOCK_RUNNING`.
    pub state: u8,
    /// `SESSION_OPEN` or `SESSION_CLOSED`.
    pub session: u8,
    /// 1 when the exchange was paused at the last settle (`StepInputs::exchange_paused`).
    pub exchange_paused: u8,
    pub reserved: [u8; 1],
    /// The exchange's count of pause changes at the last settle (`PauseRecord::changes`).
    pub pauses_seen: u32,
    pub reserved_tail: [u8; 4],
}

const _: () = assert!(core::mem::size_of::<FundingClock>() == 72);

impl FundingClock {
    pub fn integral(&self) -> i128 {
        i128::from_le_bytes(self.integral)
    }

    pub fn running(&self) -> bool {
        self.state == CLOCK_RUNNING
    }

    fn users_net_lots(&self) -> i128 {
        i128::from(self.house_net_lots).saturating_neg()
    }

    fn restart_window(&mut self, at: i64) {
        self.touch = at;
        self.open_seconds = 0;
        self.integral = 0i128.to_le_bytes();
    }

    /// Records the exchange's pause as the settle at `inputs` read it.
    fn saw_exchange(&mut self, inputs: &StepInputs) {
        self.exchange_paused = u8::from(inputs.exchange_paused);
        self.pauses_seen = inputs.pauses.changes;
    }

    /// The spans from `touch` to `now`, in order, each with whether the exchange was paused
    /// in it, from the pause changes the exchange recorded since the last settle. A pause
    /// settles no clock, so the record places it: with one or two changes since the last
    /// settle each span is known exactly; before the last two of three or more, the state is
    /// not known and the span is taken as paused. A span is taken as paused too when the
    /// flags at the two settles disagree with the count of changes. So no paused second is
    /// ever counted, whatever the schedule of settles.
    fn pause_spans(&self, inputs: &StepInputs, now: i64) -> [(i64, bool); 3] {
        let paused = inputs.exchange_paused;
        let before = self.exchange_paused != 0;
        let record = inputs.pauses;
        let at = |time: i64| time.clamp(self.touch, now);
        let first = at(record.previous_change);
        let last = at(record.last_change).max(first);
        match record.changes.wrapping_sub(self.pauses_seen) {
            0 => [(now, paused || before); 3],
            1 => [(last, !paused || before), (now, paused), (now, paused)],
            2 => [(first, paused || before), (last, !paused), (now, paused)],
            _ => [(first, true), (last, !paused), (now, paused)],
        }
    }

    /// Counts the seconds from `touch` to `to`, when `open`.
    fn count(&mut self, to: i64, open: bool) -> EngineResult<()> {
        let seconds = to
            .checked_sub(self.touch)
            .filter(|seconds| *seconds >= 0)
            .ok_or(EngineError::MathOverflow)?;
        if open {
            let added = u32::try_from(seconds).map_err(|_| EngineError::MathOverflow)?;
            let held = self
                .users_net_lots()
                .checked_mul(i128::from(seconds))
                .and_then(|lot_seconds| self.integral().checked_add(lot_seconds))
                .ok_or(EngineError::MathOverflow)?;
            self.open_seconds = self
                .open_seconds
                .checked_add(added)
                .ok_or(EngineError::MathOverflow)?;
            self.integral = held.to_le_bytes();
        }
        self.touch = to;
        Ok(())
    }
}

/// Whether the exchange may resume with this clock as it stands: an idle clock, or a
/// running one that settled after the exchange's last pause change, so it saw the pause.
/// The next layout resumes the exchange only while every clock passes, so a clock finds at
/// most two changes since its last settle, a resume and the pause after it, and
/// `pause_spans` places each one exactly: what a step charges then depends on the changes
/// alone, never on when anyone settled.
pub fn saw_last_pause_change(clock: &FundingClock, pauses: &PauseRecord) -> bool {
    !clock.running() || clock.pauses_seen == pauses.changes
}

/// The exchange's pause changes as its account records them: how many times the pause flag
/// has changed on the next layout, and when the last two changes were. Zero changes is an
/// exchange that never changed it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseRecord {
    pub changes: u32,
    pub last_change: i64,
    pub previous_change: i64,
}

/// What a step reads from its market besides the clock: the step length, the mark with
/// its time and health, the pauses and the rate's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepInputs {
    /// The market's funding interval, in seconds.
    pub interval: i64,
    pub mark: u64,
    pub publish_time: i64,
    pub max_price_age: i64,
    pub healthy: bool,
    /// The market's status is paused. Every change of it settles the clock first.
    pub market_paused: bool,
    /// The exchange is paused, as read now.
    pub exchange_paused: bool,
    /// The exchange's pause changes, as read now.
    pub pauses: PauseRecord,
    pub rate: FundingRateParams,
}

impl StepInputs {
    /// The inputs of a market with `params` and mark `price` on an exchange paused or not,
    /// with the pause changes it recorded, whose extension holds the rate's settings but the
    /// cap, which is the market's own `funding_cap_bps`.
    #[allow(clippy::too_many_arguments)]
    pub fn of(
        params: &MarketParams,
        price: &Price,
        exchange_paused: bool,
        pauses: PauseRecord,
        base_micro_bp: u32,
        skew_max_micro_bp: u32,
        scale_atoms: u64,
        mult_ppm: u32,
    ) -> StepInputs {
        StepInputs {
            interval: params.funding_interval,
            mark: price.price,
            publish_time: price.publish_time,
            max_price_age: params.max_price_age,
            healthy: params.oracle_health == ORACLE_HEALTHY,
            market_paused: params.status == STATUS_PAUSED,
            exchange_paused,
            pauses,
            rate: FundingRateParams {
                base_micro_bp,
                skew_max_micro_bp,
                scale_atoms,
                mult_ppm,
                cap_bps: params.funding_cap_bps,
            },
        }
    }

    fn usable_at(&self, end: i64) -> bool {
        self.healthy && self.mark > 0 && is_fresh(self.publish_time, self.max_price_age, end)
    }
}

/// The first multiple of `interval` after `now`.
fn next_multiple(interval: i64, now: i64) -> EngineResult<i64> {
    if interval <= 0 {
        return Err(EngineError::InvalidMarketParams);
    }
    now.checked_div_euclid(interval)
        .and_then(|whole| whole.checked_add(1))
        .and_then(|next| next.checked_mul(interval))
        .ok_or(EngineError::MathOverflow)
}

/// The units of one step, in 1/`FUNDING_CARRY_SCALE` of an atom per lot: `mark * rate`
/// for `open_seconds` of the eight hours the rate is quoted for, rounded toward zero.
/// At 3,600 open seconds it is exactly the step of `hourly_index_step`. None when the
/// figures do not fit, and then the step moves nothing.
pub fn step_units(mark: u64, rate_micro_bp: i64, open_seconds: u32) -> Option<i128> {
    i128::from(mark)
        .checked_mul(i128::from(rate_micro_bp))?
        .checked_mul(FUNDING_CARRY_SCALE)?
        .checked_mul(i128::from(open_seconds))?
        .checked_div(STEP_DENOMINATOR)
}

/// The index and carry after `count` steps of `units` each from `index` and `carry`,
/// computed at once, without a loop over the steps.
fn after_steps(index: i64, carry: i32, units: i128, count: u64) -> Option<(i64, i32)> {
    let total = units
        .checked_mul(i128::from(count))?
        .checked_add(i128::from(carry))?;
    let whole = total.checked_div(FUNDING_CARRY_SCALE)?;
    let left = whole
        .checked_mul(FUNDING_CARRY_SCALE)
        .and_then(|moved| total.checked_sub(moved))?;
    let index = i128::from(index).checked_add(whole)?;
    Some((i64::try_from(index).ok()?, i32::try_from(left).ok()?))
}

/// `count` steps of `units` each, as writing them one at a time leaves the index and its
/// carry: each step adds its units to the carry and moves the whole atoms of the total to
/// the index, and a step whose index would not fit moves neither, as under the current
/// rule. Equal to the loop because the carry stays within one atom and takes the sign of
/// the steps once one moves a whole atom, so the whole atoms of the sum are the sum of
/// the whole atoms of each step. The steps all move the index one way, so once one does
/// not fit no later one does, and the last that fits is found by halving the count.
pub fn apply_steps(index: i64, carry: i32, units: i128, count: u64) -> (i64, i32) {
    if let Some(moved) = after_steps(index, carry, units, count) {
        return moved;
    }
    let (mut fits, mut fails) = (0u64, count);
    while fails.saturating_sub(fits) > 1 {
        let middle = fits.saturating_add(fails.saturating_sub(fits) / 2);
        if after_steps(index, carry, units, middle).is_some() {
            fits = middle;
        } else {
            fails = middle;
        }
    }
    after_steps(index, carry, units, fits).unwrap_or((index, carry))
}

/// The rate and units of a step open `open_seconds` with `integral` lot-seconds of the
/// users' net position, at a usable mark; None when it charges nothing.
fn priced_step(
    inputs: &StepInputs,
    open_seconds: u32,
    integral: i128,
) -> EngineResult<Option<(i64, i128)>> {
    if open_seconds == 0 {
        return Ok(None);
    }
    let average = integral
        .checked_div(i128::from(open_seconds))
        .ok_or(EngineError::MathOverflow)?;
    let skew = average.saturating_mul(i128::from(inputs.mark));
    let rate = funding_rate_micro_bp(&inputs.rate, skew, false)?;
    Ok(step_units(inputs.mark, rate, open_seconds).map(|units| (rate, units)))
}

/// How many of the `count` steps ending at `first + interval * i`, `i` from 1 to `count`,
/// have a usable mark at their end, and whether the last of them does. The mark and its
/// time are the same for all of them, so they are the steps whose end is no earlier than
/// the mark's publish time and no later than its max age after it.
fn usable_steps(inputs: &StepInputs, first: i64, count: u64) -> EngineResult<(u64, bool)> {
    if count == 0 || !inputs.healthy || inputs.mark == 0 {
        return Ok((0, false));
    }
    let interval = i128::from(inputs.interval);
    let first = i128::from(first);
    let published = i128::from(inputs.publish_time);
    let oldest = published
        .checked_add(i128::from(inputs.max_price_age))
        .ok_or(EngineError::MathOverflow)?;
    let low = published
        .checked_sub(first)
        .and_then(|gap| gap.checked_neg())
        .and_then(|gap| gap.checked_div_euclid(interval))
        .and_then(|steps| steps.checked_neg())
        .ok_or(EngineError::MathOverflow)?
        .max(1);
    let high = oldest
        .checked_sub(first)
        .and_then(|gap| gap.checked_div_euclid(interval))
        .ok_or(EngineError::MathOverflow)?
        .min(i128::from(count));
    if high < low {
        return Ok((0, false));
    }
    let usable = high
        .checked_sub(low)
        .and_then(|span| span.checked_add(1))
        .and_then(|usable| u64::try_from(usable).ok())
        .ok_or(EngineError::MathOverflow)?;
    Ok((usable, high == i128::from(count)))
}

/// Writes the `count` whole steps after the one that ended at `first`, each a full
/// interval long. No input changed in them, so each charges the same, or nothing when
/// they are not `open` (`FundingClock::counts`) or the mark is not usable at their end.
/// Returns the rate the last of them charged.
fn whole_steps(
    clock: &FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    open: bool,
    first: i64,
    count: u64,
) -> EngineResult<i64> {
    if !open {
        return Ok(0);
    }
    let (usable, last_usable) = usable_steps(inputs, first, count)?;
    if usable == 0 {
        return Ok(0);
    }
    let seconds = u32::try_from(inputs.interval).map_err(|_| EngineError::MathOverflow)?;
    let held = clock
        .users_net_lots()
        .checked_mul(i128::from(inputs.interval))
        .ok_or(EngineError::MathOverflow)?;
    let Some((rate, units)) = priced_step(inputs, seconds, held)? else {
        return Ok(0);
    };
    (book.funding_index, book.funding_carry) =
        apply_steps(book.funding_index, book.funding_carry, units, usable);
    Ok(if last_usable { rate } else { 0 })
}

/// Starts the clock at `now`: nothing before `now` is charged, and the first step ends
/// on the first multiple of the funding interval after it.
pub fn start_clock(clock: &mut FundingClock, interval: i64, now: i64) -> EngineResult<()> {
    clock.due = next_multiple(interval, now)?;
    clock.stepped_at = now;
    clock.rate = 0;
    clock.state = CLOCK_RUNNING;
    clock.restart_window(now);
    Ok(())
}

/// Stops the clock: the step in progress is dropped and nothing is counted until the
/// clock starts again. The house position is kept.
pub fn stop_clock(clock: &mut FundingClock) {
    clock.due = 0;
    clock.rate = 0;
    clock.state = CLOCK_IDLE;
    clock.open_seconds = 0;
    clock.integral = 0i128.to_le_bytes();
}

/// Settles a running clock up to `now`: writes every step that ended by `now` into the
/// book's funding index and carry, and counts the step in progress. A step that ends
/// exactly at `now` is written. Returns how many steps ended. The book's funding time
/// becomes the end of the last step, and the current rule's premium totals are cleared
/// with it, so the current rule starts afresh if the new one is switched off. A second
/// counts only while the session is open and neither the market nor the exchange is
/// paused; the exchange's pauses are placed by its record (`FundingClock::pause_spans`).
pub fn settle_clock(
    clock: &mut FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    now: i64,
) -> EngineResult<u64> {
    if inputs.interval <= 0 {
        return Err(EngineError::InvalidMarketParams);
    }
    let mut ended = 0u64;
    if now > clock.touch {
        let open = clock.session == SESSION_OPEN && !inputs.market_paused;
        for (to, paused) in clock.pause_spans(inputs, now) {
            let steps = settle_span(clock, book, inputs, to, open && !paused)?;
            ended = ended.checked_add(steps).ok_or(EngineError::MathOverflow)?;
        }
    }
    clock.saw_exchange(inputs);
    Ok(ended)
}

/// `settle_clock` up to `now` for a span whose seconds count when `open`.
fn settle_span(
    clock: &mut FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    now: i64,
    open: bool,
) -> EngineResult<u64> {
    if now <= clock.touch {
        return Ok(0);
    }
    if now < clock.due {
        clock.count(now, open)?;
        return Ok(0);
    }
    let first = clock.due;
    clock.count(first, open)?;
    let mut rate = 0;
    if inputs.usable_at(first) {
        if let Some((charged, units)) = priced_step(inputs, clock.open_seconds, clock.integral())? {
            (book.funding_index, book.funding_carry) =
                apply_steps(book.funding_index, book.funding_carry, units, 1);
            rate = charged;
        }
    }
    let rest = now
        .checked_sub(first)
        .and_then(|late| late.checked_div(inputs.interval))
        .and_then(|rest| u64::try_from(rest).ok())
        .ok_or(EngineError::MathOverflow)?;
    if rest > 0 {
        rate = whole_steps(clock, book, inputs, open, first, rest)?;
    }
    let stepped = i64::try_from(rest)
        .ok()
        .and_then(|rest| rest.checked_mul(inputs.interval))
        .and_then(|span| first.checked_add(span))
        .ok_or(EngineError::MathOverflow)?;
    clock.stepped_at = stepped;
    clock.due = stepped
        .checked_add(inputs.interval)
        .ok_or(EngineError::MathOverflow)?;
    clock.rate = rate;
    clock.restart_window(stepped);
    clock.count(now, open)?;
    book.last_funding_time = stepped;
    book.traded_premium = 0;
    book.traded_size = 0;
    rest.checked_add(1).ok_or(EngineError::MathOverflow)
}

/// Brings the clock up to `now` under the rule the feature switch sets: with the new rule
/// on, a running clock settles and an idle one starts at `now`; with it off, a running
/// clock stops. Returns how many steps ended.
pub fn touch_clock(
    clock: &mut FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    now: i64,
    rule_on: bool,
) -> EngineResult<u64> {
    match (rule_on, clock.running()) {
        (true, true) => settle_clock(clock, book, inputs, now),
        (true, false) => {
            start_clock(clock, inputs.interval, now)?;
            clock.saw_exchange(inputs);
            Ok(0)
        }
        (false, true) => {
            stop_clock(clock);
            Ok(0)
        }
        (false, false) => Ok(0),
    }
}

/// A fill or a liquidation moved the house seat's position by `delta` lots (`house_lots`
/// after the call less before it): the clock is brought up to `now` with the position
/// before it, then takes the new one.
pub fn house_moved(
    clock: &mut FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    now: i64,
    rule_on: bool,
    delta: i64,
) -> EngineResult<()> {
    touch_clock(clock, book, inputs, now, rule_on)?;
    clock.house_net_lots = clock
        .house_net_lots
        .checked_add(delta)
        .ok_or(EngineError::MathOverflow)?;
    Ok(())
}

/// Bytes of the owner a house seat is registered for that the record keeps.
pub const HOUSE_OWNER_PREFIX: usize = 20;

/// The seat whose position the funding clock counts as the house's: the seat the admin
/// last gave a shared budget, as the root record keeps it. `seat_plus_one` is the seat
/// index plus one, zero for none; `owner_prefix` the first bytes of the owner the budget
/// was given to. The record counts the seat only while it is open and still held by that
/// owner, so a seat given back and taken by someone else is never the house's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HouseSeat {
    pub seat_plus_one: u32,
    pub owner_prefix: [u8; HOUSE_OWNER_PREFIX],
}

impl HouseSeat {
    /// The record of seat `seat`, held by `owner`.
    pub fn of(seat: u32, owner: &[u8; 32]) -> EngineResult<HouseSeat> {
        let mut owner_prefix = [0u8; HOUSE_OWNER_PREFIX];
        owner_prefix.copy_from_slice(
            owner
                .get(..HOUSE_OWNER_PREFIX)
                .ok_or(EngineError::InvariantBroken)?,
        );
        Ok(HouseSeat {
            seat_plus_one: seat.checked_add(1).ok_or(EngineError::MathOverflow)?,
            owner_prefix,
        })
    }

    /// The seat index the record names, whether or not it still holds it.
    pub fn seat(&self) -> Option<u32> {
        self.seat_plus_one.checked_sub(1)
    }

    /// The seat the record names while it is open and held by the owner it was
    /// registered for.
    pub fn holder<'s>(&self, seats: &'s [Seat]) -> Option<(u32, &'s Seat)> {
        let index = self.seat()?;
        let seat = seats.get(usize::try_from(index).ok()?)?;
        let held =
            seat.is_open() && seat.owner.get(..HOUSE_OWNER_PREFIX) == Some(&self.owner_prefix[..]);
        held.then_some((index, seat))
    }
}

/// The base the house seat holds on market `market_id`, in lots: its inline slot's or, for
/// a seat with positions in the pool, its overflow position's; zero when no seat is the
/// house's or it holds nothing there. A fill path reads it before and after its engine
/// call and moves `house_net_lots` by the difference (`house_moved`), so every fill, take,
/// liquidation and takeover of the house seat counts, whatever order made it.
pub fn house_lots(
    seats: &[Seat],
    overflow: Option<&OverflowStore<'_>>,
    house: HouseSeat,
    market_id: u8,
) -> EngineResult<i64> {
    let Some((index, seat)) = house.holder(seats) else {
        return Ok(0);
    };
    let market = usize::from(market_id);
    if seat.overflow_count == 0 {
        return Ok(seat
            .slot_index(market)
            .and_then(|slot| seat.perp.get(slot))
            .map_or(0, |slot| slot.base));
    }
    let wide = wide_of(index, seat, overflow)?;
    Ok(match wide.locate(market)? {
        Some(_) => wide.slot(market)?.base,
        None => 0,
    })
}

/// Whether `seat` holds a position on a market of `markets` it would still count for the
/// house: an inline slot of such a market with a base, or any position in the pool, whose
/// markets are not read here.
pub fn holds_house_position(seat: &Seat, markets: u64) -> bool {
    if markets == 0 {
        return false;
    }
    if seat.overflow_count != 0 {
        return true;
    }
    seat.slot_markets
        .iter()
        .zip(seat.perp.iter())
        .any(|(market_plus_one, slot)| {
            market_plus_one
                .checked_sub(1)
                .is_some_and(|market| crate::risk_page::has_market(markets, market))
                && slot.base != 0
        })
}

/// Whether a market of `asset_class` may ever close: a crypto or an index market is
/// always open. `FundingSettingsInvalid` for a class past the last.
pub fn may_close(asset_class: u8) -> EngineResult<bool> {
    if asset_class > ASSET_CLASS_MAX {
        return Err(EngineError::FundingSettingsInvalid);
    }
    Ok(asset_class != ASSET_CRYPTO && asset_class != ASSET_INDEX)
}

/// Whether a market may close at `now`: it has a mark, the mark is no older than
/// `max_price_age`, the market is healthy and it is not paused. A close that fails this
/// would leave the market closed with no frozen mark to value its holders by, so it is
/// refused and the market stays open. `SessionTransitionInvalid` otherwise.
pub fn require_closable(params: &MarketParams, price: &Price, now: i64) -> EngineResult<()> {
    let closable = price.price > 0
        && is_fresh(price.publish_time, params.max_price_age, now)
        && params.oracle_health == ORACLE_HEALTHY
        && params.status != STATUS_PAUSED;
    if closable {
        Ok(())
    } else {
        Err(EngineError::SessionTransitionInvalid)
    }
}

/// Sets the session of a market of `asset_class` to `session` at `now`. The clock is
/// brought up to `now` first, so the seconds before the change are counted under the old
/// session and none after it under the old one. Closing a market that is always open is
/// `SessionNotAllowed`; a session other than open or closed, or the one the market
/// already has, is `SessionTransitionInvalid`.
pub fn change_session(
    clock: &mut FundingClock,
    book: &mut BookHeader,
    inputs: &StepInputs,
    now: i64,
    rule_on: bool,
    asset_class: u8,
    session: u8,
) -> EngineResult<()> {
    if (session != SESSION_OPEN && session != SESSION_CLOSED) || session == clock.session {
        return Err(EngineError::SessionTransitionInvalid);
    }
    if session == SESSION_CLOSED && !may_close(asset_class)? {
        return Err(EngineError::SessionNotAllowed);
    }
    touch_clock(clock, book, inputs, now, rule_on)?;
    clock.session = session;
    Ok(())
}

/// How an order runs in a market whose stored session is `session`, given how it would
/// run otherwise. While the session is closed an order that is not reduce-only is
/// `SessionClosed`, and a reduce-only order runs as under a stop of new risk: each fill
/// may only shrink its maker, and a maker it would grow is skipped. Cancels,
/// withdrawals, exits and liquidations do not read the session.
pub fn session_trading(session: u8, reduce_only: bool, trading: Trading) -> EngineResult<Trading> {
    match session {
        SESSION_OPEN => Ok(trading),
        SESSION_CLOSED if reduce_only => Ok(Trading::Stopped),
        SESSION_CLOSED => Err(EngineError::SessionClosed),
        _ => Err(EngineError::SessionTransitionInvalid),
    }
}

/// The largest multiplier `m` of the rate, in parts per million: one.
pub const MULT_PPM_MAX: u32 = 1_000_000;

/// Checks the settings a market's extension is attached or changed with, against the
/// market's cap `rate.cap_bps`: a known asset class, a scale above zero (the imbalance at
/// which the imbalance term saturates), a multiplier of 1 to `MULT_PPM_MAX`, and a base
/// rate and a largest imbalance term each no more than the cap. `FundingSettingsInvalid`
/// otherwise.
pub fn check_rate_settings(asset_class: u8, rate: &FundingRateParams) -> EngineResult<()> {
    may_close(asset_class)?;
    let cap_micro = i128::from(rate.cap_bps).saturating_mul(FUNDING_MICRO);
    let in_range = rate.scale_atoms > 0
        && (1..=MULT_PPM_MAX).contains(&rate.mult_ppm)
        && i128::from(rate.base_micro_bp) <= cap_micro
        && i128::from(rate.skew_max_micro_bp) <= cap_micro;
    if !in_range {
        return Err(EngineError::FundingSettingsInvalid);
    }
    Ok(())
}

/// Checks new settings for a market's extension while its session is `session`: those
/// of `check_rate_settings`, and, while the market is closed, a class that closes, so
/// no market is left closed that could never have been (`SessionNotAllowed`).
pub fn check_settings_change(
    session: u8,
    asset_class: u8,
    rate: &FundingRateParams,
) -> EngineResult<()> {
    check_rate_settings(asset_class, rate)?;
    if session == SESSION_CLOSED && !may_close(asset_class)? {
        return Err(EngineError::SessionNotAllowed);
    }
    Ok(())
}
