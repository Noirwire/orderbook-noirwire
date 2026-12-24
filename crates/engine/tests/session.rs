//! Market sessions (`docs/next-layout/05-markets-risk-funding-and-sessions.md`):
//! the effective session, the valuation mark, the close guard, the reopening rule and the
//! purpose table. Examples with one failure each, the worked vectors, then properties
//! against references that share no code with the module.

use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const HEALTHY: u8 = ORACLE_HEALTHY;
const DISLOCATED: u8 = ORACLE_DISLOCATED;
const SETTLING: u8 = ORACLE_SETTLING;
const ACTIVE: u8 = STATUS_ACTIVE;
const PAUSED: u8 = STATUS_PAUSED;
const REDUCE_ONLY: u8 = STATUS_REDUCE_ONLY;

fn open_session() -> SessionFields {
    SessionFields {
        asset_class: 1,
        session: SESSION_OPEN,
        session_changed_at: 0,
        reopen_until: 0,
        reopen_window: 300,
        close_age_max: 900,
        jump_band_bps: 500,
        close_guard_bps: 300,
    }
}

fn closed_at(changed_at: i64) -> SessionFields {
    SessionFields {
        session: SESSION_CLOSED,
        session_changed_at: changed_at,
        ..open_session()
    }
}

fn reopening(changed_at: i64, until: i64) -> SessionFields {
    SessionFields {
        session: SESSION_REOPENING,
        session_changed_at: changed_at,
        reopen_until: until,
        ..open_session()
    }
}

fn price(mark: u64, publish_time: i64) -> PriceFields {
    PriceFields {
        mark,
        publish_time,
        max_price_age: 60,
        oracle_health: HEALTHY,
        incident_open: 0,
    }
}

fn unhealthy(health: u8, p: PriceFields) -> PriceFields {
    PriceFields {
        oracle_health: health,
        incident_open: 1,
        ..p
    }
}

fn request(frozen: u64, target: u64) -> ReopenRequest {
    ReopenRequest {
        status: ACTIVE,
        oracle_health: HEALTHY,
        frozen_mark: frozen,
        frozen_publish_time: 1_000,
        observed_target: target,
        observed_publish_time: 2_000,
        max_move_bps: 100,
    }
}

#[test]
fn session_codes_round_trip_and_unknown_codes_are_not_sessions() {
    for session in [Session::Open, Session::Closed, Session::Reopening] {
        assert_eq!(Session::from_code(session.code()), Some(session));
    }
    assert_eq!(SESSION_OPEN, 0);
    assert_eq!(SESSION_CLOSED, 1);
    assert_eq!(SESSION_REOPENING, 2);
    assert_eq!(Session::from_code(3), None);
    let bad = SessionFields {
        session: 9,
        ..open_session()
    };
    assert_eq!(bad.stored(), Err(E::InvalidMarketParams));
    assert_eq!(bad.effective(0, 0), Err(E::InvalidMarketParams));
    assert_eq!(bad.valuation_mark(&price(5, 0), 0), None);
}

#[test]
fn a_reopening_ends_only_when_the_window_has_passed_and_the_mark_is_newer() {
    let end = |until, changed, published, now| {
        effective_session(Session::Reopening, until, changed, published, now)
    };
    assert_eq!(end(1_300, 1_000, 1_001, 1_300), Session::Open);
    assert_eq!(end(1_300, 1_000, 1_001, 1_299), Session::Reopening);
    assert_eq!(end(1_300, 1_000, 1_000, 9_999), Session::Reopening);
    assert_eq!(end(1_300, 1_000, 999, 9_999), Session::Reopening);
}

#[test]
fn closed_and_open_sessions_are_read_as_stored() {
    for now in [0, 1_000, 99_999] {
        assert_eq!(
            effective_session(Session::Closed, 0, 0, 5_000, now),
            Session::Closed
        );
        assert_eq!(
            effective_session(Session::Open, 0, 0, 5_000, now),
            Session::Open
        );
    }
}

#[test]
fn a_mark_stamped_in_the_future_has_no_age() {
    assert_eq!(mark_age(100, 40), Some(60));
    assert_eq!(mark_age(100, 100), Some(0));
    assert_eq!(mark_age(100, 101), None);
    assert_eq!(mark_age(i64::MIN, i64::MAX), None);
}

#[test]
fn an_open_market_values_at_a_live_mark_only() {
    let fields = open_session();
    assert_eq!(
        fields.valuation_mark(&price(716_500, 940), 1_000),
        Some(716_500)
    );
    assert_eq!(fields.valuation_mark(&price(716_500, 939), 1_000), None);
    assert_eq!(fields.valuation_mark(&price(716_500, 1_001), 1_000), None);
}

