//! Loss bounds (`docs/next-layout/08-loss-bounds.md`, sections 3 to 8): the group cap on
//! the insurance seat's spend, the withdrawal hold and the profit wait, the principal,
//! the house's offset of a bankrupt position and liquidation on a settling mark.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const NO_ROOM: LossRules = LossRules {
    insurance_room: None,
    house: None,
    settling: false,
    paused: 0,
};

fn env_of<'a>(w: &World, risks: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    }
}

/// Every atom a seat holds or is owed by its open positions, summed over the table:
/// collateral plus each slot's quote, which a trade moves between two seats and a close
/// moves into collateral.
fn money(w: &World) -> i128 {
    w.seats
        .iter()
        .map(|seat| {
            let quotes: i128 = seat.perp.iter().map(|slot| i128::from(slot.quote)).sum();
            i128::from(seat.collateral) + quotes
        })
        .sum()
}

fn base(w: &World, seat: u32, m: usize) -> i64 {
    Wide::inline(*w.seat(seat)).slot(m).unwrap().base
}

fn liquidate_ruled(
    w: &mut World,
    m: usize,
    liquidator: u32,
    target: u32,
    rules: &LossRules,
) -> (LiquidationOutcome, LossTally) {
    let risks = w.risks();
    liquidate_on_rows(w, &risks, m, liquidator, target, rules)
}

/// `liquidate_ruled` with the markets as `risks` reads them.
fn liquidate_on_rows(
    w: &mut World,
    risks: &[MarketRisk],
    m: usize,
    liquidator: u32,
    target: u32,
    rules: &LossRules,
) -> (LiquidationOutcome, LossTally) {
    let env = env_of(w, risks);
    let key = w.key(liquidator);
    let long = base(w, target, m) > 0;
    let request = LiquidationRequest {
        target,
        size: u64::MAX,
        worst_price: if long { u64::MAX } else { 0 },
    };
    let before = money(w);
    let state = &mut w.markets[m];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let done = liquidate_with(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: liquidator,
            owner: &key,
        },
        &request,
        rules,
    )
    .unwrap();
    assert_eq!(
        money(w),
        before,
        "a liquidation moves money, it never makes any"
    );
    w.check_invariants();
    done
}

fn withdraw_under(w: &mut World, seat: u32, amount: u64, hold: &Hold<'_>) -> EngineResult<()> {
    let risks = w.risks();
    let env = env_of(w, &risks);
    let key = w.key(seat);
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let done = withdraw_held(
        &mut ledger,
        None,
        &env,
        Trader { seat, owner: &key },
        Asset::Collateral,
        amount,
        hold,
    );
    if done.is_ok() {
        w.custody_collateral -= i128::from(amount);
    }
    w.check_invariants();
    done
}

/// A long seat bankrupt after the mark falls from 1,000 to `crash`: 50 lots bought from
/// `short` with 6,000 of collateral. Returns (world, market, long, short, keeper).
fn bankrupt_long(crash: u64, short_collateral: u64) -> (World, usize, u32, u32, u32) {
    let (mut w, m) = perp_world(free_perp());
    let long = funded(&mut w, 6_000);
    let short = funded(&mut w, short_collateral);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, m, long, short, MARK, 50);
    w.set_price(m, crash);
    (w, m, long, short, keeper)
}

#[test]
fn the_group_room_is_the_share_of_the_fund_before_its_spend_less_what_the_group_spent() {
    let settings = SizingSettings {
        keeper_steps: 2,
        gap_bps: [2_500; GROUPS],
        share_bps: [5_000, 3_000, 2_000],
    };
    assert_eq!(group_room(&settings, 0, 1_000, &[0; GROUPS]), Ok(500));
    assert_eq!(group_room(&settings, 0, 700, &[300, 0, 0]), Ok(200));
    assert_eq!(group_room(&settings, 1, 700, &[300, 0, 0]), Ok(300));
    assert_eq!(group_room(&settings, 0, 0, &[600, 0, 0]), Ok(0));
    assert_eq!(group_room(&settings, 2, -50, &[0; GROUPS]), Ok(0));
    assert_eq!(
        group_room(&settings, 3, 1_000, &[0; GROUPS]),
        Err(EngineError::SizingSettingsInvalid)
    );
}

