//! The sizing check (`docs/next-layout/08-loss-bounds.md`, section 2): the margin rule
//! over a keeper that lags several price steps, the group rule of open interest caps
//! against each group's share of the insurance fund, and their properties against a
//! plain reference.

use bytemuck::Zeroable;
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const USDC: u64 = 1_000_000;
const INSURANCE: u64 = 500 * USDC;

/// A launch market: `LAUNCH_RISK` with the launch limits of its class.
fn launch(funding_cap_bps: u16, open_interest_cap: u64) -> MarketParams {
    let mut params = MarketParams::zeroed();
    params.kind = KIND_PERP;
    params.tick = 1;
    params.base_lot = 1;
    params.min_size = 1;
    params.im_bps = 2_000;
    params.mm_bps = 1_000;
    params.liq_penalty_bps = 100;
    params.taker_fee_bps = 5;
    params.band_bps = 400;
    params.max_move_bps = 250;
    params.funding_cap_bps = funding_cap_bps;
    params.funding_interval = 3_600;
    params.min_publish_gap = 1;
    params.max_price_age = 10;
    params.settle_window = 900;
    params.open_interest_cap = open_interest_cap;
    params.position_cap = open_interest_cap.max(5) / 5;
    params
}

fn launch_settings() -> SizingSettings {
    SizingSettings {
        keeper_steps: 3,
        gap_bps: [2_000, 1_200, 1_000],
        share_bps: [4_000, 4_000, 2_000],
    }
}

fn exposure(group: usize, mark: u64, open_interest_cap: u64) -> Exposure {
    Exposure {
        group,
        mark,
        open_interest_cap,
        liq_penalty_bps: 100,
    }
}

#[test]
fn the_launch_margins_outlast_three_maximal_steps_and_not_four() {
    for cap in [50, 25] {
        let params = launch(cap, 1);
        params.check_next_layout().unwrap();
        for steps in 1..=3 {
            assert_eq!(margin_deficit(&params, steps), Ok(0), "cap {cap}, {steps}");
        }
        assert!(margin_deficit(&params, 4).unwrap() > 0, "cap {cap}");
        assert_eq!(
            check_margin_change(None, &params, 4),
            Err(E::SizingMarginUnfit)
        );
        check_margin_change(None, &params, 3).unwrap();
    }
}

#[test]
fn a_slower_keeper_needs_a_smaller_move_limit() {
    let mut params = launch(50, 1);
    params.max_move_bps = 100;
    assert_eq!(margin_deficit(&params, 6), Ok(0));
    params.max_move_bps = 150;
    assert!(margin_deficit(&params, 6).unwrap() > 0);
}

#[test]
fn a_change_that_does_not_worsen_a_failing_market_is_taken() {
    let before = launch(50, 1);
    assert!(margin_deficit(&before, 4).unwrap() > 0);
    let mut lower_cap = before;
    lower_cap.open_interest_cap = 0;
    check_margin_change(Some(&before), &lower_cap, 4).unwrap();
    let mut lower_penalty = before;
    lower_penalty.liq_penalty_bps = 50;
    check_margin_change(Some(&before), &lower_penalty, 4).unwrap();
    let mut wider_move = before;
    wider_move.max_move_bps = 260;
    assert_eq!(
        check_margin_change(Some(&before), &wider_move, 4),
        Err(E::SizingMarginUnfit)
    );
}

#[test]
fn settings_are_held_to_their_bounds() {
    launch_settings().check().unwrap();
    let refused = [
        SizingSettings {
            keeper_steps: 0,
            ..launch_settings()
        },
        SizingSettings {
            keeper_steps: MAX_KEEPER_STEPS + 1,
            ..launch_settings()
        },
        SizingSettings {
            gap_bps: [MIN_GAP_BPS - 1, 1_200, 1_000],
            ..launch_settings()
        },
        SizingSettings {
            gap_bps: [2_000, 10_001, 1_000],
            ..launch_settings()
        },
        SizingSettings {
            share_bps: [4_000, 4_000, 2_001],
            ..launch_settings()
        },
        SizingSettings::default(),
    ];
    for settings in refused {
        assert_eq!(
            settings.check(),
            Err(E::SizingSettingsInvalid),
            "{settings:?}"
        );
    }
}

#[test]
fn the_groups_are_crypto_stocks_with_the_index_and_metals() {
    assert_eq!(group_of(0), Ok(0));
    assert_eq!(group_of(1), Ok(1));
    assert_eq!(group_of(2), Ok(1));
    assert_eq!(group_of(3), Ok(2));
    assert_eq!(group_of(4), Err(E::SizingSettingsInvalid));
}

