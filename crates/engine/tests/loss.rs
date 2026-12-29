//! Loss bounds (`docs/next-layout/08-loss-bounds.md`, sections 3 to 8): the group cap on
//! the insurance seat's spend, the withdrawal hold and the profit wait, the principal,
//! the house's offset of a bankrupt position and liquidation on a settling mark.

mod common;
mod pooled_rig;

use common::*;
use noirwire_orderbook_engine::*;
use pooled_rig::Rig;
use proptest::prelude::*;

const NO_ROOM: LossRules = LossRules {
    insurance_room: None,
    house: None,
    settling: false,
    paused: 0,
    debt_marks: None,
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
    liquidate_sized(w, risks, m, liquidator, target, u64::MAX, rules)
}

/// `liquidate_on_rows` asking for at most `size` lots.
fn liquidate_sized(
    w: &mut World,
    risks: &[MarketRisk],
    m: usize,
    liquidator: u32,
    target: u32,
    size: u64,
    rules: &LossRules,
) -> (LiquidationOutcome, LossTally) {
    let env = env_of(w, risks);
    let key = w.key(liquidator);
    let long = base(w, target, m) > 0;
    let request = LiquidationRequest {
        target,
        size,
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
fn the_bankruptcy_price_rounds_against_the_target_so_the_house_never_pays_more_than_the_deficit() {
    for long in [true, false] {
        let (mut w, m) = perp_world(free_perp());
        let target = funded(&mut w, 6_013);
        let house = funded(&mut w, 6_000);
        let keeper = funded(&mut w, 1_000_000);
        w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
        let (mark, bankruptcy_price) = if long {
            buy_from(&mut w, m, target, house, MARK, 50);
            (850, 879)
        } else {
            buy_from(&mut w, m, house, target, MARK, 50);
            (1_150, 1_121)
        };
        w.set_price(m, mark);
        let rules = LossRules {
            house: Some(house),
            ..NO_ROOM
        };
        // A deficit of 7,500 - 6,013 = 1,487 over 50 lots is 29 a lot, rounded down: the
        // house pays 1,450 of it at the mark and the 37 left over is the target's shortfall.
        let (outcome, tally) = liquidate_ruled(&mut w, m, keeper, target, &rules);
        assert_eq!(
            (tally.house_lots, tally.house_price),
            (50, bankruptcy_price)
        );
        assert_eq!(w.seat(house).collateral, 6_000 + 50 * 121);
        assert_eq!(outcome.insurance_paid, 37);
        assert_eq!(w.seat(target).collateral, 0);
        assert_eq!(w.seat(INSURANCE_SEAT).collateral, 1_000 - 37);
    }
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
            scope: None,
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
            scope: None,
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

/// A seat given back by a close or by the sweep has its principal set to zero, so its
/// next owner starts from nothing even when its first credit is no payment; a seat kept,
/// by the sweep's caller, by its balance or by an exit its row lists, keeps it.
#[test]
fn a_seat_given_back_has_its_principal_set_to_zero() {
    const PAID: u64 = 9_000;
    let mut w = World::new(12, 8);
    let [closed, listing, swept, kept, funded] = [(); 5].map(|_| w.open());
    w.deposit(funded, Asset::Collateral, 5).unwrap();
    let mut rows = vec![0u8; SIDECAR_ROW_LEN * w.seats.len()];
    for seat in [closed, listing, swept, kept, funded] {
        set_principal(&mut rows, seat, PAID).unwrap();
    }
    let first_exit_count = listing as usize * SIDECAR_ROW_LEN + 16;
    rows[first_exit_count] = 1;
    let (closing, listed) = (w.key(closed), w.key(listing));
    {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        assert_eq!(
            close_seat_pooled(
                &mut ledger,
                Trader {
                    seat: listing,
                    owner: &listed
                },
                &mut rows
            ),
            Err(EngineError::SeatNotEmpty)
        );
        close_seat_pooled(
            &mut ledger,
            Trader {
                seat: closed,
                owner: &closing,
            },
            &mut rows,
        )
        .unwrap();
        release_empty_seats_listing(&mut ledger, 0, 64, Some(&mut rows), |seat, _| seat == kept)
            .unwrap();
    }
    for given_back in [closed, swept] {
        assert!(!w.seat(given_back).is_open(), "seat {given_back}");
        assert_eq!(principal_of(&rows, given_back), Ok(0), "seat {given_back}");
    }
    for stays in [listing, kept, funded] {
        assert!(w.seat(stays).is_open(), "seat {stays}");
        assert_eq!(principal_of(&rows, stays), Ok(PAID), "seat {stays}");
    }
    w.check_free_list();
}

/// A seat holding `crypto_lots` of a crypto market (0) and `stock_lots` of a stock market
/// (1), both bought at 1,000 from a seller, with `collateral`; then the stock's feed goes
/// silent for ten minutes and the crypto mark falls to `crash`. Returns (world, crypto,
/// stock, seat, keeper).
fn a_silent_leg_beside_a_crypto_leg(
    collateral: u64,
    crypto_lots: u64,
    stock_lots: u64,
    crash: u64,
) -> (World, usize, usize, u32, u32) {
    let (mut w, crypto) = perp_world(free_perp());
    let mut params = free_perp();
    params.market_id = 1;
    let stock = w.add_market(params);
    let seat = funded(&mut w, collateral);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, crypto, seat, seller, MARK, crypto_lots);
    buy_from(&mut w, stock, seat, seller, MARK, stock_lots);
    w.now += 600;
    w.set_price(crypto, crash);
    (w, crypto, stock, seat, keeper)
}

/// `a_silent_leg_beside_a_crypto_leg` with the stock market closed thirty seconds into
/// the silence. Returns (world, crypto, stock, seat, keeper, rows), the rows reading the
/// stock market closed.
fn a_closed_leg_beside_a_crypto_leg(
    collateral: u64,
    crypto_lots: u64,
    stock_lots: u64,
    crash: u64,
) -> (World, usize, usize, u32, u32, Vec<MarketRisk>) {
    let (w, crypto, stock, seat, keeper) =
        a_silent_leg_beside_a_crypto_leg(collateral, crypto_lots, stock_lots, crash);
    let mut risks = w.risks();
    risks[stock].session = SESSION_CLOSED;
    risks[stock].session_changed_at = w.markets[stock].price.publish_time + 30;
    (w, crypto, stock, seat, keeper, risks)
}

/// The rules of a liquidation under bit 12: the crypto market in the first group and the
/// stock market in the second, each group planned to gap `gap_bps`.
fn marking(gap_bps: u16) -> LossRules {
    LossRules {
        debt_marks: Some(PlannedGaps {
            gap_bps: [gap_bps; GROUPS],
            markets: [1 << 0, 1 << 1, 0],
        }),
        ..NO_ROOM
    }
}

/// The takeover of the crypto leg leaves the seat holding only its stock leg, on a market
/// that is closed with a silent feed, so no liquidation can take it before the open. Below
/// zero once that leg is valued as a withdrawal values it, the seat owes a debt nothing
/// records: the takeover marks the stock market, and records no amount anywhere. Nothing
/// is marked when the leg left survives its group's planned gap, when a leg whose mark
/// may act is left, or with bit 12 clear.
#[test]
fn a_takeover_that_leaves_a_debt_on_a_closed_leg_marks_that_market() {
    let (mut w, crypto, stock, seat, keeper, risks) =
        a_closed_leg_beside_a_crypto_leg(6_000, 50, 2, 870);
    let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((base(&w, seat, crypto), base(&w, seat, stock)), (0, 2));
    assert!(w.seat(seat).collateral < 0, "the seat owes what it lost");
    assert_eq!(tally.debt_waits, 1 << 1, "the closed market is marked");
    assert_eq!(outcome.uncovered, 0);
    assert_eq!(w.markets[crypto].params.uncovered_shortfall, 0);
    assert_eq!(w.markets[stock].params.uncovered_shortfall, 0);

    let (mut w, crypto, _, seat, keeper, risks) =
        a_closed_leg_beside_a_crypto_leg(6_000, 50, 2, 870);
    let (_, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &NO_ROOM);
    assert_eq!(tally.debt_waits, 0, "with bit 12 clear nothing is marked");

    for (gap_bps, marked) in [(2_500, 1 << 1), (200, 0)] {
        let (mut w, crypto, stock, seat, keeper, risks) =
            a_closed_leg_beside_a_crypto_leg(3_000, 4, 25, 400);
        let (outcome, tally) =
            liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &marking(gap_bps));
        assert_eq!(outcome.status, LiquidationStatus::Liquidated);
        assert_eq!((base(&w, seat, crypto), base(&w, seat, stock)), (0, 25));
        assert!(w.seat(seat).collateral > 500, "gap {gap_bps}");
        assert_eq!(tally.debt_waits, marked, "gap {gap_bps}");
    }

    let (mut w, crypto, _, seat, keeper, risks) =
        a_closed_leg_beside_a_crypto_leg(7_000, 50, 2, 880);
    let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(base(&w, seat, crypto) > 0, "a crypto leg is left to take");
    assert_eq!(tally.debt_waits, 0);
}

/// What the takeover of the crypto leg of `a_silent_leg_beside_a_crypto_leg(6,000, 50, 2,
/// 870)` marks under `rules`, with the markets as `rows` reads the world given the stock
/// market: the seat is left holding only its stock leg, below zero.
fn marked_beside(
    rules: &LossRules,
    rows: impl FnOnce(&mut World, usize) -> Vec<MarketRisk>,
) -> u64 {
    let (mut w, crypto, stock, seat, keeper) = a_silent_leg_beside_a_crypto_leg(6_000, 50, 2, 870);
    let risks = rows(&mut w, stock);
    let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, rules);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!((base(&w, seat, crypto), base(&w, seat, stock)), (0, 2));
    assert!(w.seat(seat).collateral < 0, "the seat owes what it lost");
    tally.debt_waits
}

