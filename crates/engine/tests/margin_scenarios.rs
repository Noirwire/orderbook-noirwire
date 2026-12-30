//! Isolated margin scenarios (`docs/next-layout/02-money-margin-and-liquidation.md`,
//! section 4): orders, moves, withdrawals, funding, liquidation, debt and the margin mode,
//! each judged on the account that carries its market. A bucket is never lent to by the
//! cross account or another bucket, and never blocked by them either.
//!
//! Every market here is five times leverage at a mark of 100: 2,000 bps of initial margin
//! and 500 of maintenance, a 10 bps taker fee rounded up, no maker fee, a 100 bps
//! liquidation penalty half of which goes to the insurance seat. Five lots at 100 need 100
//! of initial margin and 25 of maintenance.

mod common;
mod pooled_rig;

use common::rig::risks_of;
use common::*;
use noirwire_orderbook_engine::*;
use pooled_rig::Rig;

const PLENTY: u64 = 100_000_000;
const ISO: usize = 0;
const CROSS: usize = 1;

fn five_times(id: u8) -> MarketParams {
    let mut params = perp_params(id);
    params.im_bps = 2_000;
    params.mm_bps = 500;
    params.taker_fee_bps = 10;
    params.funding_cap_bps = 0;
    params.band_bps = 1_500;
    params.liq_insurance_share_bps = 5_000;
    params
}

/// `markets` five-times markets at a mark of 100. Every call is followed by the custody
/// check, and a refused call must leave every byte as it was.
struct Desk {
    rig: Rig,
}

impl Desk {
    fn new() -> Desk {
        Desk::with_markets(2)
    }

    fn with_markets(markets: u8) -> Desk {
        let params: Vec<MarketParams> = (0..markets).map(five_times).collect();
        let mut rig = Rig::new(16, 8, &params);
        for market in 0..usize::from(markets) {
            rig.set_mark(market, 100);
        }
        Desk { rig }
    }

    fn checked<T>(&mut self, call: impl FnOnce(&mut Rig) -> T) -> T {
        let out = call(&mut self.rig);
        self.rig.check_money();
        out
    }

    fn funded(&mut self, amount: u64) -> u32 {
        self.rig.funded(amount)
    }

    fn set_mark(&mut self, m: usize, price: u64) {
        self.rig.set_mark(m, price);
    }

    fn mode(&mut self, seat: u32, m: usize, isolated: bool) -> EngineResult<()> {
        self.checked(|rig| rig.mode(seat, m, isolated))
    }

    /// `move_isolated` of `amount` into (positive) or out of the bucket of `m`.
    fn fund(&mut self, seat: u32, m: usize, amount: i64) -> EngineResult<i64> {
        self.checked(|rig| rig.move_bucket(seat, m, amount))
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        self.checked(|rig| rig.place(m, seat, order))
    }

    fn cancel(&mut self, m: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        self.checked(|rig| rig.cancel(m, seat, order_seq))
    }