#[test]
fn the_insurance_seat_pays_a_shortfall_only_up_to_the_room() {
    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let rules = LossRules {
        insurance_room: Some(400),
        ..NO_ROOM
    };
    let (outcome, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(outcome.insurance_paid, 400);
    assert_eq!(tally.insurance_spent, 400);
    assert_eq!(outcome.uncovered, 1_100);
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 600);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 1_100);
    assert_eq!(w.seat(long).collateral, -1_100);
}

#[test]
fn without_a_room_the_liquidation_is_the_current_one() {
    let (mut capped, m, long, _, keeper) = bankrupt_long(850, 6_000);
    capped
        .deposit(INSURANCE_SEAT, Asset::Collateral, 1_000)
        .unwrap();
    let mut plain = capped.clone();
    let (outcome, tally) = liquidate_ruled(&mut capped, m, keeper, long, &NO_ROOM);
    let expected = plain.liquidate(m, keeper, long, u64::MAX).unwrap();
    assert_eq!(outcome, expected);
    assert_eq!(tally.insurance_spent, 1_000);
    assert_eq!(capped.seats, plain.seats);
}

#[test]
fn a_room_above_the_fund_changes_nothing() {
    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let rules = LossRules {
        insurance_room: Some(5_000),
        ..NO_ROOM
    };
    let (outcome, _) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!((outcome.insurance_paid, outcome.uncovered), (1_000, 500));
}

#[test]
fn a_cover_pays_from_the_insurance_seat_only_up_to_the_room() {
    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    liquidate_ruled(&mut w, m, keeper, long, &NO_ROOM);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 1_500);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let tally =
        cover_shortfall_with(&mut ledger, &mut w.markets[m].params, None, long, Some(250)).unwrap();
    assert_eq!(
        tally,
        CoverTally {
            paid: 250,
            insurance_spent: 250
        }
    );
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 750);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 1_250);
    w.check_invariants();
}

#[test]
fn a_settling_mark_blocks_a_liquidation_until_the_rule_lets_it_act() {
    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    w.markets[m].params.oracle_health = ORACLE_SETTLING;
    let (blocked, _) = liquidate_ruled(&mut w, m, keeper, long, &NO_ROOM);
    assert_eq!(blocked.status, LiquidationStatus::StalePrice);
    let settling = LossRules {
        settling: true,
        ..NO_ROOM
    };
    let (outcome, _) = liquidate_ruled(&mut w, m, keeper, long, &settling);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(outcome.price, 850);
    assert_eq!(base(&w, long, m), 0);
}

#[test]
fn a_dislocated_mark_never_acts_and_a_stale_settling_one_neither() {
    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    let settling = LossRules {
        settling: true,
        ..NO_ROOM
    };
    w.markets[m].params.oracle_health = ORACLE_DISLOCATED;
    let (outcome, _) = liquidate_ruled(&mut w, m, keeper, long, &settling);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
    w.markets[m].params.oracle_health = ORACLE_SETTLING;
    w.now += 61;
    let (outcome, _) = liquidate_ruled(&mut w, m, keeper, long, &settling);
    assert_eq!(outcome.status, LiquidationStatus::StalePrice);
}