/// The stock market priced afresh at 1,000.
fn fresh_stock(w: &mut World, stock: usize) -> Vec<MarketRisk> {
    w.set_price(stock, MARK);
    w.risks()
}

/// A takeover that leaves its target a debt on a leg whose market is paused marks that
/// market, though its mark is healthy and fresh: no liquidation takes a paused leg, so no
/// next takeover settles the debt before the market resumes. Unpaused, the leg may act
/// and nothing is marked.
#[test]
fn a_takeover_that_leaves_a_debt_on_a_paused_leg_marks_that_market() {
    for (paused, marked) in [(1 << 1, 1 << 1), (0, 0)] {
        let rules = LossRules {
            paused,
            ..marking(2_500)
        };
        assert_eq!(
            marked_beside(&rules, fresh_stock),
            marked,
            "paused {paused}"
        );
    }
}

/// A takeover that leaves its target a debt on a leg whose market is open, its feed
/// silent past `max_price_age`, marks that market as a closed one is marked: the leg has
/// no mark to be taken at before its next fresh print.
#[test]
fn a_takeover_that_leaves_a_debt_on_an_open_stale_leg_marks_that_market() {
    let marked = marked_beside(&marking(2_500), |w, _| w.risks());
    assert_eq!(marked, 1 << 1);
}

/// A takeover that leaves its target a debt on a leg whose market is dislocated marks
/// that market and never fails for it: a leg no price values counts as equity that cannot
/// be computed.
#[test]
fn a_takeover_that_leaves_a_debt_on_a_dislocated_leg_marks_that_market_and_never_fails() {
    let marked = marked_beside(&marking(2_500), |w, stock| {
        let mut risks = fresh_stock(w, stock);
        risks[stock].oracle_health = ORACLE_DISLOCATED;
        risks
    });
    assert_eq!(marked, 1 << 1);
}

/// A winning leg whose gap is confirmed and still settling counts in full once a settling
/// mark may act, so it keeps the seat above maintenance; while it may not act its profit
/// counts as zero and the seat is taken on its losing leg.
#[test]
fn a_confirmed_settling_winner_counts_in_full_under_bit_11() {
    let (mut w, a) = perp_world(free_perp());
    let mut params = free_perp();
    params.market_id = 1;
    let b = w.add_market(params);
    let seat = funded(&mut w, 2_100);
    let seller = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    buy_from(&mut w, a, seat, seller, MARK, 10);
    buy_from(&mut w, b, seat, seller, MARK, 10);
    w.set_price(a, 1_100);
    w.markets[a].params.oracle_health = ORACLE_SETTLING;
    w.set_price(b, 850);
    let mut held = w.clone();

    let settling = LossRules {
        settling: true,
        ..NO_ROOM
    };
    let (counted, _) = liquidate_ruled(&mut held, b, keeper, seat, &settling);
    assert_eq!(
        counted.status,
        LiquidationStatus::NotLiquidatable,
        "equity 1,600 against maintenance 975"
    );
    let (taken, _) = liquidate_ruled(&mut w, b, keeper, seat, &NO_ROOM);
    assert_eq!(
        taken.status,
        LiquidationStatus::Liquidated,
        "equity 600 with the winner's profit at zero"
    );
}

