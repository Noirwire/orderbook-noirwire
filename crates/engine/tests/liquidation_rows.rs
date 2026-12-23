//! A liquidation judged through risk rows agrees exactly with one judged from every
//! market's own accounts. Random seats across two to six perp markets, at random marks,
//! price ages, funding indexes and source health: every market's row reads back as the
//! risk its accounts give, each seat is liquidatable on a market through the rows exactly
//! when it is through the accounts, with the same equity and margins, and a liquidation
//! run against each comes out the same, outcome and bytes. The same markets moved to
//! random ids anywhere in 0 to 55, their rows on whichever pages those ids fall on and
//! read from those pages alone, value every seat exactly as the accounts do.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const LIQUIDATOR_COLLATERAL: u64 = 1_000_000_000;

#[derive(Clone, Debug)]
struct MarketCase {
    mark: u64,
    age: i64,
    index: i64,
    health: u8,
    mm_bps: u16,
    liq_insurance_share_bps: u16,
}

#[derive(Clone, Debug)]
struct PositionCase {
    market: usize,
    base: i64,
    entry: u64,
    checkpoint: i64,
}

#[derive(Clone, Debug)]
struct SeatCase {
    collateral: i64,
    positions: Vec<PositionCase>,
}

fn market_case() -> impl Strategy<Value = MarketCase> {
    (
        1u64..=5_000,
        prop_oneof![4 => Just(0i64), 1 => 0i64..=70],
        -2_000i64..=2_000,
        prop_oneof![
            6 => Just(ORACLE_HEALTHY),
            1 => Just(ORACLE_DISLOCATED),
            1 => Just(ORACLE_SETTLING),
        ],
        200u16..=500,
        prop_oneof![Just(0u16), Just(5_000u16)],
    )
        .prop_map(
            |(mark, age, index, health, mm_bps, liq_insurance_share_bps)| MarketCase {
                mark,
                age,
                index,
                health,
                mm_bps,
                liq_insurance_share_bps,
            },
        )
}

fn seat_case() -> impl Strategy<Value = SeatCase> {
    let position = (
        0usize..6,
        prop_oneof![-50i64..=-1, 1i64..=50],
        100u64..=5_000,
        -2_000i64..=2_000,
    )
        .prop_map(|(market, base, entry, checkpoint)| PositionCase {
            market,
            base,
            entry,
            checkpoint,
        });
    (
        -50_000i64..=200_000,
        prop::collection::vec(position, 1..=SEAT_SLOTS),
    )
        .prop_map(|(collateral, positions)| SeatCase {
            collateral,
            positions,
        })
}

/// Distinct market ids of the next layout, one for each of `count` markets, in random
/// order, so the markets land on random pages.
fn spread_ids(count: usize) -> impl Strategy<Value = Vec<u8>> {
    let every: Vec<u8> = (0..MARKET_IDS as u8).collect();
    prop::sample::subsequence(every, count).prop_shuffle()
}

fn case() -> impl Strategy<Value = (Vec<MarketCase>, Vec<SeatCase>, Vec<u8>)> {
    (2usize..=6).prop_flat_map(|count| {
        (
            prop::collection::vec(market_case(), count),
            prop::collection::vec(seat_case(), 1..=5),
            spread_ids(count),
        )
    })
}

/// The world of a case: its markets, a liquidator with collateral only, and its seats
/// holding their positions as stored, each market's open interest the longs they hold.
/// The positions are written once every seat is open, since the harness checks the
/// exchange's invariants after each call it makes and a lone position has no other side.
fn world_of(markets: &[MarketCase], seats: &[SeatCase]) -> (World, Vec<u32>, u32) {
    let mut w = World::new(10, 8);
    for (id, case) in markets.iter().enumerate() {
        let mut params = perp_params(u8::try_from(id).unwrap());
        params.mm_bps = case.mm_bps;
        params.oracle_health = case.health;
        params.liq_insurance_share_bps = case.liq_insurance_share_bps;
        let m = w.add_market(params);
        w.markets[m].price = Price {
            price: case.mark,
            publish_time: w.now - case.age,
            accepted_at: w.now - case.age,
        };
        w.markets[m].book.funding_index = case.index;
    }
    let liquidator = funded(&mut w, LIQUIDATOR_COLLATERAL);
    let targets: Vec<u32> = seats.iter().map(|_| funded(&mut w, 1)).collect();
    for (case, &seat) in seats.iter().zip(&targets) {
        let stored = &mut w.seats[seat as usize];
        stored.collateral = case.collateral;
        let mut held = 0usize;
        for position in &case.positions {
            let market = position.market % markets.len();
            let id = u8::try_from(market + 1).unwrap();
            if stored.slot_markets[..held].contains(&id) {
                continue;
            }
            stored.slot_markets[held] = id;
            stored.perp[held] = PerpSlot {
                base: position.base,
                quote: -position.base * i64::try_from(position.entry).unwrap(),
                funding_checkpoint: position.checkpoint,
                open_bid_lots: 0,
                open_ask_lots: 0,
            };
            held += 1;
            if position.base > 0 {
                w.markets[market].book.open_interest += position.base.unsigned_abs();
            }
        }
    }
    (w, targets, liquidator)
}

