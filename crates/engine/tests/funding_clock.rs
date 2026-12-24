//! The next layout's funding clock: the index moves only when a step ends, by the rate of
//! the users' net position averaged over the step's open seconds, for those seconds, at
//! the mark in force at the step's end. Examples first, then the properties: the steps a
//! call finds ended are written in closed form exactly as one at a time, and no schedule
//! of calls (early, late, repeated or none between the changes) changes what the index,
//! its carry or the published rate end up as, which a second-by-second model confirms.

use bytemuck::Zeroable;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

mod common;

const HOUR: i64 = 3_600;
const MARK: u64 = 150_000_000;
const STOCK: u8 = 1;

fn crypto() -> FundingRateParams {
    FundingRateParams {
        base_micro_bp: 1_000_000,
        skew_max_micro_bp: 10_000_000,
        scale_atoms: 10_000_000_000,
        mult_ppm: 1_000_000,
        cap_bps: 50,
    }
}

fn inputs(interval: i64, mark: u64, publish_time: i64) -> StepInputs {
    StepInputs {
        interval,
        mark,
        publish_time,
        max_price_age: 60,
        healthy: true,
        market_paused: false,
        exchange_paused: false,
        pauses: PauseRecord::default(),
        rate: crypto(),
    }
}

/// A market whose clock starts at `start`, with its book and its step inputs.
struct Market {
    clock: FundingClock,
    book: BookHeader,
    inputs: StepInputs,
}

impl Market {
    fn new(inputs: StepInputs, start: i64) -> Market {
        let mut clock = FundingClock::zeroed();
        start_clock(&mut clock, inputs.interval, start).unwrap();
        Market {
            clock,
            book: BookHeader::zeroed(),
            inputs,
        }
    }

    fn settle(&mut self, now: i64) -> u64 {
        touch_clock(&mut self.clock, &mut self.book, &self.inputs, now, true).unwrap()
    }

    fn house(&mut self, now: i64, delta: i64) {
        house_moved(
            &mut self.clock,
            &mut self.book,
            &self.inputs,
            now,
            true,
            delta,
        )
        .unwrap();
    }

    fn session(&mut self, now: i64, session: u8) -> EngineResult<()> {
        change_session(
            &mut self.clock,
            &mut self.book,
            &self.inputs,
            now,
            true,
            STOCK,
            session,
        )
    }

    /// The exchange is paused or unpaused at `now`, as the operator does it: a settle just
    /// before and just after a pause, and just after an unpause, since the pause itself
    /// settles no clock and the clock sees a pause only through a settle that lands in it.
    fn pause_exchange(&mut self, now: i64, paused: bool) {
        if paused {
            self.settle(now);
        }
        self.inputs.exchange_paused = paused;
        self.settle(now);
    }

    /// The exchange's pause flips at `now` as `set_paused` does it on the next layout: no
    /// settle, the change recorded with its time.
    fn pause_recorded(&mut self, now: i64) {
        let pauses = &mut self.inputs.pauses;
        pauses.changes += 1;
        pauses.previous_change = pauses.last_change;
        pauses.last_change = now;
        self.inputs.exchange_paused = !self.inputs.exchange_paused;
    }

    /// A sync at `now`: the clock settles, then the mark moves.
    fn sync(&mut self, now: i64, mark: u64, publish_time: i64) {
        self.settle(now);
        self.inputs.mark = mark;
        self.inputs.publish_time = publish_time;
    }

    fn index(&self) -> (i64, i32) {
        (self.book.funding_index, self.book.funding_carry)
    }

    /// The index with its carry, in carry units.
    fn funding_units(&self) -> i128 {
        i128::from(self.book.funding_index) * 65_536 + i128::from(self.book.funding_carry)
    }
}

/// The rate for users net long `lots` at `mark` under `crypto()`.
fn rate_for(lots: i64, mark: u64) -> i64 {
    funding_rate_micro_bp(&crypto(), i128::from(lots) * i128::from(mark), false).unwrap()
}

#[test]
fn the_divisor_is_the_micro_basis_points_the_basis_points_and_the_seconds_of_eight_hours() {
    assert_eq!(
        STEP_DENOMINATOR,
        FUNDING_MICRO * 10_000 * i128::from(FUNDING_PERIOD)
    );
}

#[test]
fn a_full_hour_with_users_net_long_charges_exactly_the_hourly_step_of_their_rate() {
    let mut market = Market::new(inputs(HOUR, MARK, HOUR - 10), 0);
    market.house(0, -40_000);
    assert_eq!(market.settle(HOUR), 1);
    let rate = rate_for(40_000, MARK);
    assert!(rate > 0, "net long users pay");
    let (whole, carry) = hourly_index_step(rate, MARK, 0).unwrap();
    assert_eq!(market.index(), (whole, carry));
    assert_eq!(market.clock.rate, rate);
    assert_eq!(market.clock.stepped_at, HOUR);
    assert_eq!(market.clock.due, 2 * HOUR);
    assert_eq!(market.book.last_funding_time, HOUR);
}

#[test]
fn a_call_five_hours_late_writes_the_five_steps_one_at_a_time_would_write() {
    let mut late = Market::new(inputs(HOUR, MARK, 0), 0);
    late.inputs.max_price_age = 10 * HOUR;
    late.house(0, 25_000);
    assert_eq!(late.settle(5 * HOUR + 100), 5);

    let rate = rate_for(-25_000, MARK);
    assert!(
        rate < 0,
        "net short users make the rate negative, so shorts pay"
    );
    let mut expected = (0i64, 0i32);
    for _ in 0..5 {
        let (whole, carry) = hourly_index_step(rate, MARK, expected.1).unwrap();
        expected = (expected.0 + whole, carry);
    }
    assert_eq!(late.index(), expected);
    assert_eq!(late.clock.stepped_at, 5 * HOUR);
    assert_eq!(late.clock.due, 6 * HOUR);
    assert_eq!(late.clock.open_seconds, 100);
}

