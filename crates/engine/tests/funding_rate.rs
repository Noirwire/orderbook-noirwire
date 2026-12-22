//! The funding rate rule: `clamp(m * (I + S_max * clamp(skew / scale, -1, 1)), -cap, cap)`
//! per eight hours, charged in hourly steps of one eighth. Examples with one failure
//! each, then the properties on random settings.

use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const BP: i64 = 1_000_000;
const SCALE: u64 = 10_000_000_000;

fn crypto() -> FundingRateParams {
    FundingRateParams {
        base_micro_bp: 1_000_000,
        skew_max_micro_bp: 10_000_000,
        scale_atoms: SCALE,
        mult_ppm: 1_000_000,
        cap_bps: 50,
    }
}

fn stock_params() -> FundingRateParams {
    FundingRateParams {
        mult_ppm: 500_000,
        cap_bps: 25,
        ..crypto()
    }
}

fn rate(p: &FundingRateParams, skew: i128) -> i64 {
    funding_rate_micro_bp(p, skew, false).unwrap()
}

#[test]
fn a_balanced_book_pays_the_base_rate() {
    assert_eq!(rate(&crypto(), 0), BP);
}

#[test]
fn a_long_skew_raises_the_rate_in_proportion() {
    let half = i128::from(SCALE / 2);
    assert_eq!(rate(&crypto(), half), 6 * BP);
}

#[test]
fn the_imbalance_term_saturates_at_the_scale_on_the_long_side() {
    let at = rate(&crypto(), i128::from(SCALE));
    assert_eq!(at, 11 * BP);
    assert_eq!(rate(&crypto(), i128::from(SCALE) + 1), at);
    assert_eq!(rate(&crypto(), i128::MAX), at);
    assert!(rate(&crypto(), i128::from(SCALE) - 1) < at);
}

#[test]
fn the_imbalance_term_saturates_at_minus_the_scale_on_the_short_side() {
    let at = rate(&crypto(), -i128::from(SCALE));
    assert_eq!(at, -9 * BP);
    assert_eq!(rate(&crypto(), -i128::from(SCALE) - 1), at);
    assert_eq!(rate(&crypto(), i128::MIN), at);
    assert!(rate(&crypto(), -i128::from(SCALE) + 1) > at);
}

#[test]
fn a_short_skew_can_turn_the_rate_negative() {
    assert!(rate(&crypto(), -i128::from(SCALE) / 2) < 0);
    assert!(rate(&crypto(), -i128::from(SCALE) / 100) > 0);
}

#[test]
fn the_cap_limits_the_rate_on_both_sides() {
    let wide = FundingRateParams {
        skew_max_micro_bp: 1_000_000_000,
        ..crypto()
    };
    assert_eq!(rate(&wide, i128::from(SCALE)), 50 * BP);
    assert_eq!(rate(&wide, -i128::from(SCALE)), -50 * BP);
}

#[test]
fn the_multiplier_scales_the_whole_rate() {
    assert_eq!(rate(&stock_params(), 0), BP / 2);
    assert_eq!(rate(&stock_params(), i128::from(SCALE)), 11 * BP / 2);
    assert_eq!(rate(&stock_params(), -i128::from(SCALE)), -9 * BP / 2);
}

#[test]
fn a_stock_cap_is_lower_than_a_crypto_cap() {
    let wide = FundingRateParams {
        skew_max_micro_bp: 1_000_000_000,
        ..stock_params()
    };
    assert_eq!(rate(&wide, i128::MAX), 25 * BP);
}

#[test]
fn a_closed_session_charges_only_the_scaled_base() {
    for skew in [
        0,
        i128::from(SCALE),
        -i128::from(SCALE),
        i128::MAX,
        i128::MIN,
    ] {
        assert_eq!(
            funding_rate_micro_bp(&stock_params(), skew, true),
            Ok(BP / 2)
        );
        assert_eq!(funding_rate_micro_bp(&crypto(), skew, true), Ok(BP));
    }
}

#[test]
fn a_zero_scale_is_refused_open_or_closed() {
    let none = FundingRateParams {
        scale_atoms: 0,
        ..crypto()
    };
    assert_eq!(
        funding_rate_micro_bp(&none, 5, false),
        Err(E::InvalidMarketParams)
    );
    assert_eq!(
        funding_rate_micro_bp(&none, 5, true),
        Err(E::InvalidMarketParams)
    );
}