#[test]
fn a_closed_market_values_at_the_frozen_mark_however_old_until_the_limit() {
    let fields = closed_at(1_000);
    let frozen = price(716_500, 990);
    let at = |now| fields.valuation_mark(&frozen, now);
    assert_eq!(at(1_000), Some(716_500));
    assert_eq!(at(1_000 + 3_600), Some(716_500));
    assert_eq!(at(1_000 + CLOSED_VALUATION_MAX), Some(716_500));
    assert_eq!(at(1_000 + CLOSED_VALUATION_MAX + 1), None);
    assert_eq!(at(999), None);
}

#[test]
fn a_zero_mark_is_never_a_valuation_price() {
    assert_eq!(closed_at(1_000).valuation_mark(&price(0, 990), 1_500), None);
    assert_eq!(open_session().valuation_mark(&price(0, 990), 1_000), None);
    assert_eq!(
        reopening(1_000, 1_300).valuation_mark(&price(0, 1_000), 1_100),
        None
    );
}

#[test]
fn nothing_values_a_position_while_the_health_is_not_healthy() {
    for health in [DISLOCATED, SETTLING] {
        let bad = |p| unhealthy(health, p);
        assert_eq!(
            open_session().valuation_mark(&bad(price(5, 990)), 1_000),
            None
        );
        assert_eq!(
            closed_at(1_000).valuation_mark(&bad(price(5, 990)), 1_500),
            None
        );
        assert_eq!(
            reopening(1_000, 1_300).valuation_mark(&bad(price(5, 1_000)), 1_100),
            None
        );
    }
    let flagged = PriceFields {
        incident_open: 1,
        ..price(5, 990)
    };
    assert_eq!(closed_at(1_000).valuation_mark(&flagged, 1_500), None);
}

#[test]
fn a_reopening_market_values_at_a_mark_published_at_or_after_the_reopening() {
    let fields = reopening(1_000, 1_300);
    assert_eq!(fields.valuation_mark(&price(5, 1_000), 1_100), Some(5));
    assert_eq!(fields.valuation_mark(&price(5, 1_050), 1_100), Some(5));
    assert_eq!(fields.valuation_mark(&price(5, 999), 1_100), None);
}

#[test]
fn a_reopening_that_has_ended_reads_as_open_and_needs_a_fresh_mark() {
    let fields = reopening(1_000, 1_300);
    assert_eq!(fields.valuation_mark(&price(5, 1_290), 1_310), Some(5));
    assert_eq!(fields.valuation_mark(&price(5, 1_200), 1_310), None);
}

#[test]
fn the_close_guard_vector() {
    let notional = 1_000u128 * 716_500;
    assert_eq!(notional, 716_500_000);
    let plain = guarded_initial_margin(notional, 2_000, 300, Session::Open).unwrap();
    assert_eq!(plain, 143_300_000);
    for session in [Session::Closed, Session::Reopening] {
        let guarded = guarded_initial_margin(notional, 2_000, 300, session).unwrap();
        assert_eq!(guarded, 164_795_000);
        assert_eq!(guarded - plain, 21_495_000);
    }
}

#[test]
fn initial_margin_rounds_up_and_the_guard_adds_to_the_rate() {
    assert_eq!(initial_margin_bps(2_000, 300, Session::Open), 2_000);
    assert_eq!(initial_margin_bps(2_000, 300, Session::Closed), 2_300);
    assert_eq!(
        initial_margin_bps(u16::MAX, u16::MAX, Session::Closed),
        131_070
    );
    assert_eq!(guarded_initial_margin(1, 2_000, 0, Session::Open), Ok(1));
    assert_eq!(
        guarded_initial_margin(0, 2_000, 300, Session::Closed),
        Ok(0)
    );
    assert_eq!(
        guarded_initial_margin(u128::MAX, 2_000, 0, Session::Open),
        Err(E::MathOverflow)
    );
}

#[test]
fn funding_is_stale_at_the_due_time_plus_the_grace() {
    assert_eq!(FUNDING_GRACE, 900);
    assert!(!funding_stale(8_399, 7_500));
    assert!(funding_stale(8_400, 7_500));
    assert!(!funding_stale(12_499, 11_600));
    assert!(funding_stale(12_500, 11_600));
    assert!(funding_stale(i64::MAX, i64::MAX));
}

#[test]
fn the_unwind_vector() {
    assert!(unwind_fill_allowed((100, 40), (-100, -40)));
    assert!(!unwind_fill_allowed((100, 40), (0, 60)));
    assert!(!unwind_fill_allowed((0, -60), (100, 40)));
}