#[test]
fn a_cap_raise_past_the_groups_share_of_insurance_is_refused() {
    let settings = launch_settings();
    let others = [
        exposure(1, 794_400, 457),
        exposure(1, 688_000, 528),
        exposure(1, 1_027_000, 354),
        exposure(1, 731_010, 497),
        exposure(0, 57_561, 4_571),
    ];
    let before = exposure(1, 716_500, 1);
    check_group_change(
        &settings,
        &others,
        before,
        exposure(1, 716_500, 507),
        INSURANCE,
    )
    .unwrap();
    assert_eq!(
        check_group_change(
            &settings,
            &others,
            before,
            exposure(1, 716_500, 600),
            INSURANCE
        ),
        Err(E::SizingGroupUnfit)
    );
    assert_eq!(
        check_group_change(
            &settings,
            &others,
            before,
            exposure(1, 716_500, 131_072),
            INSURANCE
        ),
        Err(E::SizingGroupUnfit)
    );
}

#[test]
fn the_launch_ceiling_fails_every_group_and_the_even_split_passes() {
    let settings = launch_settings();
    let marks: [(usize, u64, u64); 11] = [
        (0, 57_561, 4_571),
        (0, 449_959, 584),
        (0, 739_150, 356),
        (0, 666_700, 394),
        (1, 716_500, 507),
        (1, 794_400, 457),
        (1, 688_000, 528),
        (1, 1_027_000, 354),
        (1, 731_010, 497),
        (2, 719_210, 772),
        (2, 828_600, 670),
    ];
    let even = group_losses(
        &settings,
        marks.map(|(group, mark, cap)| exposure(group, mark, cap)),
    )
    .unwrap();
    let ceiling = group_losses(
        &settings,
        marks.map(|(group, mark, _)| exposure(group, mark, 131_072)),
    )
    .unwrap();
    for group in 0..GROUPS {
        let allowance = settings.allowance(group, INSURANCE).unwrap();
        assert!(even[group] <= allowance, "group {group}");
        assert!(ceiling[group] > 90 * allowance, "group {group}");
    }
    assert_eq!(
        settings.allowance(0, INSURANCE).unwrap(),
        u128::from(200 * USDC)
    );
}

#[test]
fn lowering_a_cap_is_taken_even_in_a_group_that_does_not_fit() {
    let settings = launch_settings();
    let others = [exposure(1, 1_027_000, 131_072)];
    let before = exposure(1, 716_500, 131_072);
    check_group_change(
        &settings,
        &others,
        before,
        exposure(1, 716_500, 100),
        INSURANCE,
    )
    .unwrap();
    assert_eq!(
        check_group_change(
            &settings,
            &others,
            before,
            exposure(1, 716_500, 131_073),
            INSURANCE
        ),
        Err(E::SizingGroupUnfit)
    );
}

#[test]
fn another_groups_loss_does_not_count_against_this_one() {
    let settings = launch_settings();
    let others = [exposure(0, 57_561, 131_072)];
    let before = exposure(2, 719_210, 1);
    check_group_change(
        &settings,
        &others,
        before,
        exposure(2, 719_210, 772),
        INSURANCE,
    )
    .unwrap();
}

#[test]
fn a_market_with_no_mark_or_a_new_group_holds_one_lot() {
    let settings = launch_settings();
    let before = exposure(1, 0, 1);
    check_group_change(
        &settings,
        &[],
        before,
        exposure(1, 0, UNPLACED_CAP),
        INSURANCE,
    )
    .unwrap();
    assert_eq!(
        check_group_change(&settings, &[], before, exposure(1, 0, 2), INSURANCE),
        Err(E::SizingCapUnplaced)
    );
    let crypto = exposure(0, 716_500, 10);
    assert_eq!(
        check_group_change(&settings, &[], crypto, exposure(1, 716_500, 10), INSURANCE),
        Err(E::SizingCapUnplaced)
    );
    let crypto = exposure(0, 716_500, 1);
    check_group_change(&settings, &[], crypto, exposure(1, 716_500, 1), INSURANCE).unwrap();
}

#[test]
fn a_gap_at_or_below_the_penalty_costs_nothing() {
    let market = Exposure {
        group: 0,
        mark: 1_000,
        open_interest_cap: 1_000,
        liq_penalty_bps: 600,
    };
    assert_eq!(market.loss(500), Ok(0));
    assert_eq!(market.loss(600), Ok(0));
    assert_eq!(market.loss(601), Ok(100));
}

/// The plain figures of section 2.2 in floating point, for a reference.
fn reference_fits(params: &MarketParams, steps: u32) -> Option<bool> {
    let bps = 10_000f64;
    let m = f64::from(params.max_move_bps) / bps;
    let p = f64::from(params.liq_penalty_bps) / bps;
    let mm = f64::from(params.mm_bps) / bps;
    let interval = params.funding_interval as f64;
    let window = f64::from(steps) * f64::from(params.min_publish_gap);
    let funding_steps = (window / interval).floor() + 1.0;
    let step_funding = f64::from(params.funding_cap_bps) / bps * interval / 28_800.0;
    let grown = (1.0 + m).powi(steps as i32);
    let worst = grown - 1.0 + (funding_steps * step_funding + p) * grown;
    let margin = (mm - worst).abs();
    (margin > 1e-9).then_some(worst < mm)
}