#[test]
fn the_house_takes_a_bankrupt_position_at_its_bankruptcy_price_before_insurance() {
    let (mut w, m, long, house, keeper) = bankrupt_long(850, 6_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    let rules = LossRules {
        house: Some(house),
        ..NO_ROOM
    };
    let open_interest = w.markets[m].book.open_interest;
    let (outcome, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((outcome.liquidated, outcome.insurance_paid), (0, 0));
    assert_eq!((tally.house_lots, tally.house_price), (50, 880));
    assert_eq!(w.seat(long).collateral, 0);
    assert_eq!(w.seat(house).collateral, 12_000);
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 1_000);
    assert_eq!((base(&w, long, m), base(&w, house, m)), (0, 0));
    assert_eq!(w.markets[m].book.open_interest, open_interest - 50);
    assert_eq!(w.markets[m].params.uncovered_shortfall, 0);
}

#[test]
fn the_house_takes_no_more_than_keeps_it_at_maintenance_and_the_keeper_takes_the_rest() {
    let (mut w, a) = perp_world(free_perp());
    let mut other = free_perp();
    other.market_id = 1;
    let b = w.add_market(other);
    let long = funded(&mut w, 6_000);
    let house = funded(&mut w, 20_000);
    let seller = funded(&mut w, 50_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, a, long, house, MARK, 50);
    buy_from(&mut w, b, house, seller, MARK, 100);
    w.set_price(b, 760);
    w.set_price(a, 700);
    let rules = LossRules {
        house: Some(house),
        ..NO_ROOM
    };
    let (first, tally) = liquidate_ruled(&mut w, a, keeper, long, &rules);
    assert_eq!(first.liquidated, 0);
    assert_eq!((tally.house_lots, tally.house_price), (37, 880));
    let risks = w.risks();
    let wide = Wide::inline(*w.seat(house));
    assert!(!wide.is_liquidatable(&risks, a, w.now).unwrap());
    assert_eq!(base(&w, long, a), 13);
    let (second, tally) = liquidate_ruled(&mut w, a, keeper, long, &rules);
    assert_eq!((second.liquidated, tally.house_lots), (13, 0));
    assert_eq!(
        w.seat(long).collateral,
        6_000 - 37 * 120 - 13 * 300 + second.fee_seat_paid as i64
    );
    assert_eq!(second.uncovered, 2_340);
}

#[test]
fn the_house_takes_nothing_from_a_target_that_is_not_bankrupt_or_on_its_own_side() {
    let (mut w, m, long, house, keeper) = bankrupt_long(890, 6_000);
    let rules = LossRules {
        house: Some(house),
        ..NO_ROOM
    };
    let (outcome, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!(tally.house_lots, 0);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(outcome.liquidated > 0);

    let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
    let same_side = funded(&mut w, 50_000);
    let seller = funded(&mut w, 50_000);
    w.set_price(m, MARK);
    buy_from(&mut w, m, same_side, seller, MARK, 10);
    w.set_price(m, 850);
    let rules = LossRules {
        house: Some(same_side),
        ..NO_ROOM
    };
    let (_, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!(tally.house_lots, 0);
}

fn groups() -> [u8; 56] {
    [0; 56]
}

#[test]
fn a_dislocated_market_holds_only_the_seats_in_its_group_when_scoped() {
    let (mut w, m, _, short, _) = bankrupt_long(1_000, 6_000);
    let idle = funded(&mut w, 1_000);
    w.markets[m].params.oracle_health = ORACLE_DISLOCATED;
    let groups = groups();
    let global = Hold::default();
    let scoped = Hold {
        groups: &groups,
        scoped: true,
        profit_wait: None,
        ..Hold::default()
    };
    assert_eq!(
        withdraw_under(&mut w, idle, 100, &global),
        Err(EngineError::OracleIncident)
    );
    assert_eq!(withdraw_under(&mut w, idle, 100, &scoped), Ok(()));
    assert_eq!(
        withdraw_under(&mut w, short, 100, &scoped),
        Err(EngineError::OracleIncident)
    );
    let mut elsewhere = groups;
    elsewhere[m] = 2;
    let other_group = Hold {
        groups: &elsewhere,
        ..scoped
    };
    assert_eq!(withdraw_under(&mut w, idle, 100, &other_group), Ok(()));
}

#[test]
fn a_settling_market_or_a_recorded_shortfall_still_holds_every_seat_when_only_scoped() {
    let (mut w, m, _, _, _) = bankrupt_long(1_000, 6_000);
    let idle = funded(&mut w, 1_000);
    let groups = groups();
    let scoped = Hold {
        groups: &groups,
        scoped: true,
        profit_wait: None,
        ..Hold::default()
    };
    w.markets[m].params.oracle_health = ORACLE_SETTLING;
    assert_eq!(
        withdraw_under(&mut w, idle, 100, &scoped),
        Err(EngineError::OracleIncident)
    );
    w.markets[m].params.oracle_health = ORACLE_HEALTHY;
    w.markets[m].params.uncovered_shortfall = 1;
    assert_eq!(
        withdraw_under(&mut w, idle, 100, &scoped),
        Err(EngineError::ShortfallOutstanding)
    );
}

/// Two seats of one owner on both sides of a 25% gap, 10x each: the long goes bankrupt,
/// the short's gain is profit. The group cap bounds what the fund pays, the rest is
/// recorded, and the profit waits while the principal may leave.
#[test]
fn two_seats_across_a_gap_cost_the_fund_no_more_than_the_group_cap() {
    let (mut w, m) = perp_world(free_perp());
    let long = funded(&mut w, 5_000);
    let short = funded(&mut w, 5_000);
    let keeper = funded(&mut w, 1_000_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    buy_from(&mut w, m, long, short, MARK, 50);
    w.set_price(m, 750);
    w.markets[m].params.oracle_health = ORACLE_SETTLING;
    let settings = SizingSettings {
        keeper_steps: 2,
        gap_bps: [2_500; GROUPS],
        share_bps: [3_000, 3_000, 3_000],
    };
    let room = group_room(&settings, 0, 10_000, &[0; GROUPS]).unwrap();
    let rules = LossRules {
        insurance_room: Some(room),
        settling: true,
        ..NO_ROOM
    };
    let (outcome, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
    assert_eq!(outcome.liquidated, 50);
    assert_eq!(tally.insurance_spent, 3_000);
    assert_eq!(outcome.uncovered, 4_500);
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 7_000);
    let spent = spent_by_group([(0u8, tally.insurance_spent)].into_iter()).unwrap();
    assert_eq!(group_room(&settings, 0, 7_000, &spent), Ok(0));

    let groups = groups();
    let wait = Hold {
        groups: &groups,
        scoped: true,
        profit_wait: Some(ProfitWait {
            principal: 5_000,
            wait: 3_600,
            last_unsettled: w.now,
        }),
        ..Hold::default()
    };
    assert_eq!(
        withdraw_under(&mut w, short, 5_001, &wait),
        Err(EngineError::ProfitWaiting)
    );
    assert_eq!(
        withdraw_under(&mut w, short, 1, &Hold::default()),
        Err(EngineError::ShortfallOutstanding)
    );
    assert_eq!(withdraw_under(&mut w, short, 5_000, &wait), Ok(()));
}

/// One seat with 5,100 of collateral, long 1 lot of a crypto market (0) and 50 lots of a
/// stock market (1), both bought at 1,000 from `seller`; then the stock gaps 25% to 750.
/// A fund of 10,000 and a share of 3,000 bps for each group, so each room is 3,000.
/// Returns (world, crypto, stock, seat, keeper, room).
fn a_gap_beside_a_crypto_leg() -> (World, usize, usize, u32, u32, u64) {
    let (mut w, crypto) = perp_world(free_perp());
    let mut params = free_perp();
    params.market_id = 1;
    let stock = w.add_market(params);
    let seat = funded(&mut w, 5_100);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    buy_from(&mut w, crypto, seat, seller, MARK, 1);
    buy_from(&mut w, stock, seat, seller, MARK, 50);
    w.set_price(stock, 750);
    let settings = SizingSettings {
        keeper_steps: 2,
        gap_bps: [2_500; GROUPS],
        share_bps: [3_000, 3_000, 3_000],
    };
    let room = group_room(&settings, 0, 10_000, &[0; GROUPS]).unwrap();
    (w, crypto, stock, seat, keeper, room)
}

fn capped(room: u64) -> LossRules {
    LossRules {
        insurance_room: Some(room),
        ..NO_ROOM
    }
}

/// The stock's loss is paid from the stock group's room and nothing from the crypto
/// group's: under the cap the account's largest loss waits until its other leg is taken,
/// so the takeover that leaves it flat with a debt is the stock's own.
#[test]
fn a_gap_is_paid_from_its_own_groups_room_whichever_market_the_keeper_calls_first() {
    let (mut w, crypto, stock, seat, keeper, room) = a_gap_beside_a_crypto_leg();
    let (waits, _) = liquidate_ruled(&mut w, stock, keeper, seat, &capped(room));
    assert_eq!(waits.status, LiquidationStatus::NotLiquidatable);
    assert_eq!(base(&w, seat, stock), 50);

    let (first, crypto_spend) = liquidate_ruled(&mut w, crypto, keeper, seat, &capped(room));
    assert_eq!(
        (first.status, first.liquidated),
        (LiquidationStatus::Liquidated, 1)
    );
    assert_eq!(crypto_spend.insurance_spent, 0);
    assert_eq!(w.markets[crypto].params.uncovered_shortfall, 0);

    let (last, stock_spend) = liquidate_ruled(&mut w, stock, keeper, seat, &capped(room));
    assert_eq!(
        (last.status, last.liquidated),
        (LiquidationStatus::Liquidated, 50)
    );
    assert_eq!(stock_spend.insurance_spent, 3_000);
    assert!(stock_spend.insurance_spent <= room);
    assert_eq!(last.uncovered, 4_400);
    assert_eq!(w.markets[stock].params.uncovered_shortfall, 4_400);
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 7_000);
}

/// When the other leg cannot be taken now (its market paused), the largest loss is taken
/// first. The debt it leaves comes due on the crypto market's takeover later, which the
/// insurance seat does not pay, the crypto leg having lost nothing: the fee seat pays,
/// and the rest is recorded there.
#[test]
fn a_debt_left_by_another_markets_leg_is_never_charged_to_this_groups_room() {
    let (mut w, crypto, stock, seat, keeper, room) = a_gap_beside_a_crypto_leg();
    w.deposit(FEE_SEAT, Asset::Collateral, 1_000).unwrap();
    let paused = LossRules {
        paused: 1 << crypto,
        ..capped(room)
    };
    let (first, stock_spend) = liquidate_ruled(&mut w, stock, keeper, seat, &paused);
    assert_eq!(
        (first.status, first.liquidated),
        (LiquidationStatus::Liquidated, 50)
    );
    assert_eq!(stock_spend.insurance_spent, 0);
    assert_eq!(w.seat(seat).collateral, -7_400);

    let (last, crypto_spend) = liquidate_ruled(&mut w, crypto, keeper, seat, &capped(room));
    assert_eq!(last.status, LiquidationStatus::Liquidated);
    assert_eq!(crypto_spend.insurance_spent, 0);
    assert_eq!((last.fee_seat_paid, last.uncovered), (1_000, 6_400));
    assert_eq!(w.seat(INSURANCE_SEAT).collateral, 10_000);
    assert_eq!(w.markets[crypto].params.uncovered_shortfall, 6_400);
}

/// With no cap the order and the payment are the current ones: the stock is taken at
/// once and the insurance seat pays the whole debt on whichever takeover leaves the seat
/// flat.
#[test]
fn without_a_cap_no_leg_waits_and_the_fund_pays_the_whole_debt() {
    let (mut w, crypto, stock, seat, keeper, _) = a_gap_beside_a_crypto_leg();
    let (first, _) = liquidate_ruled(&mut w, stock, keeper, seat, &NO_ROOM);
    assert_eq!(first.liquidated, 50);
    let (last, tally) = liquidate_ruled(&mut w, crypto, keeper, seat, &NO_ROOM);
    assert_eq!(last.liquidated, 1);
    assert_eq!(tally.insurance_spent, 7_400);
}

/// A sweep's room is spent once: the penalty share the first takeover credits the
/// insurance seat never lets the second pay past the room.
#[test]
fn penalty_income_in_a_sweep_never_widens_the_room() {
    let mut params = free_perp();
    params.liq_insurance_share_bps = 5_000;
    let (mut w, m) = perp_world(params);
    let healthy_ish = funded(&mut w, 11_000);
    let bankrupt = funded(&mut w, 6_000);
    let maker = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    buy_from(&mut w, m, healthy_ish, maker, MARK, 50);
    buy_from(&mut w, m, bankrupt, maker, MARK, 50);
    w.set_price(m, 820);
    let risks = w.risks();
    let env = env_of(&w, &risks);
    let key = w.key(keeper);
    let request = RangeRequest {
        start: healthy_ish,
        count: 2,
        size: u64::MAX,
        worst_price: u64::MAX,
        max_takeovers: 2,
    };
    let before = money(&w);
    let state = &mut w.markets[m];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let (outcome, tally) = liquidate_range_with(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: keeper,
            owner: &key,
        },
        &request,
        &capped(1_000),
    )
    .unwrap();
    assert_eq!(money(&w), before);
    w.check_invariants();
    assert_eq!(outcome.taken, 2);
    assert!(tally.insurance_spent <= 1_000);
    assert_eq!(tally.insurance_spent, 1_000);
}

/// A target that keeps another leg, here one on a closed market valued at its frozen
/// mark, is not taken by the house: the house would pay the whole account's debt and the
/// target keep the upside of the leg it kept. The keeper takes the bankrupt leg at the
/// mark instead.
#[test]
fn the_house_takes_nothing_from_a_target_that_keeps_another_leg() {
    let (mut w, crypto) = perp_world(free_perp());
    let mut params = free_perp();
    params.market_id = 1;
    let stock = w.add_market(params);
    let long = funded(&mut w, 6_000);
    let house = funded(&mut w, 1_000_000);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, crypto, long, house, MARK, 50);
    buy_from(&mut w, stock, long, seller, MARK, 2);
    let silent_since = w.markets[stock].price.publish_time;
    w.now += 600;
    w.set_price(crypto, 850);
    let mut risks = w.risks();
    risks[stock].session = SESSION_CLOSED;
    risks[stock].session_changed_at = silent_since + 30;
    let rules = LossRules {
        house: Some(house),
        ..NO_ROOM
    };
    let house_before = w.seat(house).collateral;

    let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, long, &rules);

    assert_eq!(tally.house_lots, 0);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((outcome.liquidated, outcome.price), (50, 850));
    assert_eq!(base(&w, house, crypto), -50);
    assert_eq!(w.seat(house).collateral, house_before);
    assert_eq!(base(&w, long, stock), 2);
}