#[test]
fn a_reduction_never_grows_or_flips() {
    assert!(reduces_without_flip(100, 40));
    assert!(reduces_without_flip(100, 0));
    assert!(reduces_without_flip(-100, -40));
    assert!(reduces_without_flip(100, 100));
    assert!(reduces_without_flip(0, 0));
    assert!(!reduces_without_flip(100, 101));
    assert!(!reduces_without_flip(100, -40));
    assert!(!reduces_without_flip(-100, 40));
    assert!(!reduces_without_flip(0, 1));
    assert!(!reduces_without_flip(0, -1));
    assert!(!reduces_without_flip(i64::MIN, i64::MAX));
    assert!(reduces_without_flip(i64::MIN, i64::MIN));
}

#[test]
fn the_exact_gap_vector() {
    let fields = closed_at(500);
    assert_eq!(
        fields.plan_reopen(&request(100_000, 100_000)),
        Ok(ReopenPath::Ordinary)
    );
    assert_eq!(
        fields.plan_reopen(&request(100_000, 101_000)),
        Ok(ReopenPath::Ordinary)
    );
    assert_eq!(
        fields.plan_reopen(&request(100_000, 101_009)),
        Ok(ReopenPath::OneStep)
    );
    let narrow = SessionFields {
        jump_band_bps: 50,
        ..fields
    };
    assert_eq!(
        narrow.check_settings(900, 100),
        Err(SessionRefusal::SessionParamsInvalid)
    );
}

#[test]
fn the_band_edges_are_exact_in_both_directions() {
    let fields = closed_at(500);
    let plan = |target| fields.plan_reopen(&request(100_000, target));
    assert_eq!(plan(105_000), Ok(ReopenPath::OneStep));
    assert_eq!(plan(105_001), Ok(ReopenPath::Incident));
    assert_eq!(plan(95_000), Ok(ReopenPath::OneStep));
    assert_eq!(plan(94_999), Ok(ReopenPath::Incident));
    assert_eq!(plan(99_000), Ok(ReopenPath::Ordinary));
    assert_eq!(plan(98_999), Ok(ReopenPath::OneStep));
}

#[test]
fn a_gap_beyond_the_band_is_a_path_not_a_refusal() {
    let fields = closed_at(500);
    assert_eq!(
        fields.plan_reopen(&request(100_000, 300_000)),
        Ok(ReopenPath::Incident)
    );
    assert_eq!(
        fields.plan_reopen(&request(100_000, 1)),
        Ok(ReopenPath::Incident)
    );
}

#[test]
fn a_print_that_is_not_newer_than_the_frozen_mark_is_refused() {
    let fields = closed_at(500);
    for observed in [1_000, 999, i64::MIN] {
        let req = ReopenRequest {
            observed_publish_time: observed,
            ..request(100_000, 100_000)
        };
        assert_eq!(
            fields.plan_reopen(&req),
            Err(SessionRefusal::ReopenNeedsFreshPrice)
        );
    }
}

#[test]
fn a_paused_or_dislocated_market_cannot_start_a_reopening() {
    let fields = closed_at(500);
    let paused = ReopenRequest {
        status: PAUSED,
        ..request(100_000, 100_000)
    };
    let dislocated = ReopenRequest {
        oracle_health: DISLOCATED,
        ..request(100_000, 100_000)
    };
    assert_eq!(
        fields.plan_reopen(&paused),
        Err(SessionRefusal::ReopenRefused)
    );
    assert_eq!(
        fields.plan_reopen(&dislocated),
        Err(SessionRefusal::ReopenRefused)
    );
    let settling = ReopenRequest {
        oracle_health: SETTLING,
        status: REDUCE_ONLY,
        ..request(100_000, 100_000)
    };
    assert_eq!(fields.plan_reopen(&settling), Ok(ReopenPath::Ordinary));
}

#[test]
fn the_health_check_comes_before_the_freshness_check() {
    let both = ReopenRequest {
        status: PAUSED,
        observed_publish_time: 0,
        ..request(100_000, 100_000)
    };
    assert_eq!(
        closed_at(500).plan_reopen(&both),
        Err(SessionRefusal::ReopenRefused)
    );
}

#[test]
fn only_a_closed_market_of_a_class_with_sessions_can_reopen() {
    let req = request(100_000, 100_000);
    assert_eq!(
        open_session().plan_reopen(&req),
        Err(SessionRefusal::SessionTransitionInvalid)
    );
    assert_eq!(
        reopening(500, 800).plan_reopen(&req),
        Err(SessionRefusal::SessionTransitionInvalid)
    );
    let crypto = SessionFields {
        asset_class: 0,
        ..closed_at(500)
    };
    assert_eq!(
        crypto.plan_reopen(&req),
        Err(SessionRefusal::SessionNotAllowed)
    );
    let unknown = SessionFields {
        asset_class: 4,
        ..closed_at(500)
    };
    assert_eq!(
        unknown.plan_reopen(&req),
        Err(SessionRefusal::SessionNotAllowed)
    );
    for class in [1, 3] {
        let fields = SessionFields {
            asset_class: class,
            ..closed_at(500)
        };
        assert!(fields.plan_reopen(&req).is_ok());
    }
    let index = SessionFields {
        asset_class: 2,
        ..closed_at(500)
    };
    assert_eq!(
        index.plan_reopen(&req),
        Err(SessionRefusal::SessionNotAllowed),
        "an index market is always open, as the funding clock's sessions say"
    );
}