/// A liquidator that takes 1 lot of a bankrupt target leaves its debt on a leg that may
/// still act: the takeover arms that leg's market, so a close before the next takeover
/// still holds profit. With bit 12 clear nothing is armed.
#[test]
fn a_partial_takeover_of_a_bankrupt_target_arms_its_market() {
    for (rules, armed) in [(marking(2_500), 1u64), (NO_ROOM, 0)] {
        let (mut w, m, long, _, keeper) = bankrupt_long(850, 6_000);
        let risks = w.risks();
        let (outcome, tally) = liquidate_sized(&mut w, &risks, m, keeper, long, 1, &rules);
        assert_eq!(
            (outcome.status, outcome.liquidated),
            (LiquidationStatus::Liquidated, 1)
        );
        assert_eq!(base(&w, long, m), 49);
        assert_eq!(w.equity(long), -1_500, "5,850 - 7,350");
        assert_eq!(
            (tally.debt_waits, tally.owing),
            (0, armed << m),
            "{rules:?}"
        );
    }
}

/// A solvent target arms nothing, whatever its other legs: a leg no withdrawal could
/// price (an open market whose feed is silent) counts at its edge as the liquidation
/// counts it, and only that counted equity below zero arms the leg that may act.
#[test]
fn a_partial_of_a_solvent_target_with_an_unpriced_leg_arms_nothing() {
    for (collateral, crash, armed) in [(7_000, 880, 0u64), (6_000, 870, 1)] {
        let (mut w, crypto, stock, seat, keeper) =
            a_silent_leg_beside_a_crypto_leg(collateral, 50, 2, crash);
        let risks = w.risks();
        let (outcome, tally) =
            liquidate_sized(&mut w, &risks, crypto, keeper, seat, 1, &marking(2_500));
        assert_eq!(
            (outcome.status, outcome.liquidated),
            (LiquidationStatus::Liquidated, 1)
        );
        assert_eq!((base(&w, seat, crypto), base(&w, seat, stock)), (49, 2));
        assert_eq!(
            (tally.debt_waits, tally.owing),
            (0, armed << crypto),
            "collateral {collateral}"
        );
    }
}

/// The house's take that stops at its own maintenance leaves the bankrupt target lots on
/// a market that may act; the keeper's takeover of them waits for its next call, so the
/// house's take arms that market.
#[test]
fn a_house_take_that_leaves_lots_arms_their_market() {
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
        ..marking(2_500)
    };
    let (first, tally) = liquidate_ruled(&mut w, a, keeper, long, &rules);
    assert_eq!(first.liquidated, 0);
    assert_eq!((tally.house_lots, tally.house_price), (37, 880));
    assert_eq!(base(&w, long, a), 13);
    assert_eq!(w.equity(long), -2_340, "6,000 - 37 * 120 - 13 * 300");
    assert_eq!((tally.debt_waits, tally.owing), (0, 1 << a));
}

/// A takeover that leaves a bankrupt target a leg on another market that may act arms
/// that market; a paused one is marked as today; with bit 12 clear nothing is armed; and a
/// partial take that leaves the target above zero arms nothing.
#[test]
fn a_takeover_that_leaves_a_bankrupt_target_a_leg_that_may_act_arms_that_leg() {
    let paused = LossRules {
        paused: 1 << 1,
        ..marking(2_500)
    };
    for (rules, marks) in [
        (marking(2_500), (0, 1 << 1)),
        (paused, (1 << 1, 0)),
        (NO_ROOM, (0, 0)),
    ] {
        let (mut w, crypto, stock, seat, keeper) =
            a_silent_leg_beside_a_crypto_leg(6_000, 50, 2, 870);
        let risks = fresh_stock(&mut w, stock);
        let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &rules);
        assert_eq!(outcome.status, LiquidationStatus::Liquidated);
        assert_eq!((base(&w, seat, crypto), base(&w, seat, stock)), (0, 2));
        assert_eq!(w.seat(seat).collateral, -500);
        assert_eq!((tally.debt_waits, tally.owing), marks, "{rules:?}");
    }

    let (mut w, crypto, stock, seat, keeper) = a_silent_leg_beside_a_crypto_leg(7_000, 50, 2, 880);
    let risks = fresh_stock(&mut w, stock);
    let (outcome, tally) = liquidate_on_rows(&mut w, &risks, crypto, keeper, seat, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert!(base(&w, seat, crypto) > 0, "a partial take");
    assert_eq!((tally.debt_waits, tally.owing), (0, 0));
}

/// A marked row reads unsettled, keeps its mark through every write while its market is
/// closed, a fresh price included, and loses it at the first write that finds the market
/// open at a fresh mark, which stamps the moment the wait runs from.
#[test]
fn a_marked_row_is_unsettled_until_a_write_finds_its_market_open_at_a_fresh_mark() {
    const OPEN_AT: i64 = 9_000;
    let closed = RiskRow {
        kind: 2,
        mark: 1_000,
        max_price_age: 60,
        session: SESSION_CLOSED,
        ..RiskRow::default()
    };
    assert!(!closed.is_unsettled());
    let marked = RiskRow {
        debt_waits: 1,
        ..closed
    }
    .stamped(&closed, 100);
    assert!(marked.is_unsettled());
    assert_eq!((marked.debt_waits, marked.settled_at), (1, 100));

    let mut bytes = [0u8; RISK_ROW_SIZE];
    marked.encode(&mut bytes).unwrap();
    assert_eq!(bytes[75], 1);
    assert_eq!(RiskRow::decode(&bytes), Ok(marked));
    bytes[75] = 2;
    assert_eq!(RiskRow::decode(&bytes), Err(EngineError::RiskPageCorrupt));

    let synced = RiskRow {
        mark: 1_010,
        publish_time: 5_000,
        ..marked
    }
    .stamped(&marked, 5_000);
    assert_eq!((synced.debt_waits, synced.settled_at), (1, 5_000));

    let opened = RiskRow {
        publish_time: OPEN_AT,
        session: SESSION_OPEN,
        session_changed_at: OPEN_AT,
        ..synced
    }
    .stamped(&synced, OPEN_AT);
    assert!(!opened.is_unsettled());
    assert_eq!((opened.debt_waits, opened.settled_at), (0, OPEN_AT));
    let later = RiskRow {
        mark: 1_020,
        publish_time: OPEN_AT + 60,
        ..opened
    }
    .stamped(&opened, OPEN_AT + 60);
    assert_eq!(later.settled_at, OPEN_AT, "the wait runs from the open");
}