#[test]
fn the_rate_rounds_toward_zero_on_both_signs() {
    let tiny = FundingRateParams {
        base_micro_bp: 0,
        skew_max_micro_bp: 1,
        scale_atoms: 3,
        mult_ppm: 1_000_000,
        cap_bps: 1,
    };
    assert_eq!(rate(&tiny, 1), 0);
    assert_eq!(rate(&tiny, -1), 0);
    let small = FundingRateParams {
        base_micro_bp: 1,
        mult_ppm: 999_999,
        ..tiny
    };
    assert_eq!(rate(&small, 0), 0);
    let negative = FundingRateParams {
        skew_max_micro_bp: 5,
        scale_atoms: 2,
        base_micro_bp: 0,
        ..tiny
    };
    assert_eq!(rate(&negative, -1), -2);
    assert_eq!(rate(&negative, 1), 2);
}

#[test]
fn extreme_settings_and_skews_neither_overflow_nor_leave_the_cap() {
    let extreme = FundingRateParams {
        base_micro_bp: u32::MAX,
        skew_max_micro_bp: u32::MAX,
        scale_atoms: u64::MAX,
        mult_ppm: u32::MAX,
        cap_bps: u16::MAX,
    };
    let cap = i64::from(u16::MAX) * BP;
    for skew in [
        i128::MIN,
        -1,
        0,
        1,
        i128::MAX,
        i128::from(i64::MIN),
        i128::from(u64::MAX),
    ] {
        for closed in [false, true] {
            let r = funding_rate_micro_bp(&extreme, skew, closed).unwrap();
            assert!((-cap..=cap).contains(&r));
        }
    }
    assert_eq!(funding_rate_micro_bp(&extreme, i128::MAX, false), Ok(cap));
    assert_eq!(funding_rate_micro_bp(&extreme, 0, true), Ok(cap));
    let lowest = FundingRateParams {
        base_micro_bp: 0,
        ..extreme
    };
    assert_eq!(funding_rate_micro_bp(&lowest, i128::MIN, false), Ok(-cap));
}

#[test]
fn an_hour_charges_an_eighth_rounded_toward_zero() {
    assert_eq!(hourly_rate_micro_bp(8 * BP), BP);
    assert_eq!(hourly_rate_micro_bp(7), 0);
    assert_eq!(hourly_rate_micro_bp(-7), 0);
    assert_eq!(hourly_rate_micro_bp(-9), -1);
    assert_eq!(hourly_rate_micro_bp(i64::MIN), i64::MIN / 8);
}

#[test]
fn an_hourly_step_moves_the_index_by_an_eighth_of_the_rate_at_the_mark() {
    assert_eq!(hourly_index_step(BP, 100_000_000, 0), Ok((1_250, 0)));
    assert_eq!(hourly_index_step(-BP, 100_000_000, 0), Ok((-1_250, 0)));
    assert_eq!(hourly_index_step(0, 100_000_000, 0), Ok((0, 0)));
}

#[test]
fn the_part_of_a_step_below_one_atom_stays_in_the_carry() {
    assert_eq!(hourly_index_step(BP, 1_000, 0), Ok((0, 819)));
    assert_eq!(hourly_index_step(BP, 1_000, 65_000), Ok((1, 283)));
    assert_eq!(hourly_index_step(-BP, 1_000, 0), Ok((0, -819)));
    assert_eq!(hourly_index_step(-BP, 1_000, -65_000), Ok((-1, -283)));
    assert_eq!(hourly_index_step(1, 1, 7), Ok((0, 7)));
}

#[test]
fn a_step_that_does_not_fit_is_refused() {
    assert_eq!(
        hourly_index_step(i64::MAX, u64::MAX, 0),
        Err(E::MathOverflow)
    );
    let cap = i64::from(u16::MAX) * BP;
    assert_eq!(hourly_index_step(cap, u64::MAX, 0), Err(E::MathOverflow));
}

#[test]
fn the_largest_real_step_fits() {
    let cap = 100 * BP;
    let (whole, carry) = hourly_index_step(cap, u64::MAX, 0).unwrap();
    assert!(whole > 0);
    assert!((0..65_536).contains(&carry));
}

fn params() -> impl Strategy<Value = FundingRateParams> {
    (
        any::<u32>(),
        any::<u32>(),
        1..=u64::MAX,
        0..=2_000_000u32,
        0..=u16::MAX,
    )
        .prop_map(|(base, smax, scale, mult, cap)| FundingRateParams {
            base_micro_bp: base,
            skew_max_micro_bp: smax,
            scale_atoms: scale,
            mult_ppm: mult,
            cap_bps: cap,
        })
}

fn skews(p: FundingRateParams) -> impl Strategy<Value = i128> {
    let scale = i128::from(p.scale_atoms);
    prop_oneof![
        any::<i128>(),
        any::<i64>().prop_map(i128::from),
        (-2 * scale..=2 * scale),
        Just(scale),
        Just(-scale),
        Just(scale - 1),
        Just(1 - scale),
    ]
}

