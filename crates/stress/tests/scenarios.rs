//! Each named scenario over a few seeds: the run reaches its floor of fills and
//! liquidations, so a quiet run cannot pass as safe, and every engine invariant holds
//! after every call.

use noirwire_orderbook_stress::{run, Scenario};

const SEEDS: core::ops::Range<u64> = 0..3;

fn reaches_its_floor_and_keeps_every_invariant(scenario: Scenario) {
    let floor = scenario.floor();
    for seed in SEEDS {
        let report = run(scenario, seed);
        let name = scenario.name();
        assert_eq!(
            report.invariant_failures, 0,
            "{name} seed {seed}: {:?}",
            report.first_failure
        );
        assert!(
            report.fills >= floor.fills,
            "{name} seed {seed}: {} fills, floor {}",
            report.fills,
            floor.fills
        );
        assert!(
            report.liquidations >= floor.liquidations,
            "{name} seed {seed}: {} liquidations, floor {}",
            report.liquidations,
            floor.liquidations
        );
    }
}

#[test]
fn calm_markets_reach_their_floor_and_keep_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::Calm);
}

#[test]
fn a_trend_crash_at_the_price_bound_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::TrendCrash);
}

#[test]
fn a_feed_gap_that_recovers_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::Gap);
}

#[test]
fn a_crash_of_every_market_at_once_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::CorrelatedCrash);
}

#[test]
fn a_one_sided_crowd_then_a_drop_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::OneSidedCrowd);
}

#[test]
fn a_funding_squeeze_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::FundingSqueeze);
}

#[test]
fn a_drain_of_the_house_budget_reaches_its_floor_and_keeps_every_invariant() {
    reaches_its_floor_and_keeps_every_invariant(Scenario::HouseBudgetDrain);
}