/// A market opened while its feed is still silent lets no takeover act, so its mark stays
/// through the open and every write until a fresh price, and a stale, dislocated or
/// future price clears nothing. The first write at a fresh mark clears it and stamps the
/// moment the wait runs from.
#[test]
fn a_market_opened_while_its_feed_is_silent_keeps_its_mark_until_a_fresh_price() {
    const LAST_PRICE: i64 = 100;
    const OPEN_AT: i64 = 9_000;
    const FRESH_AT: i64 = OPEN_AT + 600;
    let marked = RiskRow {
        kind: 2,
        mark: 1_000,
        publish_time: LAST_PRICE,
        max_price_age: 60,
        session: SESSION_CLOSED,
        debt_waits: 1,
        settled_at: LAST_PRICE,
        ..RiskRow::default()
    };
    assert!(marked.is_unsettled());

    let opened = RiskRow {
        session: SESSION_OPEN,
        session_changed_at: OPEN_AT,
        ..marked
    }
    .stamped(&marked, OPEN_AT);
    assert_eq!((opened.debt_waits, opened.settled_at), (1, OPEN_AT));
    assert!(opened.is_unsettled(), "the open with a silent feed");

    let funded = RiskRow {
        funding_index: 7,
        ..opened
    }
    .stamped(&opened, OPEN_AT + 30);
    assert_eq!((funded.debt_waits, funded.settled_at), (1, OPEN_AT + 30));
    let unfit = [
        RiskRow {
            publish_time: FRESH_AT - 61,
            ..funded
        },
        RiskRow {
            publish_time: FRESH_AT,
            oracle_health: ORACLE_DISLOCATED,
            incident_open: 1,
            ..funded
        },
        RiskRow {
            publish_time: FRESH_AT + 1,
            ..funded
        },
        RiskRow { mark: 0, ..funded },
    ];
    for row in unfit {
        assert_eq!(row.stamped(&funded, FRESH_AT).debt_waits, 1, "{row:?}");
    }

    let priced = RiskRow {
        mark: 1_030,
        publish_time: FRESH_AT,
        ..funded
    }
    .stamped(&funded, FRESH_AT);
    assert!(!priced.is_unsettled());
    assert_eq!((priced.debt_waits, priced.settled_at), (0, FRESH_AT));
    let later = RiskRow {
        mark: 1_040,
        publish_time: FRESH_AT + 60,
        ..priced
    }
    .stamped(&priced, FRESH_AT + 60);
    assert_eq!(
        later.settled_at, FRESH_AT,
        "the wait runs from the fresh price"
    );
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

/// The spot token the collateral mint is held as.
const COLLATERAL_SPOT: u8 = 0;
/// The profit wait of a seat's life.
const WAIT: u32 = 3_600;

/// One step of a seat's life once the pool is on. A share is in basis points of the
/// balance the step draws on.
#[derive(Clone, Copy, Debug)]
enum Step {
    PayIn(u64),
    PayInSpot(u64),
    TakeOut(u16),
    TakeOutSpot(u16),
    MoveOut(u16),
    MoveIn(u16),
    Gain(u64),
    Lose(u16),
    Park(u16),
    Unpark(u16),
    Incident,
    Settle,
}

fn step() -> impl Strategy<Value = Step> {
    let share = || 1u16..=10_000;
    prop_oneof![
        (1u64..100_000).prop_map(Step::PayIn),
        (1u64..100_000).prop_map(Step::PayInSpot),
        share().prop_map(Step::TakeOut),
        share().prop_map(Step::TakeOutSpot),
        share().prop_map(Step::MoveOut),
        share().prop_map(Step::MoveIn),
        (1u64..100_000).prop_map(Step::Gain),
        share().prop_map(Step::Lose),
        share().prop_map(Step::Park),
        share().prop_map(Step::Unpark),
        Just(Step::Incident),
        Just(Step::Settle),
    ]
}

/// A seat once the pool is on: what has been paid into it and taken out of custody, the
/// principal its payments and moves keep, and the most profit it has held at a moment when
/// nothing waited. A counterparty seat takes the other side of every trade result, and a
/// bucket seat holds the money the seat parks.
struct Life {
    w: World,
    seat: u32,
    counterparty: u32,
    bucket: u32,
    principal: u64,
    last_unsettled: i64,
    paid_in: u128,
    taken_out: u128,
    released: u128,
}

impl Life {
    fn new() -> Life {
        let (mut w, _) = perp_world(free_perp());
        let seat = w.open();
        let counterparty = funded(&mut w, 1_000_000_000);
        let bucket = w.open();
        let last_unsettled = w.now - i64::from(WAIT);
        Life {
            w,
            seat,
            counterparty,
            bucket,
            principal: 0,
            last_unsettled,
            paid_in: 0,
            taken_out: 0,
            released: 0,
        }
    }

    fn waiting(&self) -> bool {
        self.w.now < self.last_unsettled + i64::from(WAIT)
    }

    fn collateral(&self) -> i64 {
        self.w.collateral(self.seat)
    }

    fn spot(&self) -> u64 {
        self.w.spot(self.seat, COLLATERAL_SPOT).available
    }

    /// Everything the seat could take out once nothing waits.
    fn wealth(&self) -> u128 {
        let held = self.collateral() + self.w.collateral(self.bucket);
        u128::try_from(held).unwrap() + u128::from(self.spot())
    }

    /// `share` basis points of `balance`.
    fn share_of(balance: i64, share: u16) -> u64 {
        u64::try_from(balance).unwrap_or(0) * u64::from(share) / 10_000
    }

    /// Moves `amount` of collateral from seat `from` to seat `to`, as a trade result or a
    /// bucket move does: no money enters or leaves custody.
    fn shift(&mut self, from: u32, to: u32, amount: u64) {
        let amount = i64::try_from(amount).unwrap();
        self.w.seats[from as usize].collateral -= amount;
        self.w.seats[to as usize].collateral += amount;
    }

    /// A move between the seat's balances as `transfer_between_balances_v4` makes it: the
    /// engine's debit, then its credit. It refuses a move out of collateral while profit
    /// waits, which the caller checks, and the principal moves with the money.
    fn transfer(&mut self, to_collateral: bool, amount: u64) -> bool {
        let spot = Asset::Spot(COLLATERAL_SPOT);
        let (from, to) = if to_collateral {
            (spot, Asset::Collateral)
        } else {
            (Asset::Collateral, spot)
        };
        if amount == 0 || self.w.withdraw(self.seat, from, amount).is_err() {
            return false;
        }
        self.w.deposit(self.seat, to, amount).unwrap();
        true
    }

    fn take(&mut self, step: Step) {
        let before = self.collateral();
        match step {
            Step::PayIn(amount) => {
                self.w
                    .deposit(self.seat, Asset::Collateral, amount)
                    .unwrap();
                self.principal = principal_after_deposit(self.principal, before, amount);
                self.paid_in += u128::from(amount);
            }
            Step::PayInSpot(amount) => {
                let spot = Asset::Spot(COLLATERAL_SPOT);
                self.w.deposit(self.seat, spot, amount).unwrap();
                self.paid_in += u128::from(amount);
            }
            Step::TakeOut(share) => {
                let amount = Self::share_of(before, share);
                let hold = Hold {
                    profit_wait: Some(ProfitWait {
                        principal: self.principal,
                        wait: WAIT,
                        last_unsettled: self.last_unsettled,
                        scope: None,
                    }),
                    ..Hold::default()
                };
                if amount > 0 && withdraw_under(&mut self.w, self.seat, amount, &hold).is_ok() {
                    self.principal = principal_after_withdrawal(self.principal, before, amount);
                    self.taken_out += u128::from(amount);
                }
            }
            Step::TakeOutSpot(share) => {
                let amount = Self::share_of(i64::try_from(self.spot()).unwrap(), share);
                let spot = Asset::Spot(COLLATERAL_SPOT);
                if amount > 0 && self.w.withdraw(self.seat, spot, amount).is_ok() {
                    self.taken_out += u128::from(amount);
                }
            }
            Step::MoveOut(share) => {
                let amount = Self::share_of(before, share);
                if !self.waiting() && self.transfer(false, amount) {
                    self.principal = principal_after_withdrawal(self.principal, before, amount);
                }
            }
            Step::MoveIn(share) => {
                let amount = Self::share_of(i64::try_from(self.spot()).unwrap(), share);
                if self.transfer(true, amount) {
                    self.principal = principal_after_deposit(self.principal, before, amount);
                }
            }
            Step::Gain(amount) => self.shift(self.counterparty, self.seat, amount),
            Step::Lose(share) => {
                self.shift(self.seat, self.counterparty, Self::share_of(before, share))
            }
            Step::Park(share) => self.shift(self.seat, self.bucket, Self::share_of(before, share)),
            Step::Unpark(share) => {
                let parked = self.w.collateral(self.bucket);
                self.shift(self.bucket, self.seat, Self::share_of(parked, share))
            }
            Step::Incident => self.last_unsettled = self.w.now,
            Step::Settle => self.w.now += i64::from(WAIT),
        }
        if !self.waiting() {
            let gain = (self.wealth() + self.taken_out).saturating_sub(self.paid_in);
            self.released = self.released.max(gain);
        }
    }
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

    /// What a seat takes out of custody, by collateral or spot withdrawal, never exceeds
    /// what was paid into it plus the most profit it held at a moment when nothing waited,
    /// over any run of payments either way, moves between its balances, trade results,
    /// money parked in a bucket or a vault and brought back, and incidents opening and
    /// settling. Collateral withdrawals pass the profit wait as `withdraw_held` applies it,
    /// and every payment and move keeps the principal as 08, 4.1 says.
    #[test]
    fn what_leaves_never_exceeds_what_was_paid_in_and_profit_that_finished_waiting(
        steps in prop::collection::vec(step(), 1..48),
    ) {
        let mut life = Life::new();
        for step in steps {
            life.take(step);
            prop_assert!(
                life.taken_out <= life.paid_in + life.released,
                "{} out against {} in and {} released",
                life.taken_out,
                life.paid_in,
                life.released
            );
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

/// The group wait (08, 4.2): the markets of `Rows`, crypto (0), stocks (1) and metals (2),
/// one of each group.
const CRYPTO: u8 = 0;
const STOCK: u8 = 1;
const METAL: u8 = 2;
/// Each market's asset class, so `group_of` gives it the group of its own id.
const CLASSES: [u8; 3] = [0, 1, 3];
/// Bit `g` of a seat's wait bits, for group `g`, and of the groups that wait.
const CRYPTO_BIT: u8 = 0b001;
const STOCK_BIT: u8 = 0b010;
const METAL_BIT: u8 = 0b100;

/// The risk page of the three markets as the group wait reads it. A write goes as a
/// call's: the row stamped against the one it replaces, and the page's `wide_at` stamped
/// (`PageStamp::On`). Every mark is good for far longer than a test runs, so a row stops
/// acting only when a test closes, pauses or dislocates it.
struct Rows {
    page: Vec<u8>,
}

impl Rows {
    fn new(now: i64) -> Rows {
        let mut page = vec![0; RISK_PAGE_SIZE];
        init_risk_page(&mut page, 0).unwrap();
        for (market, class) in CLASSES.into_iter().enumerate() {
            let row = RiskRow {
                kind: 2,
                mark: MARK,
                publish_time: now,
                max_price_age: 1_000_000,
                session: SESSION_OPEN,
                asset_class: class,
                ..RiskRow::default()
            };
            write_risk_row(&mut page, market as u8, &row, now).unwrap();
        }
        Rows { page }
    }

    fn get(&self, market: u8) -> RiskRow {
        risk_row(&self.page, market).unwrap()
    }

    /// Writes `edit` of the stored row at `now`, its mark published at `now`.
    fn write(&mut self, market: u8, now: i64, edit: impl FnOnce(RiskRow) -> RiskRow) {
        let stored = self.get(market);
        let written = edit(RiskRow {
            publish_time: now,
            ..stored
        });
        write_risk_row(&mut self.page, market, &written.stamped(&stored, now), now).unwrap();
        PageStamp::On
            .apply(&mut self.page, &stored, &written, now)
            .unwrap();
    }

    fn dislocate(&mut self, market: u8, now: i64) {
        self.write(market, now, |row| RiskRow {
            oracle_health: ORACLE_DISLOCATED,
            incident_open: 1,
            ..row
        });
    }

    fn heal(&mut self, market: u8, now: i64) {
        self.write(market, now, |row| RiskRow {
            oracle_health: ORACLE_HEALTHY,
            incident_open: 0,
            ..row
        });
    }

    fn wide_at(&self) -> u32 {
        risk_page_header(&self.page).unwrap().wide_at
    }

    /// Whether every seat's profit waits at `now`, and the groups that wait.
    fn scope(&self, now: i64) -> (bool, u8) {
        let mut rows = Vec::new();
        each_row_wait(&[Some(&self.page)], 0b111, 0b111, |_, row| {
            rows.push(row);
            Ok(())
        })
        .unwrap();
        wait_scope(rows, now, WAIT).unwrap()
    }

    /// The exchange-wide wait's last unsettled moment: the latest `settled_at`.
    fn last_unsettled(&self) -> i64 {
        (0..3)
            .map(|market| self.get(market).settled_at)
            .max()
            .unwrap()
    }
}

/// A rig of a crypto perp (market 0) and a stock perp (market 1), fee free, and the rows of
/// the three groups, all settled long before the start.
fn waiting_rig() -> (Rig, Rows) {
    let crypto = free_perp();
    let stock = MarketParams {
        market_id: 1,
        ..free_perp()
    };
    let rig = Rig::new(16, 8, &[crypto, stock]);
    let rows = Rows::new(rig.w.now);
    (rig, rows)
}

/// The wait bits the rig's calls write while `rows` hold, read at the rig's `now`.
fn bind(rig: &mut Rig, rows: &Rows) {
    rig.waits = Some(GroupWaits::known(rows.scope(rig.w.now).1));
}

/// `seller` rests an ask of `lots` at `price` on `market` and `buyer` takes it.
fn fill(rig: &mut Rig, market: usize, buyer: u32, seller: u32, price: u64, lots: u64) {
    rig.place(market, seller, limit(Side::Ask, price, lots))
        .unwrap();
    let outcome = rig
        .place(market, buyer, ioc(Side::Bid, price, lots))
        .unwrap();
    assert_eq!(outcome.filled, lots);
}

/// `winner` buys `lots` of crypto from `loser` at 1,000 and sells them back at 1,100, so
/// both end flat and `winner` holds `100 * lots` more collateral.
fn wins(rig: &mut Rig, winner: u32, loser: u32, lots: u64) {
    rig.set_mark(0, MARK);
    fill(rig, 0, winner, loser, MARK, lots);
    rig.set_mark(0, 1_100);
    fill(rig, 0, loser, winner, 1_100, lots);
    assert!(rig.wide(winner).is_flat() && rig.wide(loser).is_flat());
}

/// A collateral withdrawal of `amount` under the profit wait of `principal`: with the group
/// wait, read from `rows` and the seat's own bits at the rig's `now`, when `grouped`, else
/// the exchange-wide wait. The call writes the bits `rows` give (`bind`).
fn withdraw_waiting(
    rig: &mut Rig,
    rows: &Rows,
    seat: u32,
    amount: u64,
    principal: u64,
    grouped: bool,
) -> EngineResult<()> {
    let (wide, waiting) = rows.scope(rig.w.now);
    let scope = WaitScope {
        wide,
        waiting,
        bits: wait_bits_of(&rig.rows, seat).unwrap(),
    };
    let hold = Hold {
        profit_wait: Some(ProfitWait {
            principal,
            wait: WAIT,
            last_unsettled: rows.last_unsettled(),
            scope: grouped.then_some(scope),
        }),
        ..Hold::default()
    };
    bind(rig, rows);
    rig.withdraw_held(seat, amount, &hold)
}

fn withdraw_grouped(
    rig: &mut Rig,
    rows: &Rows,
    seat: u32,
    amount: u64,
    principal: u64,
) -> EngineResult<()> {
    withdraw_waiting(rig, rows, seat, amount, principal, true)
}

/// Test 1. Profit realized before the stock group's wait began leaves at once from a seat
/// that has not traded since, while that wait still runs.
#[test]
fn a_seat_that_has_not_traded_during_a_stock_wait_takes_its_old_profit_out() {
    let (mut rig, mut rows) = waiting_rig();
    let seat = rig.funded(1_000);
    let other = rig.funded(100_000);
    wins(&mut rig, seat, other, 2);
    assert_eq!(rig.w.seat(seat).collateral, 1_200);
    rig.w.now += 60;
    rows.dislocate(STOCK, rig.w.now);
    rig.w.now += 60;
    rows.heal(STOCK, rig.w.now);
    rig.w.now += 600;
    assert_eq!(rows.scope(rig.w.now), (false, STOCK_BIT));
    assert_eq!(
        withdraw_waiting(&mut rig, &rows, seat, 1_150, 1_000, false),
        Err(EngineError::ProfitWaiting),
        "the exchange-wide wait holds every seat"
    );
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, seat, 1_150, 1_000),
        Ok(())
    );
}

/// Test 2. Closing a crypto position at a profit while the stock group waits binds the seat
/// to stocks: its profit waits until the stock wait ends, its principal does not.
#[test]
fn a_close_during_a_wait_binds_the_seat_until_that_wait_ends() {
    let (mut rig, mut rows) = waiting_rig();
    let seat = rig.funded(1_000);
    let other = rig.funded(100_000);
    rig.set_mark(0, MARK);
    fill(&mut rig, 0, seat, other, MARK, 2);
    rig.w.now += 60;
    rows.dislocate(STOCK, rig.w.now);
    rig.w.now += 60;
    rows.heal(STOCK, rig.w.now);
    let stock_settled = rows.get(STOCK).settled_at;
    rig.w.now += 60;
    rig.set_mark(0, 1_100);
    bind(&mut rig, &rows);
    fill(&mut rig, 0, other, seat, 1_100, 2);
    assert!(rig.wide(seat).is_flat());
    assert_eq!(wait_bits_of(&rig.rows, seat), Ok(STOCK_BIT));
    assert_eq!(
        wait_bits_of(&rig.rows, other),
        Ok(STOCK_BIT),
        "the taker too"
    );
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, seat, 1_100, 1_000),
        Err(EngineError::ProfitWaiting)
    );
    rig.w.now = stock_settled + i64::from(WAIT) - 1;
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, seat, 1_100, 1_000),
        Err(EngineError::ProfitWaiting)
    );
    rig.w.now += 1;
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, seat, 1_100, 1_000),
        Ok(())
    );
}