#[test]
fn the_first_step_after_a_start_between_multiples_charges_only_the_seconds_since_the_start() {
    let mut market = Market::new(inputs(HOUR, MARK, HOUR), 1_000);
    assert_eq!(market.clock.due, HOUR, "the next multiple of the interval");
    market.house(1_000, -10_000);
    market.settle(HOUR);
    let rate = rate_for(10_000, MARK);
    let units = step_units(MARK, rate, 2_600).unwrap();
    assert_eq!(
        i128::from(market.book.funding_index) * 65_536 + i128::from(market.book.funding_carry),
        units
    );
}

#[test]
fn repeated_calls_at_one_time_change_nothing_after_the_first() {
    let mut market = Market::new(inputs(HOUR, MARK, 3 * HOUR), 0);
    market.house(0, -7);
    market.settle(3 * HOUR + 5);
    let (clock, book) = (market.clock, market.book);
    for _ in 0..5 {
        assert_eq!(market.settle(3 * HOUR + 5), 0);
    }
    assert_eq!((market.clock, market.book), (clock, book));
}

#[test]
fn a_closed_span_is_never_charged_and_the_reopening_moves_nothing() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.session(1_800, SESSION_CLOSED).unwrap();
    market.settle(2 * HOUR);
    let charged_while_open = market.index();
    let rate = rate_for(30_000, MARK);
    let half = step_units(MARK, rate, 1_800).unwrap();
    assert_eq!(
        i128::from(charged_while_open.0) * 65_536 + i128::from(charged_while_open.1),
        half,
        "the step that ended at one hour charged the 1,800 s it was open"
    );
    assert_eq!(
        market.clock.rate, 0,
        "the step that ended closed charged nothing"
    );

    market.settle(3 * HOUR);
    assert_eq!(
        market.index(),
        charged_while_open,
        "no step charges a closed hour"
    );
    market.session(3 * HOUR + 900, SESSION_OPEN).unwrap();
    assert_eq!(
        market.index(),
        charged_while_open,
        "reopening moves nothing"
    );

    market.settle(4 * HOUR);
    let reopened = step_units(MARK, rate, 2_700).unwrap();
    assert_eq!(
        i128::from(market.book.funding_index) * 65_536 + i128::from(market.book.funding_carry),
        half + reopened,
        "the step after the reopening charges only its 2,700 open seconds"
    );
}

#[test]
fn a_step_whose_mark_is_older_than_the_max_age_at_its_end_charges_nothing() {
    let mut market = Market::new(inputs(HOUR, MARK, HOUR - 60), 0);
    market.house(0, -1_000);
    market.settle(HOUR);
    let first = market.index();
    assert_ne!(first, (0, 0));
    market.settle(4 * HOUR);
    assert_eq!(
        market.index(),
        first,
        "the mark of one hour is stale at two, three and four"
    );
    assert_eq!(market.clock.rate, 0);
    market.sync(5 * HOUR - 30, MARK, 5 * HOUR - 30);
    market.settle(5 * HOUR);
    assert_ne!(
        market.index(),
        first,
        "a fresh mark at the step's end charges again"
    );
}

#[test]
fn an_unhealthy_or_missing_mark_charges_nothing() {
    for (healthy, mark) in [(false, MARK), (true, 0)] {
        let mut market = Market::new(inputs(HOUR, mark, HOUR), 0);
        market.inputs.healthy = healthy;
        market.house(0, -1_000);
        market.settle(HOUR);
        assert_eq!(market.index(), (0, 0));
        assert_eq!(market.clock.rate, 0);
        assert_eq!(market.clock.stepped_at, HOUR, "the step still ends");
    }
}

#[test]
fn the_house_position_is_counted_before_it_moves() {
    let mut market = Market::new(inputs(HOUR, MARK, HOUR), 0);
    market.house(1_200, -9_000);
    assert_eq!(
        market.clock.integral(),
        0,
        "no users' position before the fill"
    );
    market.house(2_400, 9_000);
    assert_eq!(market.clock.integral(), 9_000 * 1_200);
    market.settle(HOUR);
    assert_eq!(market.clock.integral(), 0);
    assert_eq!(market.clock.open_seconds, 0);
}

#[test]
fn the_rule_switched_off_stops_the_clock_and_switched_on_starts_it_with_nothing_before() {
    let mut market = Market::new(inputs(HOUR, MARK, 2 * HOUR), 0);
    market.house(0, -5_000);
    touch_clock(
        &mut market.clock,
        &mut market.book,
        &market.inputs,
        1_000,
        false,
    )
    .unwrap();
    assert_eq!(market.clock.state, CLOCK_IDLE);
    assert_eq!(
        market.clock.house_net_lots, -5_000,
        "the house position is kept"
    );
    touch_clock(
        &mut market.clock,
        &mut market.book,
        &market.inputs,
        5_000,
        false,
    )
    .unwrap();
    assert_eq!(market.clock.state, CLOCK_IDLE);

    touch_clock(
        &mut market.clock,
        &mut market.book,
        &market.inputs,
        6_000,
        true,
    )
    .unwrap();
    assert_eq!(market.clock.state, CLOCK_RUNNING);
    assert_eq!(market.clock.due, 2 * HOUR);
    market.settle(2 * HOUR);
    let units = step_units(MARK, rate_for(5_000, MARK), 1_200).unwrap();
    assert_eq!(
        i128::from(market.book.funding_index) * 65_536 + i128::from(market.book.funding_carry),
        units,
        "only the 1,200 s since the switch are charged"
    );
}