    /// `buyer` takes `lots` from `seller`'s ask at `price`; the filled size. What is left
    /// of the ask is cancelled.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) -> u64 {
        self.place(m, seller, limit(Side::Ask, price, lots))
            .unwrap();
        let filled = self
            .place(m, buyer, ioc(Side::Bid, price, lots))
            .unwrap()
            .filled;
        let left = self.rig.w.markets[m].resting(Side::Ask);
        for order in left.iter().filter(|order| order.seat == seller) {
            self.cancel(m, seller, order.sequence).unwrap();
        }
        filled
    }

    fn liquidate(&mut self, m: usize, liquidator: u32, target: u32) -> LiquidationOutcome {
        self.checked(|rig| rig.liquidate(m, liquidator, target))
            .unwrap()
    }

    fn withdraw(&mut self, seat: u32, amount: u64) -> EngineResult<()> {
        self.checked(|rig| rig.withdraw(seat, amount))
    }

    fn withdraw_held(&mut self, seat: u32, amount: u64, hold: &Hold<'_>) -> EngineResult<()> {
        self.checked(|rig| rig.withdraw_held(seat, amount, hold))
    }

    /// Deposits into `seat` what takes its collateral up to `target`.
    fn top_up(&mut self, seat: u32, target: i64) {
        let short = target - self.collateral(seat);
        assert!(short >= 0, "seat {seat} already holds more than {target}");
        if short > 0 {
            self.rig.deposit(seat, short as u64);
        }
    }

    fn cover(&mut self, m: usize, seat: u32) -> EngineResult<u64> {
        self.checked(|rig| rig.cover(m, seat))
    }

    fn wide(&self, seat: u32) -> Wide {
        self.rig.wide(seat)
    }

    fn base(&self, seat: u32, m: usize) -> i64 {
        self.wide(seat).slot(m).unwrap().base
    }

    fn cash(&self, seat: u32, m: usize) -> i64 {
        self.wide(seat).bucket_cash(m).unwrap()
    }

    fn collateral(&self, seat: u32) -> i64 {
        self.rig.w.seats[seat as usize].collateral
    }

    fn liquidatable(&self, seat: u32, m: usize) -> bool {
        let risks = risks_of(&self.rig.w);
        self.wide(seat)
            .is_liquidatable(&risks, m, self.rig.w.now)
            .unwrap()
    }

    fn oracle(&mut self, m: usize, health: u8) {
        self.rig.w.markets[m].params.oracle_health = health;
    }
}

/// A trader with 1,000 of collateral holding market `ISO` in isolated margin, a maker and
/// a liquidator with plenty.
fn isolated_trader() -> (Desk, u32, u32, u32) {
    let mut desk = Desk::new();
    let trader = desk.funded(1_000);
    let maker = desk.funded(PLENTY);
    let liquidator = desk.funded(PLENTY);
    desk.mode(trader, ISO, true).unwrap();
    (desk, trader, maker, liquidator)
}

/// `isolated_trader` with `fund` moved into the bucket and 5 lots bought at 100, a fee of
/// 1 paid from the bucket.
fn isolated_long(fund: i64) -> (Desk, u32, u32, u32) {
    let (mut desk, trader, maker, liquidator) = isolated_trader();
    desk.fund(trader, ISO, fund).unwrap();
    assert_eq!(desk.trade(ISO, trader, maker, 100, 5), 5);
    (desk, trader, maker, liquidator)
}

/// Every fill at 100 pays a fee of 1 from the bucket and nothing else moves it: long 5,
/// reversed to short 5 in one fill, reduced to 3, closed. The close returns the 296 left
/// to collateral.
#[test]
fn an_isolated_position_reverses_in_one_fill_reduces_and_closes() {
    let (mut desk, trader, maker, _) = isolated_long(300);
    desk.place(ISO, maker, limit(Side::Bid, 100, 10)).unwrap();
    let reversed = desk.place(ISO, trader, ioc(Side::Ask, 100, 10)).unwrap();
    assert_eq!(reversed.filled, 10);
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (-5, 298));
    for (lots, base, cash, collateral) in [(2, -3, 297, 700), (3, 0, 0, 996)] {
        desk.place(ISO, maker, limit(Side::Ask, 100, lots)).unwrap();
        let bought = desk
            .place(ISO, trader, reduce_only(ioc(Side::Bid, 100, lots)))
            .unwrap();
        assert_eq!(bought.filled, lots);
        assert_eq!(
            (
                desk.base(trader, ISO),
                desk.cash(trader, ISO),
                desk.collateral(trader)
            ),
            (base, cash, collateral)
        );
    }
}