/// Test 3. The wash: during a stock incident whose row was last written longer than the
/// wait ago, a seat that trades crypto alone is bound to stocks (byte 122, bit 6), so once
/// the incident closes its profit still waits while an idle seat's leaves.
#[test]
fn a_trade_on_another_groups_market_binds_the_seat() {
    let (mut rig, mut rows) = waiting_rig();
    let winner = rig.funded(1_000);
    let loser = rig.funded(100_000);
    let idle = rig.funded(1_000);
    rows.dislocate(STOCK, rig.w.now);
    rig.w.now += 2 * i64::from(WAIT);
    assert_eq!(rows.scope(rig.w.now), (true, STOCK_BIT));
    bind(&mut rig, &rows);
    wins(&mut rig, winner, loser, 2);
    let flags = rig.rows[winner as usize * SIDECAR_ROW_LEN + 122];
    assert_eq!(flags & 0b1110_0000, 0b0100_0000);
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, idle, 600, 500),
        Err(EngineError::ProfitWaiting),
        "an open incident holds every seat"
    );
    rig.w.now += 60;
    rows.heal(STOCK, rig.w.now);
    assert_eq!(rows.scope(rig.w.now), (false, STOCK_BIT));
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, winner, 1_100, 1_000),
        Err(EngineError::ProfitWaiting)
    );
    assert_eq!(withdraw_grouped(&mut rig, &rows, idle, 600, 500), Ok(()));
}