proptest! {
    #[test]
    fn the_rate_stays_within_the_cap(
        (p, skew) in params().prop_flat_map(|p| (Just(p), skews(p))),
        closed in any::<bool>(),
    ) {
        let r = funding_rate_micro_bp(&p, skew, closed).unwrap();
        let cap = i64::from(p.cap_bps) * BP;
        prop_assert!((-cap..=cap).contains(&r));
    }

    #[test]
    fn the_rate_never_falls_as_the_skew_rises(
        (p, a) in params().prop_flat_map(|p| (Just(p), skews(p))),
        b in any::<i128>(),
        closed in any::<bool>(),
    ) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let low = funding_rate_micro_bp(&p, lo, closed).unwrap();
        let high = funding_rate_micro_bp(&p, hi, closed).unwrap();
        prop_assert!(low <= high);
    }

    #[test]
    fn a_balanced_book_pays_the_scaled_base_rounded_toward_zero(p in params()) {
        let base = i128::from(p.mult_ppm) * i128::from(p.base_micro_bp) / FUNDING_MICRO;
        let cap = i128::from(p.cap_bps) * FUNDING_MICRO;
        let expected = base.min(cap);
        prop_assert_eq!(i128::from(funding_rate_micro_bp(&p, 0, false).unwrap()), expected);
    }

    #[test]
    fn the_rate_is_flat_from_the_scale_outwards_and_moves_inside_it(
        p in params(),
        extra in 0..=i128::MAX / 2,
    ) {
        let scale = i128::from(p.scale_atoms);
        let top = funding_rate_micro_bp(&p, scale, false).unwrap();
        let bottom = funding_rate_micro_bp(&p, -scale, false).unwrap();
        prop_assert_eq!(funding_rate_micro_bp(&p, scale + extra, false).unwrap(), top);
        prop_assert_eq!(funding_rate_micro_bp(&p, -scale - extra, false).unwrap(), bottom);
    }

    #[test]
    fn a_closed_session_ignores_the_skew(
        (p, skew) in params().prop_flat_map(|p| (Just(p), skews(p))),
    ) {
        prop_assert_eq!(
            funding_rate_micro_bp(&p, skew, true),
            funding_rate_micro_bp(&p, 0, true)
        );
    }

    #[test]
    fn eight_hours_of_the_hourly_rate_never_exceed_the_rate(rate in any::<i64>()) {
        let hour = i128::from(hourly_rate_micro_bp(rate));
        prop_assert!((hour * 8).abs() <= i128::from(rate).abs());
        prop_assert!(hour == 0 || (hour > 0) == (rate > 0));
    }

    #[test]
    fn a_step_loses_nothing_and_never_moves_farther_than_the_rate(
        rate in -100_000_000i64..=100_000_000,
        mark in any::<u64>(),
        carry in -65_535i32..=65_535,
    ) {
        let (whole, left) = hourly_index_step(rate, mark, carry).unwrap();
        let exact = i128::from(mark) * i128::from(rate) * FUNDING_CARRY_SCALE / (80_000_000_000);
        prop_assert_eq!(
            i128::from(whole) * FUNDING_CARRY_SCALE + i128::from(left),
            exact + i128::from(carry)
        );
        prop_assert!(i128::from(left).abs() < FUNDING_CARRY_SCALE);
        let (from_empty, _) = hourly_index_step(rate, mark, 0).unwrap();
        prop_assert!(i128::from(from_empty).abs() * FUNDING_CARRY_SCALE <= exact.abs());
        prop_assert!(rate == 0 || (exact >= 0) == (rate > 0) || exact == 0);
    }

    #[test]
    fn a_step_pays_out_exactly_what_it_collects_when_longs_equal_shorts(
        rate in -100_000_000i64..=100_000_000,
        mark in any::<u64>(),
        longs in prop::collection::vec(0..1_000_000i64, 1..6),
        split in prop::collection::vec(0..1_000i64, 1..6),
    ) {
        let (step, _) = hourly_index_step(rate, mark, 0).unwrap();
        let total: i64 = longs.iter().sum();
        let mut shorts = vec![0i64; split.len()];
        let weight: i64 = split.iter().sum::<i64>().max(1);
        let mut given = 0;
        for (i, w) in split.iter().enumerate() {
            let part = total * w / weight;
            shorts[i] = part;
            given += part;
        }
        shorts[0] += total - given;
        let paid: i128 = longs
            .iter()
            .map(|b| i128::from(*b) * i128::from(step))
            .sum();
        let received: i128 = shorts
            .iter()
            .map(|b| i128::from(*b) * i128::from(step))
            .sum();
        prop_assert_eq!(paid, received);
    }
}