#[test]
fn only_a_stock_or_metal_market_closes_and_a_session_changes_to_the_other_one_only() {
    let mut clock = FundingClock::zeroed();
    let mut book = BookHeader::zeroed();
    let at = inputs(HOUR, MARK, 0);
    for class in [0, ASSET_INDEX] {
        assert_eq!(
            change_session(&mut clock, &mut book, &at, 10, true, class, SESSION_CLOSED),
            Err(E::SessionNotAllowed)
        );
    }
    assert_eq!(
        change_session(&mut clock, &mut book, &at, 10, true, 4, SESSION_CLOSED),
        Err(E::FundingSettingsInvalid)
    );
    for refused in [SESSION_OPEN, SESSION_REOPENING, 9] {
        assert_eq!(
            change_session(&mut clock, &mut book, &at, 10, true, STOCK, refused),
            Err(E::SessionTransitionInvalid)
        );
    }
    for class in [1, 3] {
        let mut clock = FundingClock::zeroed();
        change_session(&mut clock, &mut book, &at, 10, true, class, SESSION_CLOSED).unwrap();
        assert_eq!(clock.session, SESSION_CLOSED);
        assert_eq!(
            change_session(&mut clock, &mut book, &at, 11, true, class, SESSION_CLOSED),
            Err(E::SessionTransitionInvalid)
        );
        change_session(&mut clock, &mut book, &at, 12, true, class, SESSION_OPEN).unwrap();
        assert_eq!(clock.session, SESSION_OPEN);
    }
}

#[test]
fn the_settings_need_a_known_class_and_a_scale() {
    assert_eq!(check_rate_settings(1, &crypto()), Ok(()));
    assert_eq!(
        check_rate_settings(4, &crypto()),
        Err(E::FundingSettingsInvalid)
    );
    let no_scale = FundingRateParams {
        scale_atoms: 0,
        ..crypto()
    };
    assert_eq!(
        check_rate_settings(0, &no_scale),
        Err(E::FundingSettingsInvalid)
    );
}

#[test]
fn the_settings_stay_within_the_markets_cap_and_a_multiplier_of_one() {
    let cap_micro = u32::from(crypto().cap_bps) * 1_000_000;
    let at_the_bounds = FundingRateParams {
        base_micro_bp: cap_micro,
        skew_max_micro_bp: cap_micro,
        mult_ppm: MULT_PPM_MAX,
        ..crypto()
    };
    assert_eq!(check_rate_settings(0, &at_the_bounds), Ok(()));
    for refused in [
        FundingRateParams {
            base_micro_bp: cap_micro + 1,
            ..crypto()
        },
        FundingRateParams {
            skew_max_micro_bp: cap_micro + 1,
            ..crypto()
        },
        FundingRateParams {
            mult_ppm: MULT_PPM_MAX + 1,
            ..crypto()
        },
        FundingRateParams {
            mult_ppm: 0,
            ..crypto()
        },
        FundingRateParams {
            cap_bps: 0,
            ..crypto()
        },
    ] {
        assert_eq!(
            check_rate_settings(0, &refused),
            Err(E::FundingSettingsInvalid),
            "{refused:?}"
        );
    }
    let no_funding = FundingRateParams {
        base_micro_bp: 0,
        skew_max_micro_bp: 0,
        cap_bps: 0,
        ..crypto()
    };
    assert_eq!(
        check_rate_settings(0, &no_funding),
        Ok(()),
        "a market with no cap may carry an extension that charges nothing"
    );
}

#[test]
fn a_closed_market_keeps_a_class_that_closes_when_its_settings_change() {
    for class in [1, 3] {
        assert_eq!(
            check_settings_change(SESSION_CLOSED, class, &crypto()),
            Ok(())
        );
    }
    for class in [0, ASSET_INDEX] {
        assert_eq!(
            check_settings_change(SESSION_CLOSED, class, &crypto()),
            Err(E::SessionNotAllowed)
        );
        assert_eq!(
            check_settings_change(SESSION_OPEN, class, &crypto()),
            Ok(())
        );
    }
    assert_eq!(
        check_settings_change(SESSION_OPEN, 4, &crypto()),
        Err(E::FundingSettingsInvalid)
    );
}

#[test]
fn a_paused_market_is_charged_nothing_and_its_resume_charges_nothing_back() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.settle(1_800);
    market.inputs.market_paused = true;
    market.settle(2 * HOUR);
    let rate = rate_for(30_000, MARK);
    let half = step_units(MARK, rate, 1_800).unwrap();
    assert_eq!(
        market.funding_units(),
        half,
        "only the 1,800 s before the pause"
    );
    assert_eq!(
        market.clock.rate, 0,
        "the hour paused throughout charged nothing"
    );

    market.settle(3 * HOUR + 900);
    market.inputs.market_paused = false;
    assert_eq!(market.funding_units(), half, "the resume moves nothing");
    market.settle(4 * HOUR);
    assert_eq!(
        market.funding_units(),
        half + step_units(MARK, rate, 2_700).unwrap(),
        "the step after the resume charges only its 2,700 s"
    );
}

#[test]
fn an_exchange_pause_settled_on_both_sides_is_charged_nothing_and_nothing_back() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.pause_exchange(1_800, true);
    for at in [2 * HOUR, 3 * HOUR] {
        market.settle(at);
    }
    let rate = rate_for(30_000, MARK);
    let half = step_units(MARK, rate, 1_800).unwrap();
    assert_eq!(market.funding_units(), half);
    market.pause_exchange(3 * HOUR + 900, false);
    market.settle(4 * HOUR);
    assert_eq!(
        market.funding_units(),
        half + step_units(MARK, rate, 2_700).unwrap()
    );
}