/// Test 4. A seat bound to stocks is let out when the stock wait ends, and a crypto wait
/// that follows holds only the seats that trade during it.
#[test]
fn a_bound_seat_is_released_when_its_wait_ends_and_not_held_by_a_later_wait_elsewhere() {
    let (mut rig, mut rows) = waiting_rig();
    let seat = rig.funded(1_000);
    let other = rig.funded(100_000);
    let later = rig.funded(1_000);
    rows.dislocate(STOCK, rig.w.now);
    rig.w.now += 60;
    rows.heal(STOCK, rig.w.now);
    bind(&mut rig, &rows);
    wins(&mut rig, seat, other, 2);
    assert_eq!(wait_bits_of(&rig.rows, seat), Ok(STOCK_BIT));
    rig.w.now = rows.get(STOCK).settled_at + i64::from(WAIT);
    rows.dislocate(CRYPTO, rig.w.now);
    rig.w.now += 60;
    rows.heal(CRYPTO, rig.w.now);
    rig.w.now += 60;
    assert_eq!(rows.scope(rig.w.now), (false, CRYPTO_BIT));
    bind(&mut rig, &rows);
    wins(&mut rig, later, other, 2);
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, later, 1_100, 1_000),
        Err(EngineError::ProfitWaiting),
        "bound to the crypto wait"
    );
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, seat, 1_100, 1_000),
        Ok(())
    );
}