#[test]
fn a_bucket_below_initial_margin_takes_no_growing_order_however_rich_the_cross_account() {
    for mark in [90, 80] {
        let (mut desk, trader, _, _) = isolated_long(119);
        desk.set_mark(ISO, mark);
        assert_eq!(
            desk.place(ISO, trader, limit(Side::Bid, mark, 1)),
            Err(EngineError::InsufficientMargin),
            "mark {mark}"
        );
        assert_eq!(desk.collateral(trader), 881);
    }
}

#[test]
fn an_underwater_bucket_does_not_stop_a_cross_order() {
    let (mut desk, trader, maker, _) = isolated_long(119);
    desk.set_mark(ISO, 80);
    assert!(desk.liquidatable(trader, ISO));
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 1), 1);
    assert_eq!(desk.cash(trader, ISO), 118);
}

#[test]
fn an_underwater_cross_account_does_not_stop_an_order_on_a_funded_bucket() {
    let (mut desk, trader, maker, _) = isolated_trader();
    desk.fund(trader, ISO, 119).unwrap();
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    desk.set_mark(CROSS, 72);
    assert!(desk.liquidatable(trader, CROSS));
    assert_eq!(desk.trade(ISO, trader, maker, 100, 5), 5);
    assert_eq!(desk.collateral(trader), 878);
}

#[test]
fn an_underwater_bucket_does_not_stop_a_growing_or_a_reducing_order_on_another_bucket() {
    let (mut desk, trader, maker, _) = isolated_long(119);
    desk.mode(trader, CROSS, true).unwrap();
    desk.fund(trader, CROSS, 119).unwrap();
    desk.set_mark(ISO, 80);
    assert!(desk.liquidatable(trader, ISO));
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 5), 5);
    assert_eq!(
        (desk.cash(trader, ISO), desk.cash(trader, CROSS)),
        (118, 118)
    );
    desk.place(CROSS, maker, limit(Side::Bid, 100, 2)).unwrap();
    let sold = desk
        .place(CROSS, trader, reduce_only(ioc(Side::Ask, 100, 2)))
        .unwrap();
    assert_eq!(sold.filled, 2);
    assert_eq!(
        (desk.base(trader, CROSS), desk.cash(trader, CROSS)),
        (3, 117)
    );
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (5, 118));
}

#[test]
fn bucket_money_never_carries_a_cross_order() {
    let (mut desk, trader, maker, _) = isolated_trader();
    desk.fund(trader, ISO, 300).unwrap();
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    desk.set_mark(CROSS, 90);
    assert_eq!(
        desk.place(CROSS, trader, limit(Side::Bid, 90, 1)),
        Err(EngineError::InsufficientMargin)
    );
}

#[test]
fn an_isolated_maker_is_held_to_the_midpoint_on_its_bucket_whatever_the_taker_holds() {
    for (mark, filled, cash, collateral) in [(92, 5, 101, 899), (91, 0, 0, 1_000)] {
        let (mut desk, maker, taker, _) = isolated_trader();
        desk.fund(maker, ISO, 101).unwrap();
        desk.place(ISO, maker, limit(Side::Bid, 100, 5)).unwrap();
        desk.set_mark(ISO, mark);
        let sold = desk.place(ISO, taker, ioc(Side::Ask, 100, 5)).unwrap();
        assert_eq!(sold.filled, filled, "mark {mark}");
        assert_eq!(
            (desk.cash(maker, ISO), desk.collateral(maker)),
            (cash, collateral),
            "mark {mark}"
        );
    }
}

#[test]
fn a_resting_order_reserves_margin_in_its_bucket_and_cancelling_returns_it() {
    let (mut desk, trader, _, _) = isolated_trader();
    desk.fund(trader, ISO, 200).unwrap();
    desk.place(ISO, trader, limit(Side::Bid, 100, 5)).unwrap();
    assert_eq!(
        desk.wide(trader).initial_margin(&risks_of(&desk.rig.w)),
        Ok(0)
    );
    assert_eq!(
        desk.fund(trader, ISO, -101),
        Err(EngineError::IsolatedBucketShort)
    );
    assert_eq!(desk.fund(trader, ISO, -100), Ok(100));
    let seq = desk.rig.w.markets[ISO].resting(Side::Bid)[0].sequence;
    desk.cancel(ISO, trader, seq).unwrap();
    assert_eq!(
        (desk.cash(trader, ISO), desk.collateral(trader)),
        (0, 1_000)
    );
}