proptest! {
    /// The house's take of a target's last leg moves money and makes none, and never
    /// leaves the house below maintenance, whatever the crash and the house's margin.
    #[test]
    fn the_houses_take_conserves_money_and_keeps_it_at_maintenance(
        crash in 700u64..=890,
        house_collateral in 5_000u64..40_000,
        lots in 1u64..=50,
    ) {
        let (mut w, m) = perp_world(free_perp());
        let long = funded(&mut w, lots * 120);
        let house = funded(&mut w, house_collateral);
        let keeper = funded(&mut w, 1_000_000);
        buy_from(&mut w, m, long, house, MARK, lots);
        w.set_price(m, crash);
        let rules = LossRules { house: Some(house), ..NO_ROOM };
        let (_, tally) = liquidate_ruled(&mut w, m, keeper, long, &rules);
        let risks = w.risks();
        if tally.house_lots > 0 {
            let wide = Wide::inline(*w.seat(house));
            prop_assert!(!wide.is_liquidatable(&risks, m, w.now).unwrap());
        }
    }
}

#[test]
fn profit_waits_its_time_after_the_last_market_settles_and_then_leaves() {
    let (mut w, m) = perp_world(free_perp());
    let long = funded(&mut w, 5_000);
    let short = funded(&mut w, 5_000);
    buy_from(&mut w, m, long, short, MARK, 10);
    w.set_price(m, 1_100);
    buy_from(&mut w, m, short, long, 1_100, 10);
    assert_eq!(base(&w, long, m), 0);
    assert_eq!(w.seat(long).collateral, 6_000);
    let groups = groups();
    let settled_at = w.now;
    let hold = |now_settled: i64| Hold {
        groups: &groups,
        scoped: true,
        profit_wait: Some(ProfitWait {
            principal: 5_000,
            wait: 3_600,
            last_unsettled: now_settled,
        }),
        ..Hold::default()
    };
    assert_eq!(
        withdraw_under(&mut w, long, 5_500, &hold(settled_at)),
        Err(EngineError::ProfitWaiting)
    );
    w.now += 3_600;
    w.set_price(m, 1_100);
    assert_eq!(
        withdraw_under(&mut w, long, 5_500, &hold(settled_at)),
        Ok(())
    );
}

