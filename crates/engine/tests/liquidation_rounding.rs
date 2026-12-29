//! RULES 8.3 and 8.3a: a liquidator chooses how many lots each call takes, so no rounding
//! of a takeover may pay it for taking a position in slices. What a division leaves over
//! goes to the insurance seat: its share of a penalty is rounded up, and the atoms of a
//! target's equity that a capped penalty cannot share evenly over the position go to the
//! insurance seat at the first capped takeover.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

/// A seat of `collateral` that bought 50 lots at 1,000 (sold them, when `long` is false),
/// with the mark then moved `moved` against it, and a keeper to liquidate it. The
/// insurance seat holds enough to pay any shortfall. Returns (world, market, target, keeper).
fn moved_against(
    collateral: u64,
    moved: u64,
    long: bool,
    share_bps: u16,
) -> (World, usize, u32, u32) {
    let mut params = free_perp();
    params.liq_insurance_share_bps = share_bps;
    let (mut w, m) = perp_world(params);
    let target = funded(&mut w, collateral);
    let other = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 100_000)
        .unwrap();
    if long {
        buy_from(&mut w, m, target, other, MARK, 50);
        w.set_price(m, MARK - moved);
    } else {
        buy_from(&mut w, m, other, target, MARK, 50);
        w.set_price(m, MARK + moved);
    }
    (w, m, target, keeper)
}

/// Liquidates `target` in calls of the sizes in `slices`, in turn, and then in one call
/// for what is left, until it is no longer liquidatable.
fn liquidate_in_slices(w: &mut World, m: usize, keeper: u32, target: u32, slices: &[u64]) {
    for size in slices.iter().copied().chain([u64::MAX]) {
        if !w.is_liquidatable(target, m) {
            return;
        }
        let outcome = w.liquidate(m, keeper, target, size).unwrap();
        assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    }
}

fn insurance(w: &World) -> i128 {
    i128::from(w.seat(INSURANCE_SEAT).collateral)
}

#[test]
fn single_lot_calls_still_pay_the_insurance_seat_its_share_of_the_penalty() {
    // Equity 5,000 - 50 * 60 = 2,000 under a maintenance of 2,350. The full penalty is
    // ceil(940 * 100 / 10,000) = 10 a lot, and 10 lots restore margin.
    let (mut single, m, long, keeper) = moved_against(5_000, 60, true, 999);
    let mut sliced = single.clone();
    let keeper_before = single.equity(keeper);

    let outcome = single.liquidate(m, keeper, long, u64::MAX).unwrap();
    assert_eq!((outcome.liquidated, outcome.price), (10, 930));
    assert_eq!(outcome.penalty_to_insurance, 10, "ceil(100 * 999 / 10,000)");

    let mut to_insurance = 0;
    while sliced.is_liquidatable(long, m) {
        let outcome = sliced.liquidate(m, keeper, long, 1).unwrap();
        assert_eq!((outcome.liquidated, outcome.price), (1, 930));
        assert_eq!(outcome.penalty_to_insurance, 1, "ceil(10 * 999 / 10,000)");
        to_insurance += outcome.penalty_to_insurance;
    }
    assert_eq!(to_insurance, 10);
    assert_eq!(single.equity(keeper) - keeper_before, 90);
    assert_eq!(sliced.equity(keeper) - keeper_before, 90);
    assert_eq!(sliced.equity(long), single.equity(long));
}

#[test]
fn a_capped_penalty_pays_the_same_per_lot_however_the_position_is_sliced() {
    // Equity 6,013 - 50 * 115 = 263, under the full penalty on the position, 50 * 9: the
    // penalty is floor(263 / 50) = 5 a lot, and the 13 atoms left over go to insurance.
    let (mut single, m, long, keeper) = moved_against(6_013, 115, true, 0);
    let mut sliced = single.clone();
    assert_eq!(single.equity(long), 263);
    let keeper_before = single.equity(keeper);
    let insurance_before = insurance(&single);

    let outcome = single.liquidate(m, keeper, long, u64::MAX).unwrap();
    assert_eq!((outcome.liquidated, outcome.price), (50, 880));
    assert_eq!(outcome.penalty_to_insurance, 13);

    let mut calls = 0;
    while sliced.is_liquidatable(long, m) {
        let outcome = sliced.liquidate(m, keeper, long, 1).unwrap();
        assert_eq!((outcome.liquidated, outcome.price), (1, 880));
        calls += 1;
    }
    assert_eq!(calls, 50);
    for w in [&single, &sliced] {
        assert_eq!(w.equity(keeper) - keeper_before, 250);
        assert_eq!(insurance(w) - insurance_before, 13);
        assert_eq!(w.seat(long).collateral, 0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// At one set of prices, slicing a liquidation leaves the target exactly where one
    /// call does, never pays the liquidators more and never pays the insurance seat less.
    #[test]
    fn no_slicing_pays_a_liquidator_more_or_the_insurance_seat_less_than_one_call(
        collateral in 5_000u64..7_000,
        moved in 50u64..160,
        long in any::<bool>(),
        share_bps in 0u16..=10_000,
        slices in prop::collection::vec(1u64..8, 0..40),
    ) {
        let (mut single, m, target, keeper) = moved_against(collateral, moved, long, share_bps);
        prop_assume!(single.is_liquidatable(target, m));
        let mut sliced = single.clone();
        let keeper_before = single.equity(keeper);
        let insurance_before = insurance(&single);

        liquidate_in_slices(&mut single, m, keeper, target, &[]);
        liquidate_in_slices(&mut sliced, m, keeper, target, &slices);

        prop_assert_eq!(sliced.equity(target), single.equity(target));
        prop_assert_eq!(sliced.slot(target, m).base, single.slot(target, m).base);
        let gains = |w: &World| (w.equity(keeper) - keeper_before, insurance(w) - insurance_before);
        let (keeper_single, insurance_single) = gains(&single);
        let (keeper_sliced, insurance_sliced) = gains(&sliced);
        prop_assert!(keeper_sliced <= keeper_single);
        prop_assert!(insurance_sliced >= insurance_single);
        prop_assert_eq!(keeper_sliced + insurance_sliced, keeper_single + insurance_single);
    }
}