#[test]
fn an_exchange_pause_no_call_settled_is_never_charged_and_costs_at_most_the_spans_to_the_calls() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.settle(1_700);
    let (paused_at, unpaused_at) = (1_800, 3 * HOUR + 900);
    market.inputs.exchange_paused = true;
    market.settle(1_860);
    market.settle(3 * HOUR);
    market.inputs.exchange_paused = false;
    market.settle(unpaused_at + 60);
    market.settle(4 * HOUR);
    let rate = rate_for(30_000, MARK);
    let charged = market.funding_units();
    assert_eq!(
        charged,
        step_units(MARK, rate, 1_700).unwrap() + step_units(MARK, rate, 2_640).unwrap(),
        "the 100 s from the last call to the pause and the 60 s from the unpause to the \
         next call go uncharged; no paused second is charged"
    );
    let unpaused_seconds = step_units(MARK, rate, paused_at).unwrap()
        + step_units(MARK, rate, (4 * HOUR - unpaused_at) as u32).unwrap();
    assert!(charged < unpaused_seconds);
}

#[test]
fn a_recorded_pause_no_call_settled_charges_exactly_the_unpaused_seconds() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.settle(1_700);
    market.pause_recorded(1_800);
    market.pause_recorded(3 * HOUR + 900);
    market.settle(4 * HOUR);
    let rate = rate_for(30_000, MARK);
    assert_eq!(
        market.funding_units(),
        step_units(MARK, rate, 1_800).unwrap() + step_units(MARK, rate, 2_700).unwrap(),
        "the 1,800 s before the pause and the 2,700 s after the unpause, and no paused second"
    );
    assert_eq!(market.clock.pauses_seen, 2);
}

#[test]
fn a_recorded_pause_a_call_lands_in_charges_exactly_the_unpaused_seconds() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.settle(1_700);
    market.pause_recorded(1_800);
    market.settle(2 * HOUR);
    market.pause_recorded(3 * HOUR + 900);
    market.settle(3 * HOUR + 960);
    market.settle(4 * HOUR);
    let rate = rate_for(30_000, MARK);
    assert_eq!(
        market.funding_units(),
        step_units(MARK, rate, 1_800).unwrap() + step_units(MARK, rate, 2_700).unwrap()
    );
}

#[test]
fn more_than_two_recorded_changes_between_settles_charge_none_before_the_last_two() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    market.pause_recorded(600);
    market.pause_recorded(900);
    market.pause_recorded(1_200);
    market.pause_recorded(1_500);
    market.settle(HOUR);
    let rate = rate_for(30_000, MARK);
    assert_eq!(
        market.funding_units(),
        step_units(MARK, rate, HOUR as u32 - 1_500).unwrap(),
        "only the seconds after the last unpause: the 900 unpaused seconds before the \
         last two changes are not placed, so they go uncharged"
    );
}

/// A 100 s step whose exchange pauses at 90, resumes at 91 and pauses again at 92, with
/// the clock settled at `settles` (a settle at a change's own second lands after it).
/// Returns the market at 100 and whether the resume found the clock settled in the pause.
fn three_changes_in_a_step(settles: &[i64]) -> (Market, bool) {
    let mut market = Market::new(inputs(100, MARK, 0), 0);
    market.inputs.max_price_age = 10 * HOUR;
    market.house(0, -30_000);
    let mut settles = settles.iter().copied().peekable();
    let mut resumable = false;
    for change in [90, 91, 92] {
        while let Some(at) = settles.next_if(|at| *at < change) {
            market.settle(at);
        }
        if change == 91 {
            resumable = saw_last_pause_change(&market.clock, &market.inputs.pauses);
        }
        market.pause_recorded(change);
        while let Some(at) = settles.next_if(|at| *at == change) {
            market.settle(at);
        }
    }
    for at in settles {
        market.settle(at);
    }
    market.settle(100);
    (market, resumable)
}

#[test]
fn a_resume_needs_a_settle_in_its_pause_and_then_no_schedule_changes_the_step() {
    for settles in [&[95][..], &[89, 95]] {
        let (_, resumable) = three_changes_in_a_step(settles);
        assert!(
            !resumable,
            "settled at {settles:?}, the clock saw no second of the pause at 90, so the \
             exchange does not resume at 91"
        );
    }
    let rate = rate_for(30_000, MARK);
    let charged = step_units(MARK, rate, 91).unwrap();
    for settles in [&[90][..], &[90, 95], &[89, 90, 95], &[90, 90, 92, 93]] {
        let (market, resumable) = three_changes_in_a_step(settles);
        assert!(resumable, "settled at {settles:?}, the clock saw the pause");
        assert_eq!(
            (market.funding_units(), market.clock.rate),
            (charged, rate),
            "settled at {settles:?}: the 90 s before the pause and the second from the \
             resume to the next pause, whoever settled when"
        );
    }
}

#[test]
fn an_idle_clock_never_holds_a_resume_and_a_running_one_until_it_settles_in_the_pause() {
    let mut market = Market::new(inputs(HOUR, MARK, 0), 0);
    assert!(saw_last_pause_change(&market.clock, &market.inputs.pauses));
    market.pause_recorded(600);
    assert!(!saw_last_pause_change(&market.clock, &market.inputs.pauses));
    market.settle(601);
    assert!(saw_last_pause_change(&market.clock, &market.inputs.pauses));
    market.pause_recorded(700);
    market.pause_recorded(800);
    assert!(
        !saw_last_pause_change(&market.clock, &market.inputs.pauses),
        "a later pause needs a settle of its own"
    );
    stop_clock(&mut market.clock);
    assert!(saw_last_pause_change(&market.clock, &market.inputs.pauses));
}