#[test]
fn a_principal_lives_in_the_reserved_bytes_of_its_sidecar_row() {
    let mut rows = vec![0u8; 3 * 128];
    set_principal(&mut rows, 1, 0x0102_0304_0506_0708).unwrap();
    assert_eq!(principal_of(&rows, 1), Ok(0x0102_0304_0506_0708));
    assert_eq!(rows[128 + 116..128 + 120], [8, 7, 6, 5]);
    assert_eq!(rows[128 + 124..128 + 128], [4, 3, 2, 1]);
    assert!(rows[..128].iter().all(|b| *b == 0));
    assert!(rows[256..].iter().all(|b| *b == 0));
    assert!(rows[128..128 + 116].iter().all(|b| *b == 0));
    assert!(rows[128 + 120..128 + 124].iter().all(|b| *b == 0));
    assert_eq!(principal_of(&rows, 3), Err(EngineError::ChainIncomplete));
}

#[test]
fn a_principal_follows_payments_and_never_exceeds_what_was_held() {
    assert_eq!(principal_after_deposit(0, 0, 500), 500);
    assert_eq!(principal_after_deposit(500, 300, 100), 400);
    assert_eq!(principal_after_deposit(9_999, -40, 100), 100);
    assert_eq!(principal_after_withdrawal(500, 900, 200), 300);
    assert_eq!(principal_after_withdrawal(500, 900, 800), 0);
    assert_eq!(principal_after_withdrawal(500, 200, 100), 100);
}

