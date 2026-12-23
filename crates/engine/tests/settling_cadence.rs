//! The price source under a crank that sends the source's newest observation every
//! interval, as `sync_price_v4` does on the next layout and `sync_price` on the current
//! one (the same `sync_source`). A move larger than `max_move_bps` between two syncs
//! dislocates the market; the next sync on the same side settles it at the source and
//! opens the settling window; a seat long that market is under maintenance at the new
//! mark but is not liquidated until the first sync at or after the window's end, which
//! turns the market healthy, and the liquidation then lands on the reduce-only market.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;

/// The crank's interval, in seconds.
const INTERVAL: i64 = 10;
const WINDOW: i64 = 60;
const PLENTY: u64 = 100_000_000;
/// 100 lots at 1,000 cost 100,000 and a 30 bps fee of 300; 15,300 leaves 15,000.
const COLLATERAL: u64 = 15_300;
/// 12% under the mark of 1,000, four times the 3% one sync may move it. At 880 the long
/// has 15,000 - 100 * 120 = 3,000 of equity, under 5% of 88,000 = 4,400.
const GAPPED: i64 = 880;

#[test]
fn a_gap_between_two_crank_syncs_settles_at_the_source_and_liquidation_resumes_when_the_window_ends(
) {
    let mut params = perp_params(0);
    params.settle_window = WINDOW;
    let (mut w, m) = perp_world(params);
    let maker = funded(&mut w, PLENTY);
    let long = funded(&mut w, COLLATERAL);
    let liquidator = funded(&mut w, PLENTY);
    buy_from(&mut w, m, long, maker, MARK, 100);
    assert_eq!(w.seats[long as usize].collateral, 15_000);
    let mut feed = PriceFeed::zeroed();
    let mut crank = |w: &mut World, price: i64| {
        w.now += INTERVAL;
        let observed = Observation {
            price,
            publish_time: w.now,
        };
        w.sync(m, &mut feed, observed)
    };
    let health = |w: &World| w.markets[m].params.oracle_health;

    assert_eq!(crank(&mut w, 1_000), Ok(()));
    assert_eq!(health(&w), ORACLE_HEALTHY);
    let start = w.now;

    assert_eq!(crank(&mut w, GAPPED), Ok(()));
    assert_eq!(
        (w.markets[m].price.price, health(&w)),
        (MARK, ORACLE_DISLOCATED),
        "one sync beyond the limit holds the mark"
    );
    assert_eq!(
        w.liquidate(m, liquidator, long, 100).unwrap().status,
        LiquidationStatus::StalePrice
    );

    assert_eq!(crank(&mut w, GAPPED), Ok(()));
    let settles = start + 2 * INTERVAL + WINDOW;
    assert_eq!(
        (
            w.markets[m].price.price,
            health(&w),
            w.markets[m].params.status,
            w.markets[m].incident.settle_until,
        ),
        (880, ORACLE_SETTLING, STATUS_REDUCE_ONLY, settles),
        "the next sync on the same side settles at the source and opens the window"
    );
    let held = w.seats.clone();
    while w.now + INTERVAL < settles {
        assert_eq!(crank(&mut w, GAPPED), Ok(()));
        assert_eq!(health(&w), ORACLE_SETTLING, "at {}", w.now - start);
        assert_eq!(
            w.liquidate(m, liquidator, long, 100).unwrap().status,
            LiquidationStatus::StalePrice,
            "at {}",
            w.now - start
        );
    }
    assert_eq!(w.seats, held, "nothing was liquidated inside the window");
    assert_eq!(w.now, settles - INTERVAL);

    assert_eq!(crank(&mut w, GAPPED), Ok(()));
    assert_eq!(w.now, settles);
    assert_eq!(health(&w), ORACLE_HEALTHY, "the first sync at the end");
    let taken = w.liquidate(m, liquidator, long, 100).unwrap();
    assert_eq!(taken.status, LiquidationStatus::Liquidated);
    assert!(taken.liquidated > 0);
    assert_eq!(
        w.seats[long as usize].slot(m).unwrap().base,
        100 - i64::try_from(taken.liquidated).unwrap()
    );
}