#[test]
fn clearing_the_rule_drops_the_steps_not_yet_written_and_a_settle_sent_first_keeps_them() {
    let mut dropped = Market::new(inputs(HOUR, MARK, 0), 0);
    dropped.inputs.max_price_age = 10 * HOUR;
    dropped.house(0, -30_000);
    dropped.settle(HOUR - 10);
    let mut kept = Market::new(dropped.inputs, 0);
    kept.clock = dropped.clock;
    kept.book = dropped.book;

    touch_clock(
        &mut dropped.clock,
        &mut dropped.book,
        &dropped.inputs,
        HOUR + 20,
        false,
    )
    .unwrap();
    assert_eq!(
        dropped.funding_units(),
        0,
        "the step that ended at one hour is lost"
    );

    kept.settle(HOUR + 5);
    touch_clock(
        &mut kept.clock,
        &mut kept.book,
        &kept.inputs,
        HOUR + 20,
        false,
    )
    .unwrap();
    assert_eq!(
        kept.funding_units(),
        step_units(MARK, rate_for(30_000, MARK), 3_600).unwrap(),
        "the settle sent with the switch writes the step first"
    );
    assert_eq!(kept.clock.state, CLOCK_IDLE);
}

#[test]
fn the_house_is_the_base_of_the_registered_seat_whatever_order_moved_it_and_no_other_seat() {
    let owner = [7u8; 32];
    let mut seats = [Seat::zeroed(); 8];
    for seat in seats.iter_mut() {
        seat.status = SEAT_OPEN;
        seat.owner = owner;
        seat.slot_markets[0] = 3;
        seat.perp[0].base = 100;
    }
    seats[5].perp[0].base = -4;
    let house = HouseSeat::of(5, &owner).unwrap();
    assert_eq!(
        house_lots(&seats, None, house, 2),
        Ok(-4),
        "the house seat's base, from any fill of any of its orders"
    );
    assert_eq!(house_lots(&seats, None, house, 1), Ok(0), "no slot there");
    assert_eq!(house_lots(&seats, None, HouseSeat::default(), 2), Ok(0));
    assert_eq!(
        house_lots(&seats, None, HouseSeat::of(5, &[8u8; 32]).unwrap(), 2),
        Ok(0),
        "a record for another owner names no house seat"
    );
    seats[5].status = 0;
    assert_eq!(
        house_lots(&seats, None, house, 2),
        Ok(0),
        "a seat given back"
    );
    seats[5].status = SEAT_OPEN;
    seats[5].overflow_count = 1;
    assert_eq!(
        house_lots(&seats, None, house, 2),
        Err(E::ChainIncomplete),
        "a house seat holding positions in the pool is read only with the pool"
    );
    assert!(!holds_house_position(&seats[4], 0));
    assert!(holds_house_position(&seats[4], 1 << 2));
    assert!(!holds_house_position(&seats[4], 1 << 1));
}

/// The steps one at a time, as the current rule writes them: a step whose index would
/// not fit moves neither the index nor the carry.
fn one_at_a_time(mut index: i64, mut carry: i32, units: i128, count: u64) -> (i64, i32) {
    for _ in 0..count {
        let Some(total) = units.checked_add(i128::from(carry)) else {
            continue;
        };
        let whole = total / 65_536;
        let left = total - whole * 65_536;
        if let Some(moved) = i64::try_from(i128::from(index) + whole)
            .ok()
            .filter(|_| i32::try_from(left).is_ok())
        {
            index = moved;
            carry = i32::try_from(left).unwrap();
        }
    }
    (index, carry)
}