/// Test 5. A shortfall a metals market records holds the profit of every seat, whatever
/// groups it is bound to, however long ago the row was written.
#[test]
fn a_recorded_shortfall_holds_every_seat_whatever_its_bits() {
    let (mut rig, mut rows) = waiting_rig();
    let idle = rig.funded(1_000);
    let bound = rig.funded(1_000);
    rows.write(METAL, rig.w.now, |row| RiskRow {
        uncovered_shortfall: 5,
        ..row
    });
    rig.w.now += 2 * i64::from(WAIT);
    let (wide, waiting) = rows.scope(rig.w.now);
    assert!(wide);
    assert_eq!(waiting, METAL_BIT);
    set_wait_bits(&mut rig.rows, bound, CRYPTO_BIT | STOCK_BIT).unwrap();
    for seat in [idle, bound] {
        assert_eq!(
            withdraw_grouped(&mut rig, &rows, seat, 600, 500),
            Err(EngineError::ProfitWaiting),
            "seat {seat}"
        );
        assert_eq!(withdraw_grouped(&mut rig, &rows, seat, 500, 500), Ok(()));
    }
}

/// Test 6. A stock market's debt mark holds every seat, and when a write finds the market
/// acting and clears it, every seat still waits `wait` from that write (the page's
/// `wide_at`), not from a later incident on another market.
#[test]
fn a_debt_mark_holds_every_seat_for_the_wait_after_it_clears() {
    let (mut rig, mut rows) = waiting_rig();
    let idle = rig.funded(1_000);
    rows.write(STOCK, rig.w.now, |row| RiskRow {
        session: SESSION_CLOSED,
        debt_waits: 1,
        ..row
    });
    rig.w.now += 2 * i64::from(WAIT);
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, idle, 600, 500),
        Err(EngineError::ProfitWaiting)
    );
    let cleared = rig.w.now;
    rows.write(STOCK, cleared, |row| RiskRow {
        session: SESSION_OPEN,
        ..row
    });
    assert_eq!(rows.get(STOCK).debt_waits, 0);
    assert_eq!(i64::from(rows.wide_at()), cleared);
    rows.dislocate(CRYPTO, cleared + 100);
    rows.heal(CRYPTO, cleared + 200);
    assert_eq!(
        i64::from(rows.wide_at()),
        cleared,
        "an incident stamps no page"
    );
    rig.w.now = cleared + i64::from(WAIT) - 1;
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, idle, 600, 500),
        Err(EngineError::ProfitWaiting)
    );
    rig.w.now += 1;
    assert_eq!(rows.scope(rig.w.now), (false, CRYPTO_BIT));
    assert_eq!(withdraw_grouped(&mut rig, &rows, idle, 600, 500), Ok(()));
}

/// Test 7. Without the group wait the profit wait is the exchange-wide one, as before: an
/// idle seat waits out a stock wait that the group wait lets it leave.
#[test]
fn with_group_wait_clear_the_wait_is_exchange_wide() {
    let (mut rig, mut rows) = waiting_rig();
    let idle = rig.funded(1_000);
    rows.dislocate(STOCK, rig.w.now);
    rig.w.now += 60;
    rows.heal(STOCK, rig.w.now);
    let settled = rows.last_unsettled();
    rig.w.now = settled + i64::from(WAIT) - 1;
    assert_eq!(
        withdraw_waiting(&mut rig, &rows, idle, 600, 500, false),
        Err(EngineError::ProfitWaiting)
    );
    assert_eq!(withdraw_grouped(&mut rig, &rows, idle, 600, 500), Ok(()));
    rig.w.now += 1;
    assert_eq!(
        withdraw_waiting(&mut rig, &rows, idle, 300, 0, false),
        Ok(())
    );
}

/// Test 8. A call that changes a position through the pool without the wait bits to write
/// is refused, and changes nothing; one that changes no position goes on.
#[test]
fn a_put_after_a_trade_without_group_waits_fails_closed() {
    let (mut rig, _) = waiting_rig();
    let buyer = rig.funded(10_000);
    let seller = rig.funded(10_000);
    rig.waits = None;
    rig.set_mark(0, MARK);
    let rested = rig
        .place(0, seller, limit(Side::Ask, MARK, 2))
        .unwrap()
        .resting_order_seq
        .unwrap();
    assert_eq!(
        rig.place(0, buyer, ioc(Side::Bid, MARK, 2)),
        Err(EngineError::InvariantBroken)
    );
    assert_eq!(rig.cancel(0, seller, rested), Ok(()));
}