#[test]
fn a_move_into_a_bucket_leaves_the_cross_account_at_initial_margin() {
    let (mut desk, trader, maker, _) = isolated_trader();
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    assert_eq!(
        desk.fund(trader, ISO, 398),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(desk.fund(trader, ISO, 397), Ok(397));
    for mark in [90, 80] {
        desk.set_mark(CROSS, mark);
        assert_eq!(
            desk.fund(trader, ISO, 1),
            Err(EngineError::InsufficientMargin),
            "mark {mark}"
        );
    }
    assert_eq!(desk.fund(trader, ISO, -397), Ok(0));
    assert_eq!(desk.collateral(trader), 997);
}

#[test]
fn a_move_out_of_a_cross_market_is_refused_held_or_not() {
    let (mut desk, trader, maker, _) = isolated_trader();
    assert_eq!(desk.fund(trader, CROSS, -10), Err(EngineError::NotIsolated));
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 1), 1);
    assert_eq!(desk.fund(trader, CROSS, -10), Err(EngineError::NotIsolated));
}

#[test]
fn a_price_incident_holds_money_into_buckets_and_not_out_of_them() {
    let (mut desk, trader, _, _) = isolated_trader();
    desk.fund(trader, ISO, 100).unwrap();
    desk.oracle(CROSS, ORACLE_DISLOCATED);
    assert_eq!(desk.fund(trader, ISO, 10), Err(EngineError::OracleIncident));
    assert_eq!(desk.fund(trader, ISO, -10), Ok(90));
}

#[test]
fn an_underwater_bucket_neither_blocks_a_withdrawal_nor_lends_to_it() {
    let (mut desk, trader, _, _) = isolated_long(119);
    desk.set_mark(ISO, 80);
    assert!(desk.liquidatable(trader, ISO));
    assert_eq!(desk.withdraw(trader, 881), Ok(()));
    assert_eq!(
        desk.withdraw(trader, 1),
        Err(EngineError::InsufficientCollateral)
    );
    assert_eq!(desk.cash(trader, ISO), 118);
}