#[derive(Clone, Debug)]
enum Payment {
    In(u64),
    Out(u64),
    Pnl(i64),
}

fn payment() -> impl Strategy<Value = Payment> {
    prop_oneof![
        (0u64..1_000_000).prop_map(Payment::In),
        (0u64..1_000_000).prop_map(Payment::Out),
        (-1_000_000i64..1_000_000).prop_map(Payment::Pnl),
    ]
}

proptest! {
    /// Against a reference that only adds what is paid in and takes off what is paid out,
    /// never going below zero: the principal is never above it, and never above the
    /// collateral the seat held before its last payment plus what that payment added.
    #[test]
    fn principal_is_never_above_net_payments_nor_negative(ops in prop::collection::vec(payment(), 1..64)) {
        let mut principal = 0u64;
        let mut collateral = 0i64;
        let mut reference = 0u64;
        for op in ops {
            match op {
                Payment::In(amount) => {
                    let bound = collateral.max(0) as u64 + amount;
                    principal = principal_after_deposit(principal, collateral, amount);
                    prop_assert!(principal <= bound);
                    collateral += amount as i64;
                    reference += amount;
                }
                Payment::Out(amount) => {
                    let amount = amount.min(collateral.max(0) as u64);
                    principal = principal_after_withdrawal(principal, collateral, amount);
                    prop_assert!(principal <= (collateral - amount as i64).max(0) as u64);
                    collateral -= amount as i64;
                    reference = reference.saturating_sub(amount);
                }
                Payment::Pnl(change) => collateral += change,
            }
            prop_assert!(principal <= reference);
        }
    }

    /// Spends made only within the room never take a group past its share of the fund as
    /// it stood before any spend, whatever the order of groups and amounts.
    #[test]
    fn a_group_never_spends_above_its_cap(
        fund in 0i64..10_000_000,
        shares in prop::array::uniform3(0u16..=4_000),
        spends in prop::collection::vec((0usize..3, 0u64..5_000_000), 1..32),
    ) {
        let settings = SizingSettings { keeper_steps: 2, gap_bps: [2_500; GROUPS], share_bps: shares };
        let mut insurance = fund;
        let mut spent = [0u64; GROUPS];
        for (group, wanted) in spends {
            let room = group_room(&settings, group, insurance, &spent).unwrap();
            let paid = wanted.min(room).min(insurance.max(0) as u64);
            insurance -= paid as i64;
            spent[group] += paid;
            for g in 0..GROUPS {
                let cap = u128::from(fund as u64) * u128::from(shares[g]) / 10_000;
                prop_assert!(u128::from(spent[g]) <= cap);
            }
            let total: u64 = spent.iter().sum();
            prop_assert_eq!(i128::from(insurance) + i128::from(total), i128::from(fund));
        }
    }
}