proptest! {
    #[test]
    fn steps_in_closed_form_equal_steps_one_at_a_time(
        index in prop_oneof![
            any::<i64>(),
            (i64::MAX - 1_000_000)..=i64::MAX,
            i64::MIN..=(i64::MIN + 1_000_000),
            -1_000i64..=1_000,
        ],
        carry in -65_535i32..=65_535,
        units in prop_oneof![
            -300_000i128..=300_000,
            -(1i128 << 70)..=(1i128 << 70),
            (-1i128 << 100)..=(1i128 << 100),
        ],
        count in 0u64..=300,
    ) {
        prop_assert_eq!(
            apply_steps(index, carry, units, count),
            one_at_a_time(index, carry, units, count)
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum Change {
    House(i64),
    Mark {
        price: u64,
        age: i64,
    },
    Health(bool),
    Toggle,
    /// The market is paused or resumed.
    MarketPause,
    /// The exchange is paused or unpaused as the operator does it (`Market::pause_exchange`).
    ExchangePause,
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        3 => (-60i64..=60).prop_map(Change::House),
        3 => (prop_oneof![1 => Just(0u64), 6 => 1u64..=2_000_000_000], 0i64..=8)
            .prop_map(|(price, age)| Change::Mark { price, age }),
        1 => any::<bool>().prop_map(Change::Health),
        2 => Just(Change::Toggle),
        1 => Just(Change::MarketPause),
        1 => Just(Change::ExchangePause),
    ]
}

fn settings() -> impl Strategy<Value = FundingRateParams> {
    (
        0u32..=3_000_000,
        0u32..=30_000_000,
        1u64..=200_000_000_000,
        0u32..=1_000_000,
        0u16..=120,
    )
        .prop_map(
            |(base_micro_bp, skew_max_micro_bp, scale_atoms, mult_ppm, cap_bps)| {
                FundingRateParams {
                    base_micro_bp,
                    skew_max_micro_bp,
                    scale_atoms,
                    mult_ppm,
                    cap_bps,
                }
            },
        )
}

/// One random history: the step length, the rate's settings, the start, the end, the
/// changes at their times and the extra calls.
#[derive(Clone, Debug)]
struct History {
    interval: i64,
    max_age: i64,
    rate: FundingRateParams,
    start: i64,
    end: i64,
    changes: Vec<(i64, Change)>,
    calls: Vec<i64>,
}

fn history(intervals: core::ops::RangeInclusive<i64>, span: i64) -> impl Strategy<Value = History> {
    (intervals, 0i64..=12, settings(), 0i64..=50, 0i64..=span)
        .prop_flat_map(move |(interval, max_age, rate, start, length)| {
            let end = start + length;
            (
                Just((interval, max_age, rate, start, end)),
                proptest::collection::vec((start..=end, change()), 0..24),
                proptest::collection::vec(start..=end, 0..32),
            )
        })
        .prop_map(
            |((interval, max_age, rate, start, end), mut changes, mut calls)| {
                changes.sort_by_key(|(at, _)| *at);
                calls.sort_unstable();
                History {
                    interval,
                    max_age,
                    rate,
                    start,
                    end,
                    changes,
                    calls,
                }
            },
        )
}

fn start_inputs(h: &History) -> StepInputs {
    StepInputs {
        interval: h.interval,
        mark: 1_000,
        publish_time: h.start,
        max_price_age: h.max_age,
        healthy: true,
        market_paused: false,
        exchange_paused: false,
        pauses: PauseRecord::default(),
        rate: h.rate,
    }
}

/// The engine run on `h` with a call at every time in `calls` besides the changes, each
/// change settling the clock first as every instruction that makes one does.
fn engine_run(h: &History, calls: &[i64]) -> (i64, i32, FundingClock) {
    let mut market = Market::new(start_inputs(h), h.start);
    let mut calls = calls.iter().peekable();
    for (at, change) in &h.changes {
        while let Some(call) = calls.next_if(|call| **call <= *at) {
            market.settle(*call);
        }
        match *change {
            Change::House(delta) => market.house(*at, delta),
            Change::Mark { price, age } => market.sync(*at, price, at - age),
            Change::Health(healthy) => {
                market.settle(*at);
                market.inputs.healthy = healthy;
            }
            Change::Toggle => {
                let to = if market.clock.session == SESSION_OPEN {
                    SESSION_CLOSED
                } else {
                    SESSION_OPEN
                };
                market.session(*at, to).unwrap();
            }
            Change::MarketPause => {
                market.settle(*at);
                market.inputs.market_paused = !market.inputs.market_paused;
            }
            Change::ExchangePause => market.pause_exchange(*at, !market.inputs.exchange_paused),
        }
    }
    for call in calls {
        market.settle(*call);
    }
    market.settle(h.end);
    (
        market.book.funding_index,
        market.book.funding_carry,
        market.clock,
    )
}

/// The same history, second by second: the open seconds and the users' lot-seconds of
/// each step are summed one second at a time, a second counting only while the session
/// is open and neither the market nor the exchange is paused, and each step that ends by
/// the end is written alone with the inputs in force at its end, before the changes made
/// at that instant. Returns the index, the carry, the rate of the last step, its end and
/// the next one's.
fn model(h: &History) -> (i64, i32, i64, i64, i64) {
    let (mut house, mut mark, mut published, mut healthy, mut open) =
        (0i64, 1_000u64, h.start, true, true);
    let (mut market_paused, mut exchange_paused) = (false, false);
    let (mut index, mut carry, mut rate) = (0i64, 0i32, 0i64);
    let mut end_of_step = (h.start.div_euclid(h.interval) + 1) * h.interval;
    let mut stepped = h.start;
    let (mut seconds, mut held) = (0i64, 0i128);
    for now in h.start..=h.end {
        if now == end_of_step {
            rate = 0;
            let fresh = now - published >= 0 && now - published <= h.max_age;
            if seconds > 0 && healthy && mark > 0 && fresh {
                let average = held / i128::from(seconds);
                let skew = average.saturating_mul(i128::from(mark));
                let charged = funding_rate_micro_bp(&h.rate, skew, false).unwrap();
                let units = i128::from(mark)
                    .checked_mul(i128::from(charged))
                    .and_then(|a| a.checked_mul(65_536))
                    .and_then(|a| a.checked_mul(i128::from(seconds)))
                    .map(|a| a / STEP_DENOMINATOR);
                if let Some(units) = units {
                    (index, carry) = one_at_a_time(index, carry, units, 1);
                    rate = charged;
                }
            }
            stepped = now;
            end_of_step += h.interval;
            seconds = 0;
            held = 0;
        }
        for (_, change) in h.changes.iter().filter(|(at, _)| *at == now) {
            match *change {
                Change::House(delta) => house += delta,
                Change::Mark { price, age } => {
                    mark = price;
                    published = now - age;
                }
                Change::Health(to) => healthy = to,
                Change::Toggle => open = !open,
                Change::MarketPause => market_paused = !market_paused,
                Change::ExchangePause => exchange_paused = !exchange_paused,
            }
        }
        if now < h.end && open && !market_paused && !exchange_paused {
            seconds += 1;
            held += -i128::from(house);
        }
    }
    (index, carry, rate, stepped, end_of_step)
}

fn check(h: &History) -> Result<(), TestCaseError> {
    let (index, carry, clock) = engine_run(h, &h.calls);
    let (only_changes_index, only_changes_carry, only_changes) = engine_run(h, &[]);
    let (model_index, model_carry, model_rate, model_stepped, model_due) = model(h);
    prop_assert_eq!(
        (index, carry),
        (model_index, model_carry),
        "index and carry"
    );
    prop_assert_eq!(clock.rate, model_rate, "the published rate");
    prop_assert_eq!(clock.stepped_at, model_stepped, "the last step's end");
    prop_assert_eq!(clock.due, model_due, "the next step's end");
    prop_assert_eq!(
        (only_changes_index, only_changes_carry, only_changes),
        (index, carry, clock),
        "the extra calls changed nothing"
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn no_schedule_of_calls_changes_the_index_the_carry_or_the_rate(
        h in history(1..=7, 240)
    ) {
        check(&h)?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn no_schedule_of_calls_changes_hourly_steps_either(h in history(3_600..=3_600, 30_000)) {
        let mut h = h;
        h.max_age = 3 * HOUR;
        check(&h)?;
    }
}

/// The units charged over `0..=end` to users net long `users` lots at a fresh mark, with
/// the exchange's pause flipped at each of `flips` and the clock settled at each of
/// `calls`, a call at a flip's time landing before it and no settle sent with a flip;
/// and the units the same history charges second by second, a second counting only while
/// the exchange is not paused. A pause no call lands in cannot be seen by the clock, and
/// is charged like the seconds around it: the operator's settle with every pause and the
/// crank's call each minute leave none.
fn unsettled_pauses(
    interval: i64,
    users: i64,
    flips: &[i64],
    calls: &[i64],
    end: i64,
) -> (i128, i128) {
    paused_history(interval, users, flips, calls, end, false)
}

/// `unsettled_pauses`, each flip recorded with its time as `set_paused` records it on
/// the next layout when `recorded`, and only the flag flipped otherwise.
fn paused_history(
    interval: i64,
    users: i64,
    flips: &[i64],
    calls: &[i64],
    end: i64,
    recorded: bool,
) -> (i128, i128) {
    let mut at = inputs(interval, MARK, 0);
    at.max_price_age = 2 * end + interval;
    let mut market = Market::new(at, 0);
    market.house(0, -users);
    let mut events: Vec<(i64, bool)> = flips
        .iter()
        .map(|t| (*t, true))
        .chain(calls.iter().map(|t| (*t, false)))
        .collect();
    events.sort_unstable();
    for (time, flip) in events {
        match (flip, recorded) {
            (true, true) => market.pause_recorded(time),
            (true, false) => market.inputs.exchange_paused = !market.inputs.exchange_paused,
            (false, _) => {
                market.settle(time);
            }
        }
    }
    market.settle(end);

    let rate = rate_for(users, MARK);
    let (mut paused, mut seconds, mut charged) = (false, 0u32, 0i128);
    for now in 0..=end {
        if now > 0 && now % interval == 0 {
            charged += step_units(MARK, rate, seconds).unwrap();
            seconds = 0;
        }
        paused ^= flips.iter().filter(|t| **t == now).count() % 2 == 1;
        if now < end && !paused {
            seconds += 1;
        }
    }
    (market.funding_units(), charged)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn an_exchange_pause_a_call_lands_in_is_never_charged_though_no_call_came_with_it(
        interval in 1i64..=9,
        users in 1i64..=60_000,
        flips in proptest::collection::vec(0i64..=200, 0..8),
        calls in proptest::collection::vec(0i64..=200, 0..24),
    ) {
        let mut flips = flips;
        flips.sort_unstable();
        flips.dedup();
        let mut calls = calls;
        calls.extend(flips.iter().skip(1).step_by(2));
        let (engine, model) = unsettled_pauses(interval, users, &flips, &calls, 200);
        prop_assert!(engine >= 0);
        prop_assert!(engine <= model, "engine {} model {}", engine, model);
    }

    #[test]
    fn an_exchange_pause_settled_at_every_second_after_it_matches_its_unpaused_seconds(
        interval in 1i64..=9,
        users in 1i64..=60_000,
        flips in proptest::collection::vec(0i64..=200, 0..8),
    ) {
        let mut flips = flips;
        flips.sort_unstable();
        flips.dedup();
        let calls: Vec<i64> = flips.iter().map(|t| t + 1).filter(|t| *t <= 200).collect();
        let every: Vec<i64> = (0..=200).collect();
        let (sparse, _) = unsettled_pauses(interval, users, &flips, &calls, 200);
        let (dense, model) = unsettled_pauses(interval, users, &flips, &every, 200);
        prop_assert!(sparse <= dense);
        let lost_seconds = i128::try_from(flips.len()).unwrap();
        let per_second = step_units(MARK, rate_for(users, MARK), 1).unwrap() + 1;
        prop_assert!(model - dense <= lost_seconds * per_second * 2);
    }

    #[test]
    fn a_recorded_pause_is_never_charged_whatever_the_settles(
        interval in 1i64..=9,
        users in 1i64..=60_000,
        flips in proptest::collection::vec(0i64..=200, 0..12),
        calls in proptest::collection::vec(0i64..=200, 0..24),
    ) {
        let mut flips = flips;
        flips.sort_unstable();
        flips.dedup();
        let (engine, model) = paused_history(interval, users, &flips, &calls, 200, true);
        prop_assert!(engine >= 0);
        prop_assert!(engine <= model, "engine {} model {}", engine, model);
    }

    #[test]
    fn a_recorded_pause_with_two_changes_at_most_between_settles_charges_exactly_the_unpaused_seconds(
        interval in 1i64..=9,
        users in 1i64..=60_000,
        flips in proptest::collection::vec(0i64..=200, 0..12),
        calls in proptest::collection::vec(0i64..=200, 0..24),
    ) {
        let mut flips = flips;
        flips.sort_unstable();
        flips.dedup();
        let mut calls = calls;
        calls.extend(flips.iter().skip(2).step_by(2));
        let (engine, model) = paused_history(interval, users, &flips, &calls, 200, true);
        prop_assert_eq!(engine, model);
    }

    #[test]
    fn with_a_settle_in_every_pause_no_schedule_of_calls_changes_the_index_the_carry_or_the_rate(
        interval in 1i64..=40,
        users in 1i64..=60_000,
        flips in proptest::collection::vec(0i64..=400, 0..16),
        within in proptest::collection::vec(0.0f64..1.0, 8),
        extra in proptest::collection::vec(0i64..=400, 0..32),
    ) {
        let mut flips = flips;
        flips.sort_unstable();
        flips.dedup();
        let settles: Vec<i64> = flips
            .chunks(2)
            .zip(&within)
            .map(|(pause, at)| match pause {
                [paused, resumed] => paused + ((resumed - paused) as f64 * at) as i64,
                _ => pause[0],
            })
            .collect();
        let gated = gated_history(interval, users, &flips, &settles, 400);
        let mut every = settles.clone();
        every.extend(extra);
        let busy = gated_history(interval, users, &flips, &every, 400);
        prop_assert!(gated.resumes_allowed && busy.resumes_allowed);
        prop_assert_eq!(gated.units, gated.model, "exactly the unpaused seconds");
        prop_assert_eq!(
            (busy.units, busy.rate, busy.stepped_at),
            (gated.units, gated.rate, gated.stepped_at),
            "extra calls change nothing"
        );
    }
}

/// What a history of recorded pause changes and settles leaves: the units charged, the
/// rate and the end of the last step, the units a second-by-second model charges, and
/// whether every resume found the clock settled since its pause, as the next layout
/// requires before it resumes.
struct Gated {
    units: i128,
    rate: i64,
    stepped_at: i64,
    model: i128,
    resumes_allowed: bool,
}

/// `paused_history` with every flip recorded, an even flip a pause and an odd one a
/// resume, and a settle at a flip's own second landing after it.
fn gated_history(interval: i64, users: i64, flips: &[i64], settles: &[i64], end: i64) -> Gated {
    let mut at = inputs(interval, MARK, 0);
    at.max_price_age = 2 * end + interval;
    let mut market = Market::new(at, 0);
    market.house(0, -users);
    let mut events: Vec<(i64, u8)> = flips
        .iter()
        .map(|t| (*t, 0))
        .chain(settles.iter().map(|t| (*t, 1)))
        .collect();
    events.sort_unstable();
    let mut resumes_allowed = true;
    for (time, kind) in events {
        if kind == 1 {
            market.settle(time);
            continue;
        }
        if market.inputs.exchange_paused {
            resumes_allowed &= saw_last_pause_change(&market.clock, &market.inputs.pauses);
        }
        market.pause_recorded(time);
    }
    market.settle(end);
    let (_, model) = paused_history(interval, users, flips, &[], end, true);
    Gated {
        units: market.funding_units(),
        rate: market.clock.rate,
        stepped_at: market.clock.stepped_at,
        model,
        resumes_allowed,
    }
}

/// Alice holds a long through a step's end and sells it to Bob after the end but before
/// any call wrote the step; Carol holds the short throughout. Returns what each lost
/// from just before the sale to just after the step is written, in atoms.
fn who_pays(settle_before_the_fill: bool) -> [i128; 3] {
    let (mut w, m) = common::perp_world(common::perp_params(0));
    let price = 100_000;
    w.set_price(m, price);
    let alice = common::funded(&mut w, 100_000_000);
    let bob = common::funded(&mut w, 100_000_000);
    let carol = common::funded(&mut w, 100_000_000);
    common::buy_from(&mut w, m, alice, carol, price, 10);
    let mut clock = FundingClock::zeroed();
    start_clock(&mut clock, HOUR, w.now).unwrap();
    let step_end = clock.due;
    w.now = step_end - 5;
    w.set_price(m, price);
    let at = StepInputs {
        interval: HOUR,
        mark: price,
        publish_time: w.now,
        max_price_age: HOUR,
        healthy: true,
        market_paused: false,
        exchange_paused: false,
        pauses: PauseRecord::default(),
        rate: FundingRateParams {
            base_micro_bp: 50_000_000,
            skew_max_micro_bp: 0,
            scale_atoms: 1,
            mult_ppm: 1_000_000,
            cap_bps: 50,
        },
    };
    w.now = step_end + 1;
    let before = [alice, bob, carol].map(|seat| w.equity(seat));
    let mut settle = |w: &mut common::World| {
        touch_clock(&mut clock, &mut w.markets[m].book, &at, w.now, true).unwrap();
    };
    if settle_before_the_fill {
        settle(&mut w);
    }
    w.place(m, bob, common::limit(Side::Bid, price, 10))
        .unwrap();
    let sold = w
        .place(m, alice, common::ioc(Side::Ask, price, 10))
        .unwrap();
    assert_eq!(sold.filled, 10);
    settle(&mut w);
    let after = [alice, bob, carol].map(|seat| w.equity(seat));
    [0, 1, 2].map(|i| before[i] - after[i])
}

#[test]
fn whoever_holds_when_a_step_ends_pays_it_when_the_clock_settles_before_the_fill() {
    let [alice, bob, carol] = who_pays(true);
    let [alice_late, bob_late, carol_late] = who_pays(false);
    let step = bob_late - bob;
    assert!(step > 0, "the step charges the long side");
    assert_eq!(
        alice - alice_late,
        step,
        "settled first, Alice, who held through the step's end, pays it"
    );
    assert_eq!(
        carol, carol_late,
        "the short side's share is the same either way"
    );
    assert_eq!(
        bob, 0,
        "settled first, Bob, who opened after the step ended, pays nothing for it"
    );
}