/// Collateral 697 after the fee of a cross buy of 30 at 100, whose initial margin is 600: a
/// withdrawal may take 97 and not 98, though the idle bucket holds 300.
#[test]
fn a_withdrawal_is_judged_on_the_cross_account_and_never_on_bucket_cash() {
    let (mut desk, trader, maker, _) = isolated_trader();
    desk.fund(trader, ISO, 300).unwrap();
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    assert_eq!(desk.collateral(trader), 697);
    assert_eq!(
        desk.withdraw(trader, 98),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(desk.withdraw(trader, 97), Ok(()));
    assert_eq!(
        (desk.collateral(trader), desk.cash(trader, ISO)),
        (600, 300)
    );
}

/// Withdrawals, unlike orders, are judged on every leg the seat holds, a bucket's
/// included: while the bucket's market is dislocated the owner's flat cross account
/// withdraws nothing under the profit wait or the scoped hold, until the feed recovers. A
/// seat with nothing on that market is not held.
#[test]
fn a_dislocated_bucket_leg_holds_the_owners_withdrawals_until_its_feed_recovers() {
    let (mut desk, trader, _, _) = isolated_long(119);
    let bystander = desk.funded(1_000);
    let now = desk.rig.w.now;
    let waiting = Hold {
        profit_wait: Some(ProfitWait {
            principal: u64::MAX,
            wait: 0,
            last_unsettled: now,
            scope: None,
        }),
        ..Hold::default()
    };
    let scoped = Hold {
        groups: &[0, 1],
        scoped: true,
        ..Hold::default()
    };
    desk.oracle(ISO, ORACLE_DISLOCATED);
    assert_eq!(
        desk.withdraw_held(trader, 100, &waiting),
        Err(EngineError::OracleDislocated)
    );
    assert_eq!(
        desk.withdraw_held(trader, 100, &scoped),
        Err(EngineError::OracleIncident)
    );
    assert_eq!(desk.withdraw_held(bystander, 100, &scoped), Ok(()));
    desk.oracle(ISO, ORACLE_HEALTHY);
    assert_eq!(desk.withdraw_held(trader, 100, &waiting), Ok(()));
    assert_eq!(desk.withdraw_held(trader, 100, &scoped), Ok(()));
    assert_eq!(
        (desk.collateral(trader), desk.cash(trader, ISO)),
        (681, 118)
    );
}

#[test]
fn unrealised_profit_never_lifts_a_removal_above_the_bucket_cash() {
    let (mut desk, trader, _, _) = isolated_long(119);
    desk.set_mark(ISO, 200);
    assert_eq!(
        desk.fund(trader, ISO, -119),
        Err(EngineError::IsolatedBucketShort)
    );
    assert_eq!(desk.fund(trader, ISO, -118), Ok(0));
    assert_eq!(desk.collateral(trader), 999);
}

#[test]
fn margin_added_to_a_liquidatable_bucket_ends_it_exactly_at_maintenance() {
    let (mut desk, trader, _, liquidator) = isolated_long(119);
    desk.set_mark(ISO, 80);
    assert_eq!(desk.fund(trader, ISO, 1), Ok(119));
    assert!(desk.liquidatable(trader, ISO));
    assert_eq!(desk.fund(trader, ISO, 1), Ok(120));
    assert_eq!(
        desk.liquidate(ISO, liquidator, trader).status,
        LiquidationStatus::NotLiquidatable
    );
    assert_eq!(desk.base(trader, ISO), 5);
}

#[test]
fn unpaid_funding_counts_against_an_order_that_grows_a_bucket() {
    for (owed_per_lot, accepted) in [(30, true), (36, false)] {
        let (mut desk, trader, _, _) = isolated_long(300);
        desk.rig.w.markets[ISO].book.funding_index += owed_per_lot;
        let placed = desk.place(ISO, trader, limit(Side::Bid, 100, 1));
        assert_eq!(placed.is_ok(), accepted, "owed {owed_per_lot}");
        if !accepted {
            assert_eq!(placed, Err(EngineError::InsufficientMargin));
        }
    }
}

/// Long 5, each rise of the index by 10 owes 50. A move out settles it into the bucket's
/// slot first (quote -500 to -550), and so does an order that grows the bucket (-550 to
/// -600); the bucket's cash pays only the move.
#[test]
fn funding_is_settled_into_the_bucket_before_a_move_out_and_a_growing_order() {
    let (mut desk, trader, _, _) = isolated_long(300);
    let start = desk.rig.w.markets[ISO].book.funding_index;
    desk.rig.w.markets[ISO].book.funding_index = start + 10;
    assert_eq!(desk.fund(trader, ISO, -1), Ok(298));
    let slot = *desk.wide(trader).slot(ISO).unwrap();
    assert_eq!((slot.quote, slot.funding_checkpoint), (-550, start + 10));
    desk.rig.w.markets[ISO].book.funding_index = start + 20;
    desk.place(ISO, trader, limit(Side::Bid, 100, 1)).unwrap();
    let slot = *desk.wide(trader).slot(ISO).unwrap();
    assert_eq!((slot.quote, slot.funding_checkpoint), (-600, start + 20));
    assert_eq!(
        (desk.cash(trader, ISO), desk.collateral(trader)),
        (298, 701)
    );
}

#[test]
fn funding_received_counts_as_equity_and_never_lifts_a_removal_above_the_cash() {
    for (received_per_lot, most) in [(4, 219), (100, 299)] {
        let (mut desk, trader, _, _) = isolated_long(300);
        desk.rig.w.markets[ISO].book.funding_index -= received_per_lot;
        assert_eq!(
            desk.fund(trader, ISO, -most - 1),
            Err(EngineError::IsolatedBucketShort)
        );
        assert_eq!(desk.fund(trader, ISO, -most), Ok(299 - most));
    }
}

#[test]
fn a_voluntary_close_never_leaves_a_bucket_below_zero() {
    let (mut desk, trader, maker, _) = isolated_long(119);
    desk.set_mark(ISO, 80);
    desk.place(ISO, maker, limit(Side::Bid, 70, 5)).unwrap();
    let closed = desk
        .place(ISO, trader, reduce_only(ioc(Side::Ask, 70, 5)))
        .unwrap();
    assert_eq!(closed.filled, 0);
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (5, 118));
    assert_eq!(desk.collateral(trader), 881);
}