#[test]
fn a_frozen_mark_of_zero_takes_the_ordinary_first_price_path() {
    assert_eq!(
        closed_at(500).plan_reopen(&request(0, 50_000)),
        Ok(ReopenPath::Ordinary)
    );
}

#[test]
fn a_close_needs_a_healthy_fresh_clean_unpaused_market() {
    let fields = open_session();
    let ok = price(5, 100);
    assert_eq!(fields.check_close(&ok, ACTIVE, 1_000), Ok(()));
    assert_eq!(fields.check_close(&ok, REDUCE_ONLY, 1_000), Ok(()));
    assert_eq!(fields.check_close(&ok, ACTIVE, 1_000), Ok(()));
    let edge = price(5, 100);
    assert_eq!(fields.check_close(&edge, ACTIVE, 1_000), Ok(()));
    let too_old = price(5, 99);
    let refused = Err(SessionRefusal::SessionTransitionInvalid);
    assert_eq!(fields.check_close(&too_old, ACTIVE, 1_000), refused);
    assert_eq!(fields.check_close(&price(5, 1_001), ACTIVE, 1_000), refused);
    assert_eq!(fields.check_close(&ok, PAUSED, 1_000), refused);
    assert_eq!(
        fields.check_close(&unhealthy(DISLOCATED, ok), ACTIVE, 1_000),
        refused
    );
    assert_eq!(
        fields.check_close(&unhealthy(SETTLING, ok), ACTIVE, 1_000),
        refused
    );
    let flagged = PriceFields {
        incident_open: 1,
        ..ok
    };
    assert_eq!(fields.check_close(&flagged, ACTIVE, 1_000), refused);
}

#[test]
fn a_close_is_refused_from_closed_and_for_a_crypto_market() {
    let ok = price(5, 100);
    assert_eq!(
        closed_at(10).check_close(&ok, ACTIVE, 1_000),
        Err(SessionRefusal::SessionTransitionInvalid)
    );
    assert_eq!(reopening(10, 310).check_close(&ok, ACTIVE, 1_000), Ok(()));
    let crypto = SessionFields {
        asset_class: 0,
        ..open_session()
    };
    assert_eq!(
        crypto.check_close(&ok, ACTIVE, 1_000),
        Err(SessionRefusal::SessionNotAllowed)
    );
}

#[test]
fn a_close_freezes_the_mark_and_clears_the_window() {
    let mut fields = reopening(900, 1_200);
    fields.apply_close(1_000);
    assert_eq!(fields.session, SESSION_CLOSED);
    assert_eq!(fields.session_changed_at, 1_000);
    assert_eq!(fields.reopen_until, 0);
}

#[test]
fn a_reopening_starts_only_when_the_health_after_the_step_is_healthy() {
    let mut fields = closed_at(500);
    assert_eq!(fields.apply_reopening(2_000, DISLOCATED), Ok(false));
    assert_eq!(fields.apply_reopening(2_000, SETTLING), Ok(false));
    assert_eq!(fields, closed_at(500));
    assert_eq!(fields.apply_reopening(2_000, HEALTHY), Ok(true));
    assert_eq!(fields.session, SESSION_REOPENING);
    assert_eq!(fields.session_changed_at, 2_000);
    assert_eq!(fields.reopen_until, 2_300);
}

#[test]
fn a_reopening_window_that_overflows_is_refused_and_changes_nothing() {
    let mut fields = closed_at(500);
    assert_eq!(
        fields.apply_reopening(i64::MAX, HEALTHY),
        Err(E::MathOverflow)
    );
    assert_eq!(fields, closed_at(500));
}

#[test]
fn settings_are_checked_against_their_ranges() {
    let check = |f: SessionFields| f.check_settings(900, 100);
    assert_eq!(check(open_session()), Ok(()));
    let bad = Err(SessionRefusal::SessionParamsInvalid);
    assert_eq!(
        check(SessionFields {
            jump_band_bps: 0,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            jump_band_bps: 99,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            jump_band_bps: 100,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            jump_band_bps: 5_000,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            jump_band_bps: 5_001,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            close_guard_bps: 0,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            close_guard_bps: 5_000,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            close_guard_bps: 5_001,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            reopen_window: 0,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            reopen_window: 3_600,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            reopen_window: 3_601,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            close_age_max: 0,
            ..open_session()
        }),
        bad
    );
    assert_eq!(
        check(SessionFields {
            close_age_max: 900,
            ..open_session()
        }),
        Ok(())
    );
    assert_eq!(
        check(SessionFields {
            close_age_max: 901,
            ..open_session()
        }),
        bad
    );
}