/// Every market's risk as the program reads it from its accounts.
fn from_accounts(w: &World) -> Vec<MarketRisk> {
    w.risks()
}

/// Every market's risk as the next layout reads it: each market's row mirrored from its
/// accounts, written to its page and read back through the one reader.
fn from_rows(w: &World) -> Vec<MarketRisk> {
    let mut pages: Vec<Vec<u8>> = (0..RISK_PAGES)
        .map(|page| {
            let mut bytes = vec![0; RISK_PAGE_SIZE];
            init_risk_page(&mut bytes, u8::try_from(page).unwrap()).unwrap();
            bytes
        })
        .collect();
    let mut created = 0u64;
    for market in &w.markets {
        let id = market.params.market_id;
        let row = RiskRow::default()
            .mirrored(&market.params, &market.price, &market.book)
            .unwrap();
        let page = usize::from(id) / RISK_ROWS_PER_PAGE;
        write_risk_row(&mut pages[page], id, &row, w.now).unwrap();
        created |= 1 << id;
    }
    let slots: Vec<Option<&[u8]>> = pages.iter().map(|page| Some(page.as_slice())).collect();
    let mut table = RiskTable::EMPTY;
    read_risk_rows(&slots, created, created, &mut table).unwrap();
    let mut risks = vec![MarketRisk::NONE; MARKETS];
    for market in &w.markets {
        let id = market.params.market_id;
        risks[usize::from(id)] = table.get(id).unwrap().market_risk();
    }
    risks
}

/// `risks`, market `m`'s at id `ids[m]` of a table of every market id of the next layout.
fn spread(risks: &[MarketRisk], ids: &[u8]) -> Vec<MarketRisk> {
    let mut spread = vec![MarketRisk::NONE; MARKET_IDS];
    for (market, &id) in ids.iter().enumerate() {
        spread[usize::from(id)] = risks[market];
    }
    spread
}

/// Market `m`'s row mirrored from its accounts and written at id `ids[m]`, on the page
/// that id is on, then every row read back through the one reader from those pages
/// alone, the others not passed.
fn spread_rows(w: &World, ids: &[u8]) -> Vec<MarketRisk> {
    let mut pages: Vec<Option<Vec<u8>>> = vec![None; RISK_PAGES];
    let mut created = 0u64;
    for (market, &id) in w.markets.iter().zip(ids) {
        let row = RiskRow::default()
            .mirrored(&market.params, &market.price, &market.book)
            .unwrap();
        let (page, _) = risk_location(id).unwrap();
        let bytes = pages[usize::from(page)].get_or_insert_with(|| {
            let mut bytes = vec![0; RISK_PAGE_SIZE];
            init_risk_page(&mut bytes, page).unwrap();
            bytes
        });
        write_risk_row(bytes, id, &row, w.now).unwrap();
        created |= market_bit(id).unwrap();
    }
    let passed: Vec<usize> = (0..RISK_PAGES).filter(|&p| pages[p].is_some()).collect();
    let named: Vec<usize> = (0..RISK_PAGES)
        .filter(|&p| risk_pages_of(created) & (1 << p) != 0)
        .collect();
    assert_eq!(
        passed, named,
        "the pages passed are the pages of the markets"
    );
    let slots: Vec<Option<&[u8]>> = pages.iter().map(|page| page.as_deref()).collect();
    let mut table = RiskTable::EMPTY;
    read_risk_rows(&slots, created, created, &mut table).unwrap();
    (0..MARKET_IDS as u8)
        .map(|id| {
            table
                .get(id)
                .map_or(MarketRisk::NONE, |row| row.market_risk())
        })
        .collect()
}

/// `seat` with each of its slots moved from market `m` to id `ids[m]`.
fn respread(seat: &Seat, ids: &[u8]) -> Seat {
    let mut moved = *seat;
    for tag in moved.slot_markets.iter_mut().filter(|tag| **tag != 0) {
        *tag = ids[usize::from(*tag) - 1] + 1;
    }
    moved
}