#[test]
fn an_unhealthy_cross_account_does_not_liquidate_a_sound_bucket() {
    let (mut desk, trader, maker, liquidator) = isolated_trader();
    desk.fund(trader, ISO, 200).unwrap();
    assert_eq!(desk.trade(ISO, trader, maker, 100, 5), 5);
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    desk.set_mark(CROSS, 75);
    assert_eq!(
        desk.liquidate(ISO, liquidator, trader).status,
        LiquidationStatus::NotLiquidatable
    );
    assert_eq!(
        desk.liquidate(CROSS, liquidator, trader).status,
        LiquidationStatus::Liquidated
    );
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (5, 199));
}

#[test]
fn a_bucket_with_no_position_is_never_liquidated() {
    let (mut desk, trader, _, liquidator) = isolated_trader();
    desk.fund(trader, ISO, 119).unwrap();
    assert_eq!(
        desk.liquidate(ISO, liquidator, trader).status,
        LiquidationStatus::NoPosition
    );
    assert_eq!(desk.cash(trader, ISO), 119);
}

#[test]
fn a_bucket_liquidation_cancels_only_that_market_s_orders() {
    let (mut desk, trader, _, liquidator) = isolated_long(150);
    desk.place(ISO, trader, limit(Side::Bid, 80, 1)).unwrap();
    desk.place(CROSS, trader, limit(Side::Bid, 90, 1)).unwrap();
    desk.set_mark(ISO, 72);
    let outcome = desk.liquidate(ISO, liquidator, trader);
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(
        (
            outcome.liquidated,
            outcome.price,
            outcome.orders_cancelled,
            outcome.penalty_to_insurance
        ),
        (4, 71, 1, 2)
    );
    assert!(desk.rig.w.markets[ISO]
        .resting(Side::Bid)
        .iter()
        .all(|order| order.seat != trader));
    assert!(desk.rig.w.markets[CROSS]
        .resting(Side::Bid)
        .iter()
        .any(|order| order.seat == trader));
    assert_eq!(desk.base(trader, ISO), 1);
}

/// Equity 118 + 5 x 77 - 500 = 3 shared over 5 lots is no whole atom a lot, so the
/// penalty is capped at 0 and the take is at the mark. The 3 atoms the cap leaves go to
/// the insurance seat, never back to the owner, so a liquidator cannot be paid more by
/// slicing (RULES 8.3).
#[test]
fn one_bucket_s_full_liquidation_caps_its_penalty_and_spares_the_other() {
    let (mut desk, trader, maker, liquidator) = isolated_long(119);
    desk.mode(trader, CROSS, true).unwrap();
    desk.fund(trader, CROSS, 119).unwrap();
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 5), 5);
    let insurance = desk.collateral(INSURANCE_SEAT);
    desk.set_mark(ISO, 77);
    let outcome = desk.liquidate(ISO, liquidator, trader);
    assert_eq!(
        (
            outcome.liquidated,
            outcome.price,
            outcome.penalty_to_insurance,
            outcome.insurance_paid
        ),
        (5, 77, 3, 0)
    );
    assert_eq!(desk.collateral(INSURANCE_SEAT), insurance + 3);
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (0, 0));
    assert_eq!(
        (desk.base(trader, CROSS), desk.cash(trader, CROSS)),
        (5, 118)
    );
    assert_eq!(desk.collateral(trader), 762);
}