type Cell = (&'static str, Answer);

const CLOSED_ERR: Answer = Answer::Refused(SessionRefusal::SessionClosed);
const RULES_ERR: Answer = Answer::Refused(SessionRefusal::ExistingRules);

fn written_table() -> Vec<(Purpose, [Cell; 4])> {
    use Answer::{Allowed, Special as Sp};
    use Special::*;
    vec![
        (
            Purpose::PlaceAddsExposure,
            [
                ("refused (SessionClosed)", CLOSED_ERR),
                ("refused", CLOSED_ERR),
                (
                    "allowed (funding not stale, health, status)",
                    Sp(UnlessFundingStale),
                ),
                ("refused (existing rules)", RULES_ERR),
            ],
        ),
        (
            Purpose::PlaceReduces,
            [
                ("allowed with the unwind rule", Sp(UnwindOnly)),
                ("allowed, same rule", Sp(UnwindOnly)),
                ("allowed", Allowed),
                ("allowed (status gate of the existing rules)", Allowed),
            ],
        ),
        (
            Purpose::Cancel,
            [
                ("allowed", Allowed),
                ("allowed", Allowed),
                ("allowed", Allowed),
                ("allowed", Allowed),
            ],
        ),
        (
            Purpose::FillAsTaker,
            [
                ("only a reduction under the unwind rule", Sp(UnwindOnly)),
                ("same", Sp(UnwindOnly)),
                ("allowed with margin", Allowed),
                ("reductions only", Sp(ReductionsOnly)),
            ],
        ),
        (
            Purpose::FillAsMaker,
            [
                (
                    "only a reduction; a growing maker is released",
                    Sp(UnwindOnly),
                ),
                ("same", Sp(UnwindOnly)),
                (
                    "allowed; stale funding releases a growing maker",
                    Sp(UnlessFundingStale),
                ),
                ("reductions only", Sp(ReductionsOnly)),
            ],
        ),
        (
            Purpose::LiquidateThisMarket,
            [
                ("refused (frozen mark is not an action price)", CLOSED_ERR),
                ("refused", CLOSED_ERR),
                ("allowed", Allowed),
                ("refused for this market", RULES_ERR),
            ],
        ),
        (
            Purpose::LiquidateOtherMarket,
            [
                ("allowed, this leg at valuation_mark", Sp(AtValuationMark)),
                (
                    "allowed, this leg at the reopening mark",
                    Sp(AtValuationMark),
                ),
                ("allowed", Allowed),
                (
                    "allowed only if every leg has a valuation_mark",
                    Sp(OnlyWithValuationMark),
                ),
            ],
        ),
        (
            Purpose::Withdraw,
            [
                (
                    "allowed, each leg at valuation_mark plus guard",
                    Sp(AtValuationMark),
                ),
                ("same", Sp(AtValuationMark)),
                ("allowed", Allowed),
                (
                    "refused when a leg has no valuation_mark",
                    Sp(OnlyWithValuationMark),
                ),
            ],
        ),
        (
            Purpose::FundOrDeposit,
            [
                ("allowed (adds cash only)", Allowed),
                ("allowed", Allowed),
                ("allowed", Allowed),
                ("allowed", Allowed),
            ],
        ),
        (
            Purpose::VaultValuation,
            [
                (
                    "refused while the vault holds a position here",
                    Sp(RefusedWhileHolding),
                ),
                ("refused until the effective session is open", CLOSED_ERR),
                ("allowed", Allowed),
                ("refused", RULES_ERR),
            ],
        ),
        (
            Purpose::EntryFire,
            [
                ("refused", CLOSED_ERR),
                ("refused", CLOSED_ERR),
                ("allowed", Sp(UnlessFundingStale)),
                ("refused", RULES_ERR),
            ],
        ),
        (
            Purpose::ExitFire,
            [
                ("refused (frozen mark is not an action price)", CLOSED_ERR),
                (
                    "allowed only with a fresh healthy synced mark",
                    Sp(NeedsFreshSyncedMark),
                ),
                ("allowed", Allowed),
                ("refused", RULES_ERR),
            ],
        ),
        (
            Purpose::MoveIsolatedIn,
            [
                ("refused", CLOSED_ERR),
                ("refused", CLOSED_ERR),
                ("allowed", Allowed),
                ("refused", RULES_ERR),
            ],
        ),
        (
            Purpose::MoveIsolatedOut,
            [
                (
                    "allowed with the cross requirement using the guard",
                    Sp(AtValuationMark),
                ),
                ("same", Sp(AtValuationMark)),
                ("allowed", Allowed),
                (
                    "allowed only if valuation exists",
                    Sp(OnlyWithValuationMark),
                ),
            ],
        ),
        (
            Purpose::FundingStep,
            [
                ("suspended", Sp(Suspended)),
                ("suspended", Sp(Suspended)),
                ("runs", Allowed),
                ("refused while not healthy", RULES_ERR),
            ],
        ),
        (
            Purpose::SyncPrice,
            [
                ("refused when healthy", CLOSED_ERR),
                ("allowed", Allowed),
                ("allowed", Allowed),
                ("allowed", Allowed),
            ],
        ),
    ]
}

#[test]
fn the_table_matches_the_written_table_row_by_row() {
    let written = written_table();
    assert_eq!(written.len(), PURPOSE_TABLE.len());
    for (row, (purpose, cells)) in PURPOSE_TABLE.iter().zip(written.iter()) {
        println!(
            "{:?}: closed {:?} | reopening {:?} | open {:?} | incident {:?}",
            row.purpose, row.closed, row.reopening, row.open, row.incident
        );
        assert_eq!(row.purpose, *purpose);
        for (name, ours, (text, expected)) in [
            ("closed", row.closed, cells[0]),
            ("reopening", row.reopening, cells[1]),
            ("open", row.open, cells[2]),
            ("incident", row.incident, cells[3]),
        ] {
            assert_eq!(
                ours, expected,
                "{purpose:?} {name}: the written table says {text}"
            );
        }
    }
}

#[test]
fn every_purpose_appears_once_and_has_an_answer_in_every_state() {
    let purposes = [
        Purpose::PlaceAddsExposure,
        Purpose::PlaceReduces,
        Purpose::Cancel,
        Purpose::FillAsTaker,
        Purpose::FillAsMaker,
        Purpose::LiquidateThisMarket,
        Purpose::LiquidateOtherMarket,
        Purpose::Withdraw,
        Purpose::FundOrDeposit,
        Purpose::VaultValuation,
        Purpose::EntryFire,
        Purpose::ExitFire,
        Purpose::MoveIsolatedIn,
        Purpose::MoveIsolatedOut,
        Purpose::FundingStep,
        Purpose::SyncPrice,
    ];
    assert_eq!(purposes.len(), PURPOSE_TABLE.len());
    for purpose in purposes {
        let rows = PURPOSE_TABLE
            .iter()
            .filter(|r| r.purpose == purpose)
            .count();
        assert_eq!(rows, 1, "{purpose:?}");
    }
}

#[test]
fn a_cancel_and_a_deposit_are_allowed_everywhere() {
    for session in [Session::Open, Session::Closed, Session::Reopening] {
        for incident in [false, true] {
            let state = MarketState { session, incident };
            assert_eq!(answer(Purpose::Cancel, state), Answer::Allowed);
            assert_eq!(answer(Purpose::FundOrDeposit, state), Answer::Allowed);
        }
    }
}

#[test]
fn the_incident_column_answers_for_an_open_session() {
    let state = MarketState {
        session: Session::Open,
        incident: true,
    };
    assert_eq!(answer(Purpose::FundingStep, state), RULES_ERR);
    assert_eq!(
        answer(Purpose::FillAsTaker, state),
        Answer::Special(Special::ReductionsOnly)
    );
    assert_eq!(answer(Purpose::PlaceReduces, state), Answer::Allowed);
}

#[test]
fn an_incident_in_a_closed_or_reopening_market_keeps_the_unwind_rule() {
    for session in [Session::Closed, Session::Reopening] {
        let state = MarketState {
            session,
            incident: true,
        };
        for purpose in [
            Purpose::PlaceReduces,
            Purpose::FillAsTaker,
            Purpose::FillAsMaker,
        ] {
            assert_eq!(answer(purpose, state), Answer::Special(Special::UnwindOnly));
        }
        assert_eq!(
            answer(Purpose::Withdraw, state),
            Answer::Special(Special::OnlyWithValuationMark)
        );
        assert_eq!(answer(Purpose::SyncPrice, state), Answer::Allowed);
    }
}

#[test]
fn nothing_that_adds_risk_is_allowed_in_a_closed_or_reopening_market() {
    for session in [Session::Closed, Session::Reopening] {
        for incident in [false, true] {
            let state = MarketState { session, incident };
            for purpose in [
                Purpose::PlaceAddsExposure,
                Purpose::LiquidateThisMarket,
                Purpose::EntryFire,
                Purpose::MoveIsolatedIn,
            ] {
                assert!(
                    matches!(answer(purpose, state), Answer::Refused(_)),
                    "{purpose:?} {state:?}"
                );
            }
        }
    }
}

fn session_strategy() -> impl Strategy<Value = Session> {
    prop_oneof![
        Just(Session::Open),
        Just(Session::Closed),
        Just(Session::Reopening)
    ]
}

fn health_strategy() -> impl Strategy<Value = u8> {
    prop_oneof![Just(HEALTHY), Just(DISLOCATED), Just(SETTLING)]
}

fn reference_effective(
    stored: Session,
    until: i64,
    changed: i64,
    published: i64,
    now: i64,
) -> Session {
    match stored {
        Session::Reopening => {
            let window_over = now - until >= 0;
            let refreshed = published - changed > 0;
            if window_over && refreshed {
                Session::Open
            } else {
                Session::Reopening
            }
        }
        other => other,
    }
}

fn reference_valuation(f: &SessionFields, p: &PriceFields, now: i64) -> Option<u64> {
    let stored = Session::from_code(f.session)?;
    let eff = reference_effective(
        stored,
        f.reopen_until,
        f.session_changed_at,
        p.publish_time,
        now,
    );
    let clean = p.oracle_health == HEALTHY && p.incident_open == 0;
    let age = i128::from(now) - i128::from(p.publish_time);
    let live = clean && p.mark > 0 && age >= 0 && age <= i128::from(p.max_price_age);
    if eff == Session::Open && live {
        return Some(p.mark);
    }
    let since_change = i128::from(now) - i128::from(f.session_changed_at);
    if eff == Session::Closed
        && p.mark > 0
        && since_change >= 0
        && since_change <= i128::from(CLOSED_VALUATION_MAX)
        && clean
    {
        return Some(p.mark);
    }
    if eff == Session::Reopening
        && p.mark > 0
        && clean
        && i128::from(p.publish_time) > i128::from(f.session_changed_at) - 1
    {
        return Some(p.mark);
    }
    None
}

proptest! {
    #[test]
    fn the_effective_session_matches_the_reference(
        stored in session_strategy(),
        until in -50i64..50,
        changed in -50i64..50,
        published in -50i64..50,
        now in -50i64..50,
    ) {
        prop_assert_eq!(
            effective_session(stored, until, changed, published, now),
            reference_effective(stored, until, changed, published, now)
        );
    }

    #[test]
    fn the_effective_session_never_leaves_open_or_closed_and_only_ends_a_reopening(
        stored in session_strategy(),
        until in -50i64..50,
        changed in -50i64..50,
        published in -50i64..50,
        now in -50i64..50,
    ) {
        let eff = effective_session(stored, until, changed, published, now);
        if stored != Session::Reopening {
            prop_assert_eq!(eff, stored);
        }
        if eff == Session::Open && stored == Session::Reopening {
            prop_assert!(now >= until);
            prop_assert!(published > changed);
        }
    }

    #[test]
    fn the_valuation_mark_matches_the_reference(
        stored in session_strategy(),
        changed in 0i64..2_000_000,
        window in 0i64..4_000,
        published in 0i64..2_000_000,
        now in 0i64..2_000_000,
        mark in prop_oneof![Just(0u64), 1u64..1_000_000],
        max_age in 0u32..200,
        health in health_strategy(),
        flagged in 0u8..2,
    ) {
        let fields = SessionFields {
            session: stored.code(),
            session_changed_at: changed,
            reopen_until: changed + window,
            ..open_session()
        };
        let p = PriceFields {
            mark,
            publish_time: published,
            max_price_age: max_age,
            oracle_health: health,
            incident_open: flagged,
        };
        prop_assert_eq!(fields.valuation_mark(&p, now), reference_valuation(&fields, &p, now));
    }

    #[test]
    fn a_valuation_mark_is_never_zero_and_never_exists_in_an_incident(
        stored in session_strategy(),
        changed in 0i64..1_000,
        published in 0i64..1_000,
        now in 0i64..1_000_000,
        mark in 0u64..10,
        health in health_strategy(),
    ) {
        let fields = SessionFields {
            session: stored.code(),
            session_changed_at: changed,
            reopen_until: changed + 300,
            ..open_session()
        };
        let p = PriceFields {
            mark,
            publish_time: published,
            max_price_age: 60,
            oracle_health: health,
            incident_open: u8::from(health != HEALTHY),
        };
        if let Some(found) = fields.valuation_mark(&p, now) {
            prop_assert!(found > 0);
            prop_assert_eq!(health, HEALTHY);
            prop_assert_eq!(found, mark);
        }
    }

    #[test]
    fn the_reopening_path_matches_an_exact_reference(
        frozen in 1u64..1_000_000_000,
        target in 1u64..1_000_000_000,
        max_move in 0u16..1_000,
        extra in 0u16..4_000,
    ) {
        let band = max_move + extra;
        let fields = SessionFields { jump_band_bps: band, ..closed_at(500) };
        let req = ReopenRequest { max_move_bps: max_move, ..request(frozen, target) };
        let distance = i128::from(target) - i128::from(frozen);
        let distance = distance.abs();
        let allowed = |bps: u16| i128::from(frozen) * i128::from(bps) / 10_000;
        let expected = if distance <= allowed(max_move) {
            ReopenPath::Ordinary
        } else if distance <= allowed(band) {
            ReopenPath::OneStep
        } else {
            ReopenPath::Incident
        };
        prop_assert_eq!(fields.plan_reopen(&req), Ok(expected));
    }

    #[test]
    fn a_reopening_gap_is_never_judged_by_the_floored_basis_point_number(
        frozen in 10_000u64..1_000_000,
        step in 1u64..10_000,
    ) {
        let fields = SessionFields { jump_band_bps: 500, ..closed_at(500) };
        let target = frozen + step;
        let req = request(frozen, target);
        let floored = u128::from(step) * 10_000 / u128::from(frozen);
        let exact_beyond = u128::from(step) * 10_000 > 100 * u128::from(frozen);
        let ordinary = fields.plan_reopen(&req) == Ok(ReopenPath::Ordinary);
        prop_assert_eq!(ordinary, !exact_beyond);
        if floored <= 100 && exact_beyond {
            prop_assert!(!ordinary);
        }
    }

    #[test]
    fn the_guarded_margin_matches_a_rounded_up_reference(
        notional in 0u128..1_000_000_000_000_000,
        im in 0u16..=u16::MAX,
        guard in 0u16..=5_000,
        session in session_strategy(),
    ) {
        let rate = u128::from(im) + if session == Session::Open { 0 } else { u128::from(guard) };
        let expected = (notional * rate).div_ceil(10_000);
        prop_assert_eq!(
            guarded_initial_margin(notional, im, guard, session),
            Ok(expected)
        );
    }

    #[test]
    fn the_guard_never_lowers_the_margin_and_never_touches_an_open_market(
        notional in 0u128..1_000_000_000_000_000,
        im in 0u16..=u16::MAX,
        guard in 0u16..=5_000,
    ) {
        let open = guarded_initial_margin(notional, im, guard, Session::Open).unwrap();
        let closed = guarded_initial_margin(notional, im, guard, Session::Closed).unwrap();
        let plain = guarded_initial_margin(notional, im, 0, Session::Closed).unwrap();
        prop_assert_eq!(open, plain);
        prop_assert!(closed >= open);
    }

    #[test]
    fn a_reduction_matches_the_sign_and_size_reference(
        before in -1_000i64..1_000,
        after in -1_000i64..1_000,
    ) {
        let grows = after.abs() > before.abs();
        let flips = (before > 0 && after < 0) || (before < 0 && after > 0);
        prop_assert_eq!(reduces_without_flip(before, after), !grows && !flips);
    }

    #[test]
    fn an_unwind_fill_needs_both_sides_to_reduce(
        a in (-100i64..100, -100i64..100),
        b in (-100i64..100, -100i64..100),
    ) {
        prop_assert_eq!(
            unwind_fill_allowed(a, b),
            reduces_without_flip(a.0, a.1) && reduces_without_flip(b.0, b.1)
        );
    }

    #[test]
    fn a_close_matches_the_reference(
        class in 0u8..5,
        stored in session_strategy(),
        age in -5i64..2_000,
        status in 0u8..3,
        health in health_strategy(),
        flagged in 0u8..2,
    ) {
        let fields = SessionFields {
            asset_class: class,
            session: stored.code(),
            ..open_session()
        };
        let now = 10_000;
        let p = PriceFields {
            mark: 7,
            publish_time: now - age,
            max_price_age: 3_000,
            oracle_health: health,
            incident_open: flagged,
        };
        let expected = if ![1, 3].contains(&class) {
            Err(SessionRefusal::SessionNotAllowed)
        } else if stored != Session::Closed
            && (0..=900).contains(&age)
            && health == HEALTHY
            && flagged == 0
            && status != PAUSED
        {
            Ok(())
        } else {
            Err(SessionRefusal::SessionTransitionInvalid)
        };
        prop_assert_eq!(fields.check_close(&p, status, now), expected);
    }

    #[test]
    fn funding_staleness_matches_the_reference(due in -10_000i64..10_000, now in -10_000i64..20_000) {
        prop_assert_eq!(funding_stale(now, due), now - due >= 900);
    }

    #[test]
    fn the_answer_is_the_incident_column_unless_a_reduction_unwinds(
        session in session_strategy(),
        incident in any::<bool>(),
        index in 0usize..16,
    ) {
        let row = PURPOSE_TABLE[index];
        let got = answer(row.purpose, MarketState { session, incident });
        let by_session = match session {
            Session::Closed => row.closed,
            Session::Reopening => row.reopening,
            Session::Open => row.open,
        };
        let unwinding = session != Session::Open
            && matches!(
                row.purpose,
                Purpose::PlaceReduces | Purpose::FillAsTaker | Purpose::FillAsMaker
            );
        let expected = if incident && !unwinding { row.incident } else { by_session };
        prop_assert_eq!(got, expected);
    }
}