/// `liquidator` liquidates as much of `target` on `market` as the rules allow, at any
/// price, with every other market valued from `risks`. The outcome and every byte after.
fn liquidated(
    w: &World,
    risks: &[MarketRisk],
    market: usize,
    liquidator: u32,
    target: u32,
) -> (EngineResult<LiquidationOutcome>, Vec<u8>) {
    let mut w = w.clone();
    let key = w.key(liquidator);
    let long = w.seats[target as usize]
        .slot(market)
        .is_ok_and(|slot| slot.base > 0);
    let env = Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    };
    let result = {
        let mut view = w.markets[market].as_mut();
        let mut seats = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        liquidate(
            &mut seats,
            &mut view,
            &mut journal,
            None,
            &env,
            Trader {
                seat: liquidator,
                owner: &key,
            },
            &LiquidationRequest {
                target,
                size: u64::MAX,
                worst_price: if long { u64::MAX } else { 0 },
            },
        )
    };
    (result, w.bytes())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_seat_is_liquidatable_through_the_rows_exactly_when_it_is_through_the_accounts(
        (markets, seats, ids) in case()
    ) {
        let (w, targets, liquidator) = world_of(&markets, &seats);
        let accounts = from_accounts(&w);
        let rows = from_rows(&w);
        prop_assert_eq!(&rows, &accounts);
        let spread_accounts = spread(&accounts, &ids);
        let paged = spread_rows(&w, &ids);
        prop_assert_eq!(&paged, &spread_accounts);
        for &target in &targets {
            let seat = w.wide(target);
            let moved = Wide::inline(respread(w.seat(target), &ids));
            let valued = moved.equity(&paged);
            prop_assert_eq!(&valued, &moved.equity(&spread_accounts));
            prop_assert_eq!(&valued, &seat.equity(&accounts));
            prop_assert_eq!(
                moved.initial_margin(&paged),
                seat.initial_margin(&accounts)
            );
            prop_assert_eq!(
                moved.maintenance_margin(&paged),
                seat.maintenance_margin(&accounts)
            );
            for (market, &id) in ids.iter().enumerate() {
                prop_assert_eq!(
                    moved.is_liquidatable(&paged, usize::from(id), w.now),
                    seat.is_liquidatable(&accounts, market, w.now)
                );
            }
        }
        for &target in &targets {
            let wide = w.wide(target);
            let seat = w.seat(target);
            prop_assert_eq!(wide.equity(&rows), wide.equity(&accounts));
            prop_assert_eq!(wide.initial_margin(&rows), wide.initial_margin(&accounts));
            prop_assert_eq!(
                wide.maintenance_margin(&rows),
                wide.maintenance_margin(&accounts)
            );
            for market in 0..markets.len() {
                prop_assert_eq!(
                    wide.is_liquidatable(&rows, market, w.now),
                    wide.is_liquidatable(&accounts, market, w.now)
                );
                if seat.slot(market).is_ok_and(|slot| slot.base != 0) {
                    prop_assert_eq!(
                        liquidated(&w, &rows, market, liquidator, target),
                        liquidated(&w, &accounts, market, liquidator, target)
                    );
                }
            }
        }
    }
}

#[test]
fn the_cases_reach_both_verdicts_and_a_takeover() {
    let markets = [
        MarketCase {
            mark: 1_000,
            age: 0,
            index: 40,
            health: ORACLE_HEALTHY,
            mm_bps: 500,
            liq_insurance_share_bps: 5_000,
        },
        MarketCase {
            mark: 1_300,
            age: 0,
            index: -25,
            health: ORACLE_HEALTHY,
            mm_bps: 400,
            liq_insurance_share_bps: 0,
        },
    ];
    let long_on_the_first = |collateral| SeatCase {
        collateral,
        positions: vec![
            PositionCase {
                market: 0,
                base: 10,
                entry: 1_100,
                checkpoint: 40,
            },
            PositionCase {
                market: 1,
                base: -5,
                entry: 1_000,
                checkpoint: -25,
            },
        ],
    };
    let seats = [long_on_the_first(2_400), long_on_the_first(4_000)];
    let (w, targets, liquidator) = world_of(&markets, &seats);
    let (rows, accounts) = (from_rows(&w), from_accounts(&w));
    let verdicts: Vec<bool> = targets
        .iter()
        .map(|&target| w.wide(target).is_liquidatable(&rows, 0, w.now).unwrap())
        .collect();
    assert_eq!(
        verdicts,
        [true, false],
        "equity 2,400 - 1,000 - 1,500 = -100 and 4,000 - 2,500 = 1,500 against a \
         maintenance of 10 * 1,000 * 5% + 5 * 1,300 * 4% = 760"
    );
    let (through_rows, after_rows) = liquidated(&w, &rows, 0, liquidator, targets[0]);
    let (through_accounts, after_accounts) = liquidated(&w, &accounts, 0, liquidator, targets[0]);
    assert_eq!(through_rows, through_accounts);
    assert_eq!(after_rows, after_accounts);
    assert_eq!(through_rows.unwrap().status, LiquidationStatus::Liquidated);
}