/// Fund 117, so the bucket holds 116 after the fee. At 78, equity 116 + 390 - 500 = 6
/// pays the full penalty of 1 a lot, and restoring maintenance needs
/// ceil((195,000 - 60,000) / (39,000 - 10,000)) = 5 lots: the whole position at 77. The
/// bucket keeps 116 + 385 - 500 = 1, which returns to collateral as the slot goes flat.
/// The liquidator pays the insurance share, ceil(5 x 50%) = 3.
#[test]
fn what_a_fully_liquidated_bucket_has_left_returns_to_collateral() {
    let (mut desk, trader, _, liquidator) = isolated_long(117);
    assert_eq!(desk.collateral(trader), 883);
    desk.set_mark(ISO, 78);
    let outcome = desk.liquidate(ISO, liquidator, trader);
    assert_eq!(
        (
            outcome.liquidated,
            outcome.price,
            outcome.penalty_to_insurance,
            outcome.insurance_paid
        ),
        (5, 77, 3, 0)
    );
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (0, 0));
    assert_eq!(desk.collateral(trader), 884);
}

#[test]
fn the_liquidation_price_of_a_bucket_is_exact_to_the_atom() {
    for (long, last_sound, first_liquidatable) in [(true, 81, 80), (false, 117, 118)] {
        let (mut desk, trader, maker, _) = isolated_trader();
        desk.fund(trader, ISO, 119).unwrap();
        let (buyer, seller) = if long {
            (trader, maker)
        } else {
            (maker, trader)
        };
        assert_eq!(desk.trade(ISO, buyer, seller, 100, 5), 5);
        desk.set_mark(ISO, last_sound);
        assert!(!desk.liquidatable(trader, ISO), "long {long}");
        desk.set_mark(ISO, first_liquidatable);
        assert!(desk.liquidatable(trader, ISO), "long {long}");
    }
}

#[test]
fn only_a_flat_isolated_bucket_below_zero_is_a_debt() {
    let (desk, trader, _, _) = isolated_trader();
    for (isolated, base, cash, debt) in [
        (true, 0, 100, 0),
        (true, 0, 0, 0),
        (true, 0, -52, 52),
        (true, 5, -52, 0),
        (false, 0, -52, 0),
    ] {
        let mut wide = desk.wide(trader);
        wide.seat.isolated = u8::from(isolated);
        wide.seat.perp[0].base = base;
        wide.overflow.cash[0] = cash;
        assert_eq!(
            wide.bucket_debt(),
            Ok(debt),
            "isolated {isolated} base {base} cash {cash}"
        );
    }
}

#[test]
fn a_cross_debt_is_paid_while_a_bucket_still_holds_a_position() {
    let (mut desk, trader, maker, liquidator) = isolated_trader();
    desk.fund(trader, ISO, 200).unwrap();
    assert_eq!(desk.trade(ISO, trader, maker, 100, 5), 5);
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 30), 30);
    desk.top_up(INSURANCE_SEAT, 500);
    desk.set_mark(CROSS, 70);
    let outcome = desk.liquidate(CROSS, liquidator, trader);
    assert_eq!((outcome.insurance_paid, outcome.uncovered), (103, 0));
    assert_eq!(desk.collateral(trader), 0);
    assert_eq!(desk.collateral(INSURANCE_SEAT), 397);
    assert_eq!((desk.base(trader, ISO), desk.cash(trader, ISO)), (5, 199));
}