/// Test 9. A sweep binds the seat it takes over, and a seat it passes over keeps the bits
/// it held, even those of a group that no longer waits.
#[test]
fn a_seat_passed_over_in_a_range_keeps_at_least_its_bits() {
    let (mut rig, mut rows) = waiting_rig();
    let healthy = rig.funded(10_000);
    let underwater = rig.funded(1_100);
    let seller = rig.funded(1_000_000);
    let keeper = rig.funded(1_000_000);
    rig.set_mark(0, MARK);
    fill(&mut rig, 0, healthy, seller, MARK, 1);
    fill(&mut rig, 0, underwater, seller, MARK, 10);
    set_wait_bits(&mut rig.rows, healthy, STOCK_BIT).unwrap();
    rows.dislocate(CRYPTO, rig.w.now);
    rig.w.now += 60;
    rows.heal(CRYPTO, rig.w.now);
    rig.set_mark(0, 900);
    bind(&mut rig, &rows);
    assert_eq!(rig.waits, Some(GroupWaits::known(CRYPTO_BIT)));
    assert_eq!((underwater, seller), (healthy + 1, healthy + 2));
    let swept = rig.liquidate_range(0, keeper, healthy, 3).unwrap();
    assert_eq!(swept.taken, 1);
    assert!(rig.wide(underwater).is_flat());
    assert_eq!(wait_bits_of(&rig.rows, underwater), Ok(CRYPTO_BIT));
    assert_eq!(wait_bits_of(&rig.rows, keeper), Ok(CRYPTO_BIT));
    assert_eq!(wait_bits_of(&rig.rows, healthy), Ok(STOCK_BIT));
    assert_eq!(wait_bits_of(&rig.rows, seller), Ok(0));
}

/// Test 10. A wind-down's settlement changes the settled seat's position, so it binds that
/// seat to every group then waiting.
#[test]
fn a_wind_down_settlement_binds_the_settled_seat() {
    let (mut rig, mut rows) = waiting_rig();
    let long = rig.funded(10_000);
    let short = rig.funded(10_000);
    rig.set_mark(0, MARK);
    fill(&mut rig, 0, long, short, MARK, 3);
    rows.dislocate(METAL, rig.w.now);
    rig.w.now += 60;
    rows.heal(METAL, rig.w.now);
    bind(&mut rig, &rows);
    assert_eq!(rig.waits, Some(GroupWaits::known(METAL_BIT)));
    let mut wind_down = WindDown {
        price: MARK,
        short_lots: rig.w.markets[0].book.open_interest,
    };
    rig.settle(0, &mut wind_down, long).unwrap();
    assert!(rig.wide(long).is_flat());
    assert_eq!(wait_bits_of(&rig.rows, long), Ok(METAL_BIT));
    assert_eq!(wait_bits_of(&rig.rows, short), Ok(0), "not settled yet");
}

/// Test 11. A seat given back by a close or by the sweep has its wait bits cleared with its
/// principal, so its next owner is bound to nothing; a seat kept keeps them.
#[test]
fn a_seat_given_back_has_no_wait_bits() {
    let mut w = World::new(12, 8);
    let [closed, swept, kept, funded] = [(); 4].map(|_| w.open());
    w.deposit(funded, Asset::Collateral, 5).unwrap();
    let mut rows = vec![0u8; SIDECAR_ROW_LEN * w.seats.len()];
    for seat in [closed, swept, kept, funded] {
        set_wait_bits(&mut rows, seat, CRYPTO_BIT | METAL_BIT).unwrap();
    }
    let closing = w.key(closed);
    {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        close_seat_pooled(
            &mut ledger,
            Trader {
                seat: closed,
                owner: &closing,
            },
            &mut rows,
        )
        .unwrap();
        release_empty_seats_listing(&mut ledger, 0, 64, Some(&mut rows), |seat, _| seat == kept)
            .unwrap();
    }
    for given_back in [closed, swept] {
        assert!(!w.seat(given_back).is_open(), "seat {given_back}");
        assert_eq!(wait_bits_of(&rows, given_back), Ok(0), "seat {given_back}");
    }
    for stays in [kept, funded] {
        assert!(w.seat(stays).is_open(), "seat {stays}");
        assert_eq!(
            wait_bits_of(&rows, stays),
            Ok(CRYPTO_BIT | METAL_BIT),
            "seat {stays}"
        );
    }
    w.check_free_list();
}

/// An `owing` mark on a stock market whose session closes holds every seat at the moment it
/// is read, with no write since the close; a crypto fill made then binds both seats to
/// stocks; the opening write stamps the page, and once the mark has lapsed an idle seat
/// waits exactly `wait` from the page's last stamp.
#[test]
fn an_owing_mark_on_a_closed_stock_market_holds_every_seat_and_binds_a_crypto_fill() {
    let (mut rig, mut rows) = waiting_rig();
    let idle = rig.funded(1_000);
    let winner = rig.funded(1_000);
    let loser = rig.funded(100_000);
    let armed = rig.w.now;
    rows.write(STOCK, armed, |row| row.owed(armed));
    assert_eq!(
        i64::from(rows.wide_at()),
        armed,
        "the arming stamps the page"
    );
    rig.w.now += 100;
    rows.write(STOCK, rig.w.now, |row| RiskRow {
        session: SESSION_CLOSED,
        ..row
    });
    rig.w.now += 2 * i64::from(WAIT);
    let stopped = rows.get(STOCK);
    assert!(stopped.owing == 1 && !stopped.is_unsettled());
    assert!(rig.w.now >= i64::from(rows.wide_at()) + i64::from(WAIT));
    assert_eq!(rows.scope(rig.w.now), (true, STOCK_BIT));
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, idle, 600, 500),
        Err(EngineError::ProfitWaiting)
    );
    bind(&mut rig, &rows);
    wins(&mut rig, winner, loser, 2);
    assert_eq!(
        rig.rows[winner as usize * SIDECAR_ROW_LEN + 122] & 0b1110_0000,
        0b0100_0000
    );
    assert_eq!(wait_bits_of(&rig.rows, loser), Ok(STOCK_BIT));

    rig.w.now += 10;
    let opened = rig.w.now;
    rows.write(STOCK, opened, |row| RiskRow {
        session: SESSION_OPEN,
        ..row
    });
    assert_eq!(
        i64::from(rows.wide_at()),
        opened,
        "the opening write stamps the page"
    );
    let lapsed = opened + OWING_LAPSE;
    rows.write(STOCK, lapsed, |row| row);
    assert_eq!(rows.get(STOCK).owing, 0, "the mark lapsed");
    let wide_at = i64::from(rows.wide_at());
    assert_eq!(wide_at, opened, "the lapsing write does not stamp");
    rig.w.now = wide_at + i64::from(WAIT) - 1;
    assert_eq!(rows.scope(rig.w.now), (true, STOCK_BIT));
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, idle, 600, 500),
        Err(EngineError::ProfitWaiting)
    );
    rig.w.now += 1;
    assert_eq!(rows.scope(rig.w.now), (false, 0));
    assert_eq!(withdraw_grouped(&mut rig, &rows, idle, 600, 500), Ok(()));
    assert_eq!(
        withdraw_grouped(&mut rig, &rows, winner, 1_100, 1_000),
        Ok(())
    );
}