fn perp_strategy() -> impl Strategy<Value = MarketParams> {
    (
        1u16..2_000,
        0u16..=100,
        1u16..2_000,
        0u16..500,
        prop::sample::select(vec![1i64, 60, 900, 3_600, 28_800]),
        1u16..=10,
    )
        .prop_map(|(mm, cap, moved, penalty, interval, gap)| {
            let mut params = launch(cap, 1);
            params.mm_bps = mm;
            params.im_bps = mm.saturating_mul(2).min(10_000);
            params.max_move_bps = moved;
            params.liq_penalty_bps = penalty;
            params.funding_interval = interval;
            params.min_publish_gap = gap;
            params
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_margin_rule_agrees_with_the_plain_figures(params in perp_strategy(), steps in 1u8..=MAX_KEEPER_STEPS) {
        let deficit = margin_deficit(&params, steps).unwrap();
        if let Some(fits) = reference_fits(&params, u32::from(steps)) {
            prop_assert_eq!(deficit == 0, fits);
        }
    }

    #[test]
    fn one_keeper_step_is_the_funding_fit(
        mm in 200u16..2_000,
        cap in 0u16..=100,
        moved in 1u16..2_000,
        penalty in 0u16..100,
        interval in prop::sample::select(vec![60i64, 900, 3_600, 28_800]),
        gap in 1u16..=10,
    ) {
        let mut params = launch(cap, 1);
        params.mm_bps = mm;
        params.im_bps = 2 * mm;
        params.band_bps = 1;
        params.max_move_bps = moved;
        params.liq_penalty_bps = penalty;
        params.funding_interval = interval;
        params.min_publish_gap = gap;
        let funding_fits = params.check_next_layout().is_ok();
        prop_assert_eq!(margin_deficit(&params, 1).unwrap() == 0, funding_fits);
    }

    #[test]
    fn a_rising_keeper_latency_never_makes_a_market_fit(params in perp_strategy(), steps in 1u8..MAX_KEEPER_STEPS) {
        let now = margin_deficit(&params, steps).unwrap();
        let slower = margin_deficit(&params, steps + 1).unwrap();
        prop_assert!(now == 0 || slower > 0);
    }

    #[test]
    fn group_losses_agree_with_a_plain_sum(
        markets in prop::collection::vec(
            (0usize..GROUPS, 0u64..2_000_000, 0u64..=16_777_216, 0u16..3_000),
            0..56,
        ),
    ) {
        let settings = launch_settings();
        let markets: Vec<Exposure> = markets
            .into_iter()
            .map(|(group, mark, open_interest_cap, liq_penalty_bps)| Exposure {
                group,
                mark,
                open_interest_cap,
                liq_penalty_bps,
            })
            .collect();
        let losses = group_losses(&settings, markets.iter().copied()).unwrap();
        for (group, loss) in losses.iter().enumerate() {
            let reference: u128 = markets
                .iter()
                .filter(|market| market.group == group)
                .map(|market| {
                    let beyond = u128::from(settings.gap_bps[group].saturating_sub(market.liq_penalty_bps));
                    (u128::from(market.open_interest_cap) * u128::from(market.mark) * beyond).div_ceil(10_000)
                })
                .sum();
            prop_assert_eq!(*loss, reference);
        }
    }

    #[test]
    fn an_accepted_cap_change_never_takes_a_fitting_group_past_its_share(
        changes in prop::collection::vec((0usize..6, 0u64..3_000), 1..60),
        marks in prop::collection::vec(1u64..1_200_000, 6),
        insurance in 0u64..2_000 * USDC,
    ) {
        let settings = launch_settings();
        let groups = [0usize, 0, 1, 1, 1, 2];
        let mut markets: Vec<Exposure> = groups
            .iter()
            .zip(&marks)
            .map(|(group, mark)| exposure(*group, *mark, 0))
            .collect();
        for (at, cap) in changes {
            let before = markets[at];
            let after = Exposure { open_interest_cap: cap, ..before };
            let others: Vec<Exposure> = markets
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != at)
                .map(|(_, market)| *market)
                .collect();
            if check_group_change(&settings, &others, before, after, insurance).is_ok() {
                markets[at] = after;
            }
            let losses = group_losses(&settings, markets.iter().copied()).unwrap();
            for (group, loss) in losses.iter().enumerate() {
                prop_assert!(*loss <= settings.allowance(group, insurance).unwrap());
            }
        }
    }
}