/// Vector 3 of section 4.8: equity 118 + 200 - 500 = -182 pays no penalty, so the take
/// is at the mark of 40; insurance 100 and the fee seat 30 leave 52 recorded. The record
/// holds every withdrawal until it is covered.
#[test]
fn a_bucket_debt_is_covered_while_the_cross_account_holds_a_position() {
    let (mut desk, trader, maker, liquidator) = isolated_long(119);
    desk.top_up(INSURANCE_SEAT, 100);
    desk.top_up(FEE_SEAT, 30);
    desk.set_mark(ISO, 40);
    let outcome = desk.liquidate(ISO, liquidator, trader);
    assert_eq!(
        (
            outcome.price,
            outcome.penalty_to_insurance,
            outcome.uncovered
        ),
        (40, 0, 52)
    );
    assert_eq!(desk.rig.w.markets[ISO].params.status, STATUS_REDUCE_ONLY);
    assert_eq!(desk.trade(CROSS, trader, maker, 100, 1), 1);
    assert_eq!(
        desk.withdraw(trader, 1),
        Err(EngineError::ShortfallOutstanding)
    );
    desk.top_up(INSURANCE_SEAT, 1_000);
    assert_eq!(desk.cover(ISO, trader), Ok(52));
    assert_eq!(desk.cash(trader, ISO), 0);
    assert_eq!(
        (desk.base(trader, CROSS), desk.collateral(trader)),
        (1, 880)
    );
    assert_eq!(desk.withdraw(trader, 1), Ok(()));
}

#[test]
fn four_buckets_work_with_no_cross_collateral_left() {
    let mut desk = Desk::with_markets(4);
    let trader = desk.funded(404);
    let maker = desk.funded(PLENTY);
    for m in 0..4 {
        desk.mode(trader, m, true).unwrap();
        desk.fund(trader, m, 101).unwrap();
    }
    assert_eq!(desk.collateral(trader), 0);
    for m in 0..4 {
        assert_eq!(desk.trade(m, trader, maker, 100, 5), 5);
        assert_eq!(desk.cash(trader, m), 100);
    }
    assert_eq!(
        desk.withdraw(trader, 1),
        Err(EngineError::InsufficientCollateral)
    );
}

/// RULES 9 within the account that carries the order (section 4.3): a position on a
/// dislocated market refuses new orders in its own bucket or cross account, and neither a
/// new order nor a resting fill in the other one.
#[test]
fn a_dislocated_market_refuses_orders_only_in_the_account_that_holds_it() {
    let (mut desk, trader, _, _) = isolated_long(200);
    let other = desk.funded(PLENTY);
    desk.place(CROSS, trader, limit(Side::Bid, 90, 1)).unwrap();
    desk.oracle(ISO, ORACLE_DISLOCATED);
    assert!(desk.place(CROSS, trader, limit(Side::Bid, 90, 1)).is_ok());
    assert_eq!(
        desk.place(ISO, trader, limit(Side::Bid, 90, 1)),
        Err(EngineError::OracleDislocated)
    );
    let sold = desk.place(CROSS, other, ioc(Side::Ask, 90, 2)).unwrap();
    assert_eq!((sold.filled, desk.base(trader, CROSS)), (2, 2));

    let flat = desk.funded(PLENTY);
    desk.oracle(ISO, ORACLE_HEALTHY);
    desk.oracle(CROSS, ORACLE_DISLOCATED);
    assert_eq!(
        desk.place(CROSS, trader, limit(Side::Bid, 90, 1)),
        Err(EngineError::OracleDislocated)
    );
    assert_eq!(desk.trade(ISO, trader, flat, 100, 1), 1);
    assert_eq!(desk.base(trader, ISO), 6);
}
