//! The dead-feed wind-down (`docs/next-layout/05-markets-risk-funding-and-sessions.md`,
//! 7.9): the start and its three refusals, the settlement of cross and isolated
//! positions at the settlement price, and, over random books, money kept to the atom
//! after every settlement, a settlement that changes nothing the second time, and an
//! order of settlements that changes no result the rule keeps.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const WOUND: usize = 0;
const OTHER: usize = 1;
const DEAD_AFTER: u32 = 3_600;
const SEATS: usize = 10;
const TRADERS: usize = 6;

/// A perp of the common settings, 300 bps of move band, with no funding cap and a taker
/// fee of `fee_bps`.
fn params(id: u8, fee_bps: u16) -> MarketParams {
    let mut params = perp_params(id);
    params.taker_fee_bps = fee_bps;
    params.funding_cap_bps = 0;
    params
}

fn page(slots: u32) -> Vec<u64> {
    let bytes = Pool::byte_len(slots as usize).unwrap();
    let mut storage = vec![0u64; bytes / 8];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage)).unwrap();
    pool.grow(slots).unwrap();
    pool.set_limits(u32::MAX, u32::MAX);
    storage
}

fn store<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
) -> OverflowStore<'a> {
    let mut supplied = pages
        .iter_mut()
        .map(|page| Some(bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice())));
    let pages: [Option<&mut [u8]>; HOME_PAGES] =
        core::array::from_fn(|_| supplied.next().flatten());
    let mut store = OverflowStore::new(rows, pages, undo).unwrap();
    store.set_group_waits(GroupWaits::UNKNOWN);
    store
}

fn risks_of(w: &World) -> Vec<MarketRisk> {
    let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
    for market in &w.markets {
        risks[usize::from(market.params.market_id)] =
            MarketRisk::new(&market.params, &market.price, &market.book);
    }
    risks
}

fn env_of(now: i64, risks: &[MarketRisk]) -> Env<'_> {
    Env {
        now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: risks,
        hash: sha,
    }
}

/// `mark` moved by `offset_bps` toward the price, rounded toward the mark, so always
/// inside a band of at least `offset_bps`.
fn band_price(mark: u64, offset_bps: i64) -> u64 {
    let moved = mark * offset_bps.unsigned_abs() / 10_000;
    if offset_bps < 0 {
        mark - moved
    } else {
        mark + moved
    }
}

/// Two perp markets with the pool and the sidecar, so seats may hold either market in
/// isolated margin, and the wind-down record of market `WOUND`.
#[derive(Clone)]
struct Desk {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    wind_down: WindDown,
}

impl Desk {
    fn new(fee_bps: u16) -> Desk {
        let mut w = World::new(SEATS, 16);
        w.add_market(params(0, fee_bps));
        w.add_market(params(1, fee_bps));
        Desk {
            w,
            rows: vec![0; SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(64)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            wind_down: WindDown::default(),
        }
    }

    fn open(&mut self) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let free = ledger.header.free_head as u8;
        let key = [100u8.wrapping_add(free); 32];
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        seat
    }

    fn pay_in(&mut self, seat: u32, amount: u64) {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let seat = self.open();
        self.pay_in(seat, amount);
        seat
    }

    /// Puts market `WOUND` of `seat` in isolated margin and moves `bucket` into it.
    fn isolate(&mut self, seat: u32, bucket: u64) {
        let key = self.w.key(seat);
        {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            let trader = Trader { seat, owner: &key };
            set_margin_mode(&mut ledger, Some(&mut store), trader, WOUND as u8, true).unwrap();
        }
        if bucket == 0 {
            return;
        }
        let risks = risks_of(&self.w);
        let env = env_of(self.w.now, &risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let trader = Trader { seat, owner: &key };
        let amount = i64::try_from(bucket).unwrap();
        move_isolated(
            &mut ledger,
            Some(&mut store),
            &env,
            trader,
            WOUND as u8,
            amount,
            true,
        )
        .unwrap();
    }

    fn place(&mut self, m: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let risks = risks_of(&self.w);
        self.place_on(m, seat, order, &risks)
    }

    /// `place` with the markets as `risks` holds them.
    fn place_on(
        &mut self,
        m: usize,
        seat: u32,
        order: NewOrder,
        risks: &[MarketRisk],
    ) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        let env = env_of(self.w.now, risks);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = self.w.markets[m].as_mut();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let mut journal = Journal::new(&mut self.w.journal);
        place_order_under(
            &mut ledger,
            &mut view,
            &mut journal,
            Some(&mut store),
            &env,
            Trader { seat, owner: &key },
            &order,
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            &mut self.w.fills,
        )
    }

    fn cancel(&mut self, m: usize, seat: u32, order_seq: u64) {
        let key = self.w.key(seat);
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut view = self.w.markets[m].as_mut();
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let trader = Trader { seat, owner: &key };
        cancel_order(&mut ledger, &mut view, Some(&mut store), trader, order_seq).unwrap();
    }

    /// `buyer` takes `lots` from `seller`'s ask at `price`; the filled size. Whatever of
    /// the ask is left is cancelled.
    fn trade(&mut self, m: usize, buyer: u32, seller: u32, price: u64, lots: u64) -> u64 {
        if self
            .place(m, seller, limit(Side::Ask, price, lots))
            .is_err()
        {
            return 0;
        }
        let filled = self
            .place(m, buyer, ioc(Side::Bid, price, lots))
            .map_or(0, |outcome| outcome.filled);
        let left = self.w.markets[m].resting(Side::Ask);
        for order in left.iter().filter(|order| order.seat == seller) {
            self.cancel(m, seller, order.sequence);
        }
        filled
    }

    /// The last accepted mark of `m`, published now.
    fn set_mark(&mut self, m: usize, price: u64) {
        let now = self.w.now;
        self.w.markets[m].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
    }

    /// The feed of market `WOUND` as the program reads it: silent since its mark, which
    /// its bound account still holds, with no incident and a session never changed.
    fn feed(&self) -> DeadFeed {
        let marked = self.w.markets[WOUND].price.publish_time;
        DeadFeed {
            now: self.w.now,
            dead_after: DEAD_AFTER,
            source_publish_time: marked,
            observed_publish_time: Some(marked),
            incident_since: 0,
            session: SESSION_OPEN,
            session_changed_at: 0,
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes.extend_from_slice(bytemuck::bytes_of(&self.wind_down));
        bytes.extend_from_slice(bytemuck::bytes_of(&self.w.header));
        bytes
    }

    fn start_on(&mut self, m: usize, feed: &DeadFeed, price: u64) -> EngineResult<()> {
        self.start_by(Starter::Admin, m, feed, price)
    }

    fn start_by(
        &mut self,
        starter: Starter,
        m: usize,
        feed: &DeadFeed,
        price: u64,
    ) -> EngineResult<()> {
        let before = self.snapshot();
        let mut view = self.w.markets[m].as_mut();
        let started = start_wind_down(&mut view, &mut self.wind_down, feed, price, starter);
        if started.is_err() {
            assert!(before == self.snapshot(), "a refused start changed state");
        }
        started
    }

    fn start(&mut self, price: u64) -> EngineResult<()> {
        let feed = self.feed();
        self.start_on(WOUND, &feed, price)
    }

    fn settle_under(&mut self, seat: u32, room: Option<u64>) -> EngineResult<WindDownSettlement> {
        self.settle_or_pass(seat, room).and_then(|settled| settled)
    }

    /// The settlement as the engine answers it: the outer error refuses the call, the
    /// inner one the seat alone.
    fn settle_or_pass(
        &mut self,
        seat: u32,
        room: Option<u64>,
    ) -> EngineResult<Result<WindDownSettlement, EngineError>> {
        let before = self.snapshot();
        let settled = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut view = self.w.markets[WOUND].as_mut();
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            let mut journal = Journal::new(&mut self.w.journal);
            settle_wound_down(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(&mut store),
                &mut self.wind_down,
                seat,
                room,
            )
        };
        match settled {
            Err(_) | Ok(Err(_)) => assert!(
                before == self.snapshot(),
                "a refused settlement changed state"
            ),
            Ok(Ok(done)) if done == WindDownSettlement::default() => {
                assert!(
                    before == self.snapshot(),
                    "a settlement of nothing changed state"
                )
            }
            Ok(Ok(_)) => {}
        }
        self.check_money();
        settled
    }

    fn settle(&mut self, seat: u32) -> EngineResult<WindDownSettlement> {
        self.settle_under(seat, None)
    }

    fn wide(&self, seat: u32) -> Wide {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let stored = self.w.seats[seat as usize];
        Wide {
            seat: stored,
            overflow: store.load(seat, &stored).unwrap(),
            traded: false,
        }
    }

    fn open_seats(&self) -> Vec<u32> {
        (0..SEATS as u32)
            .filter(|seat| self.w.seats[*seat as usize].is_open())
            .collect()
    }

    /// Collateral and the cash of every bucket.
    fn money(&self, seat: u32) -> i128 {
        let wide = self.wide(seat);
        let cash: i128 = wide
            .overflow
            .cash
            .iter()
            .map(|cash| i128::from(*cash))
            .sum();
        i128::from(wide.seat.collateral) + cash
    }

    fn bucket(&self, seat: u32) -> i64 {
        self.wide(seat).bucket_cash(WOUND).unwrap()
    }

    /// The money market `WOUND`'s position lived in: its bucket's cash when the market is
    /// held in isolated margin, else collateral.
    fn owing(&self, seat: u32) -> i64 {
        match self.wide(seat).isolated_slot(WOUND).unwrap() {
            Some(_) => self.bucket(seat),
            None => self.collateral(seat),
        }
    }

    fn collateral(&self, seat: u32) -> i64 {
        self.w.seats[seat as usize].collateral
    }

    fn held(&self, m: usize) -> i128 {
        self.open_seats()
            .into_iter()
            .map(|seat| i128::from(self.wide(seat).slot(m).unwrap().base))
            .sum()
    }

    fn value(&self) -> i128 {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let risks = risks_of(&self.w);
        wound_down_value(&self.w.seats, Some(&store), &risks, WOUND, &self.wind_down).unwrap()
    }

    /// File 02 2.2, I1', with each position on market `WOUND` valued at the settlement
    /// price: what custody holds, after every call.
    fn check_money(&self) {
        assert_eq!(
            self.value(),
            self.w.custody_collateral,
            "the wind-down identity"
        );
    }

    fn recorded(&self) -> u64 {
        self.w
            .markets
            .iter()
            .map(|market| market.params.uncovered_shortfall)
            .sum()
    }

    /// Every position and order on market `WOUND` is gone, longs equal shorts again on
    /// every market, the market is healthy and paused, and no flat seat owes more than
    /// the markets record.
    fn assert_complete(&self) {
        let market = &self.w.markets[WOUND];
        assert_eq!(market.book.open_interest, 0, "open interest");
        assert_eq!(self.wind_down.short_lots, 0, "short lots");
        assert_eq!((market.book.bid_count, market.book.ask_count), (0, 0));
        assert_eq!(market.params.status, STATUS_PAUSED);
        assert_eq!(market.params.oracle_health, ORACLE_HEALTHY);
        let mut flat_debt = 0u128;
        for seat in self.open_seats() {
            let wide = self.wide(seat);
            let slot = wide.slot(WOUND).unwrap();
            let left = (
                slot.base,
                slot.quote,
                slot.open_bid_lots,
                slot.open_ask_lots,
            );
            assert_eq!(
                left,
                (0, 0, 0, 0),
                "seat {seat} holds on the wound-down market"
            );
            assert_eq!(wide.open_order_count(WOUND).unwrap(), 0);
            if wide.is_flat() && wide.seat.collateral < 0 {
                flat_debt += u128::from(wide.seat.collateral.unsigned_abs());
            }
            flat_debt += u128::from(wide.bucket_debt().unwrap());
        }
        assert!(
            flat_debt <= u128::from(self.recorded()),
            "flat debt above the record"
        );
        assert_eq!(
            self.held(WOUND),
            0,
            "longs equal shorts on the wound-down market"
        );
        assert_eq!(self.held(OTHER), 0, "longs equal shorts elsewhere");
        self.check_money();
    }
}

/// A long and a short of 10 lots bought at 1,000 between two cross seats of 2,000, the
/// funding index then at 5 (the long owes 50), the mark at 900, and the feed silent for
/// `DEAD_AFTER` since.
fn pair() -> (Desk, u32, u32) {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_000);
    let short = desk.funded(2_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    desk.w.markets[WOUND].book.funding_index = 5;
    desk.set_mark(WOUND, 900);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.check_money();
    (desk, long, short)
}

#[test]
fn a_long_and_a_short_settle_at_the_price_with_their_funding_and_nothing_else() {
    let (mut desk, long, short) = pair();
    desk.start(927).unwrap();
    assert_eq!(desk.w.markets[WOUND].params.status, STATUS_PAUSED);
    assert_eq!(desk.w.markets[WOUND].params.oracle_health, ORACLE_SETTLING);
    assert_eq!(
        desk.wind_down,
        WindDown {
            price: 927,
            short_lots: 10
        }
    );

    let settled = desk.settle(long).unwrap();
    assert_eq!(
        settled,
        WindDownSettlement {
            base: 10,
            ..WindDownSettlement::default()
        }
    );
    assert_eq!(desk.collateral(long), 2_000 + 9_270 - 10_000 - 50);
    assert_eq!(desk.w.markets[WOUND].book.open_interest, 0);
    assert_eq!(
        desk.w.markets[WOUND].params.oracle_health, ORACLE_SETTLING,
        "a short still holds"
    );

    let settled = desk.settle(short).unwrap();
    assert_eq!(settled.base, -10);
    assert_eq!(desk.collateral(short), 2_000 - 9_270 + 10_000 + 50);
    desk.assert_complete();
}

#[test]
fn a_market_with_nothing_open_is_healthy_from_the_start() {
    let mut desk = Desk::new(0);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(MARK).unwrap();
    assert_eq!(desk.w.markets[WOUND].params.oracle_health, ORACLE_HEALTHY);
    assert_eq!(desk.wind_down.short_lots, 0);
    desk.assert_complete();
}

#[test]
fn a_start_waits_until_the_feed_has_been_silent_for_dead_after() {
    let (desk, _, _) = pair();
    let marked = desk.w.markets[WOUND].price.publish_time;
    let refused = Err(EngineError::WindDownEarly);
    let at = |desk: &Desk, feed: DeadFeed| desk.clone().start_on(WOUND, &feed, 900);

    let one_second_early = DeadFeed {
        now: marked + i64::from(DEAD_AFTER) - 1,
        ..desk.feed()
    };
    assert_eq!(at(&desk, one_second_early), refused);
    let off = DeadFeed {
        dead_after: 0,
        ..desk.feed()
    };
    assert_eq!(at(&desk, off), refused);
    let source_newer = DeadFeed {
        source_publish_time: marked + 1,
        ..desk.feed()
    };
    assert_eq!(at(&desk, source_newer), refused);
    let still_publishing = DeadFeed {
        observed_publish_time: Some(marked + 1),
        ..desk.feed()
    };
    assert_eq!(at(&desk, still_publishing), refused);
    let from_the_future = DeadFeed {
        observed_publish_time: Some(desk.w.now + 1),
        ..desk.feed()
    };
    assert_eq!(at(&desk, from_the_future), refused);

    let older_observation = DeadFeed {
        observed_publish_time: Some(marked - 5),
        ..desk.feed()
    };
    assert_eq!(at(&desk, older_observation), Ok(()));
    assert_eq!(at(&desk, desk.feed()), Ok(()));
}

#[test]
fn a_start_waits_until_the_mark_is_older_than_its_price_age() {
    let mut desk = Desk::new(0);
    desk.set_mark(WOUND, 1_000);
    let long = desk.funded(2_000);
    let short = desk.funded(2_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    let price_age = i64::from(DEAD_AFTER) + 600;
    desk.w.markets[WOUND].params.max_price_age = price_age;
    let refused = Err(EngineError::WindDownEarly);

    desk.w.now += i64::from(DEAD_AFTER);
    assert_eq!(desk.start(1_000), refused);
    desk.w.now += 600;
    assert_eq!(desk.start(1_000), refused, "as old as it may be: fresh");
    desk.w.now += 1;
    assert_eq!(desk.start(1_000), Ok(()));
}

#[test]
fn a_start_counts_silence_from_a_source_that_gave_an_observation_and_from_its_last_incident() {
    let (desk, _, _) = pair();
    let marked = desk.w.markets[WOUND].price.publish_time;
    let now = desk.w.now;
    let refused = Err(EngineError::WindDownEarly);
    let at = |desk: &Desk, feed: DeadFeed| desk.clone().start_on(WOUND, &feed, 900);

    let nothing_taken_since_bound = DeadFeed {
        source_publish_time: 0,
        observed_publish_time: Some(marked - 10_000),
        ..desk.feed()
    };
    assert_eq!(at(&desk, nothing_taken_since_bound), refused);
    let source_changed_within = DeadFeed {
        incident_since: now - i64::from(DEAD_AFTER) + 1,
        ..desk.feed()
    };
    assert_eq!(at(&desk, source_changed_within), refused);
    let bound_to_nothing_changed_within = DeadFeed {
        source_publish_time: 0,
        observed_publish_time: None,
        incident_since: now - i64::from(DEAD_AFTER) + 1,
        ..desk.feed()
    };
    assert_eq!(at(&desk, bound_to_nothing_changed_within), refused);

    let source_changed_dead_after_ago = DeadFeed {
        incident_since: now - i64::from(DEAD_AFTER),
        ..desk.feed()
    };
    assert_eq!(at(&desk, source_changed_dead_after_ago), Ok(()));
    let bound_to_nothing = DeadFeed {
        source_publish_time: 0,
        observed_publish_time: None,
        ..desk.feed()
    };
    assert_eq!(at(&desk, bound_to_nothing), Ok(()));
}

#[test]
fn a_closed_session_proves_no_silence_and_an_opening_restarts_the_count() {
    let (desk, _, _) = pair();
    let now = desk.w.now;
    let refused = Err(EngineError::WindDownEarly);
    let at = |desk: &Desk, feed: DeadFeed| desk.clone().start_on(WOUND, &feed, 900);

    let closed_long_ago = DeadFeed {
        session: SESSION_CLOSED,
        session_changed_at: now - 10 * i64::from(DEAD_AFTER),
        ..desk.feed()
    };
    assert_eq!(at(&desk, closed_long_ago), refused);
    let opened_within = DeadFeed {
        session_changed_at: now - i64::from(DEAD_AFTER) + 1,
        ..desk.feed()
    };
    assert_eq!(at(&desk, opened_within), refused);

    let opened_dead_after_ago = DeadFeed {
        session_changed_at: now - i64::from(DEAD_AFTER),
        ..desk.feed()
    };
    assert_eq!(at(&desk, opened_dead_after_ago), Ok(()));
}

/// The pair's market, its feed read `quiet` seconds after its mark.
fn quiet_for(desk: &Desk, quiet: i64) -> DeadFeed {
    DeadFeed {
        now: desk.w.markets[WOUND].price.publish_time + quiet,
        ..desk.feed()
    }
}

#[test]
fn anyone_may_start_after_twice_dead_after_at_the_last_mark() {
    let (desk, _, _) = pair();
    let feed = quiet_for(&desk, 2 * i64::from(DEAD_AFTER));
    let started = desk.clone().start_by(Starter::Anyone, WOUND, &feed, 900);
    assert_eq!(started, Ok(()));
}

#[test]
fn anyone_is_refused_before_twice_dead_after() {
    let (desk, _, _) = pair();
    let feed = quiet_for(&desk, 2 * i64::from(DEAD_AFTER) - 1);
    let at = |starter| desk.clone().start_by(starter, WOUND, &feed, 900);
    assert_eq!(at(Starter::Anyone), Err(EngineError::WindDownEarly));
    assert_eq!(at(Starter::Admin), Ok(()));
}

#[test]
fn anyone_is_refused_at_any_price_but_the_last_mark() {
    let (desk, _, _) = pair();
    let feed = quiet_for(&desk, 2 * i64::from(DEAD_AFTER));
    let at = |price| desk.clone().start_by(Starter::Anyone, WOUND, &feed, price);
    let refused = Err(EngineError::WindDownPrice);
    assert_eq!(at(901), refused);
    assert_eq!(at(899), refused);
}

#[test]
fn the_admin_still_starts_after_dead_after_inside_the_band() {
    let (desk, _, _) = pair();
    let feed = quiet_for(&desk, i64::from(DEAD_AFTER));
    let started = desk.clone().start_by(Starter::Admin, WOUND, &feed, 927);
    assert_eq!(started, Ok(()));
}

#[test]
fn anyone_starts_a_scheduled_market_only_inside_one_session() {
    const SESSION_DEAD_AFTER: u32 = 9_000;
    const QUIET: i64 = 2 * SESSION_DEAD_AFTER as i64;
    let (desk, _, _) = pair();
    let open = desk.w.markets[WOUND].price.publish_time + 100_000;
    let session_at = |now: i64, session: u8, changed_at: i64| {
        let feed = DeadFeed {
            now,
            dead_after: SESSION_DEAD_AFTER,
            session,
            session_changed_at: changed_at,
            ..desk.feed()
        };
        desk.clone().start_by(Starter::Anyone, WOUND, &feed, 900)
    };
    let refused = Err(EngineError::WindDownEarly);

    assert_eq!(session_at(open + QUIET - 1, SESSION_OPEN, open), refused);
    assert_eq!(session_at(open + QUIET, SESSION_OPEN, open), Ok(()));

    let close = open + 17_000;
    let next_open = close + 60_000;
    for now in [close, open + QUIET, next_open - 1] {
        assert_eq!(session_at(now, SESSION_CLOSED, close), refused);
    }
    assert_eq!(
        session_at(next_open + QUIET - 1, SESSION_OPEN, next_open),
        refused
    );
    assert_eq!(
        session_at(next_open + QUIET, SESSION_OPEN, next_open),
        Ok(())
    );
}

#[test]
fn the_settlement_price_lies_within_the_move_band_of_the_last_mark() {
    let (desk, _, _) = pair();
    let refused = Err(EngineError::WindDownPrice);
    let start = |price: u64| desk.clone().start(price);
    assert_eq!(start(927), Ok(()), "900 and 300 bps: exactly 27 above");
    assert_eq!(start(873), Ok(()), "exactly 27 below");
    assert_eq!(start(928), refused);
    assert_eq!(start(872), refused);
    assert_eq!(start(0), refused);

    let mut high = desk.clone();
    high.set_mark(WOUND, MAX_PRICE);
    high.w.now += i64::from(DEAD_AFTER);
    assert_eq!(high.clone().start(MAX_PRICE + 1), refused);
    assert_eq!(high.start(MAX_PRICE), Ok(()));

    let mut unpriced = desk.clone();
    unpriced.w.markets[WOUND].price.price = 0;
    assert_eq!(
        unpriced.start(1),
        refused,
        "a market with no mark has no band"
    );
}

#[test]
fn a_spot_market_a_second_start_and_a_settlement_before_any_start_are_refused() {
    let (mut desk, long, _) = pair();
    let refused = EngineError::WindDownState;
    assert_eq!(desk.settle(long), Err(refused), "not wound down yet");

    let spot = desk.w.add_market(spot_params(2));
    let feed = desk.feed();
    assert_eq!(desk.start_on(spot, &feed, MARK), Err(refused));

    desk.start(900).unwrap();
    assert_eq!(desk.start(900), Err(refused), "wound down already");
}

#[test]
fn nothing_trades_a_wound_down_market() {
    let (mut desk, long, short) = pair();
    desk.start(900).unwrap();
    let before = desk.snapshot();
    assert_eq!(
        desk.place(WOUND, short, limit(Side::Ask, 900, 1)),
        Err(EngineError::MarketPaused)
    );
    assert_eq!(
        desk.place(WOUND, long, reduce_only(ioc(Side::Ask, 900, 1))),
        Err(EngineError::MarketPaused)
    );
    assert!(before == desk.snapshot());
}

#[test]
fn an_isolated_position_settles_into_its_bucket_and_the_bucket_returns_to_collateral() {
    let mut desk = Desk::new(0);
    let isolated = desk.funded(3_000);
    desk.isolate(isolated, 1_500);
    let short = desk.funded(5_000);
    assert_eq!(desk.trade(WOUND, isolated, short, 1_000, 10), 10);
    desk.set_mark(WOUND, 1_000);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(1_030).unwrap();

    desk.settle(isolated).unwrap();
    assert_eq!(desk.bucket(isolated), 0);
    assert_eq!(desk.collateral(isolated), 1_500 + 1_500 + 300);
    desk.settle(short).unwrap();
    assert_eq!(desk.collateral(short), 5_000 - 300);
    desk.assert_complete();
}

/// A seat of 3,000 long 10 lots at 1,000 in a bucket of 1,000, the mark then at 880, the
/// insurance seat holding `insurance`; started at 854, so the bucket ends 460 short.
fn bucket_in_debt(insurance: u64) -> (Desk, u32, u32) {
    let mut desk = Desk::new(0);
    let isolated = desk.funded(3_000);
    desk.isolate(isolated, 1_000);
    let short = desk.funded(5_000);
    assert_eq!(desk.trade(WOUND, isolated, short, 1_000, 10), 10);
    if insurance > 0 {
        desk.pay_in(INSURANCE_SEAT, insurance);
    }
    desk.set_mark(WOUND, 880);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(854).unwrap();
    (desk, isolated, short)
}

#[test]
fn a_bucket_left_short_is_paid_by_insurance_and_the_rest_is_recorded_never_from_collateral() {
    let (mut desk, isolated, short) = bucket_in_debt(300);
    let epoch = desk.w.header.debt_epoch;
    let settled = desk.settle(isolated).unwrap();
    let paid = (
        settled.insurance_paid,
        settled.fee_seat_paid,
        settled.uncovered,
    );
    assert_eq!(paid, (300, 0, 160));
    assert_eq!(desk.bucket(isolated), -160);
    assert_eq!(
        desk.collateral(isolated),
        2_000,
        "collateral is never touched"
    );
    assert_eq!(desk.collateral(INSURANCE_SEAT), 0);
    assert_eq!(desk.recorded(), 160);
    assert_eq!(desk.w.header.debt_epoch, epoch.wrapping_add(1));
    assert_eq!(
        desk.w.markets[WOUND].params.status, STATUS_PAUSED,
        "a recorded shortfall leaves the market paused"
    );
    desk.settle(short).unwrap();
    assert_eq!(desk.collateral(short), 5_000 + 1_460);
    desk.assert_complete();
}

#[test]
fn a_cross_debt_takes_insurance_up_to_the_room_then_the_fee_seat() {
    let mut desk = Desk::new(0);
    let long = desk.funded(1_100);
    let short = desk.funded(5_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    desk.pay_in(INSURANCE_SEAT, 1_000);
    desk.pay_in(FEE_SEAT, 50);
    desk.set_mark(WOUND, 880);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(854).unwrap();

    let settled = desk.settle_under(long, Some(100)).unwrap();
    let paid = (
        settled.insurance_paid,
        settled.fee_seat_paid,
        settled.uncovered,
    );
    assert_eq!(paid, (100, 50, 210), "a debt of 1,100 - 1,460");
    assert_eq!(desk.collateral(long), -210);
    assert_eq!(desk.collateral(INSURANCE_SEAT), 900);
    assert_eq!(desk.collateral(FEE_SEAT), 0);
    desk.settle(short).unwrap();
    desk.assert_complete();
}

#[test]
fn a_seat_its_own_numbers_refuse_is_left_as_it_was_and_the_call_goes_on() {
    let (mut desk, long, short) = pair();
    desk.start(900).unwrap();
    let near_cap = (1i64 << 62) - 500;
    desk.w.custody_collateral += i128::from(near_cap - desk.collateral(short));
    desk.w.seats[short as usize].collateral = near_cap;

    assert_eq!(
        desk.settle_or_pass(short, None),
        Ok(Err(EngineError::BalanceCapExceeded)),
        "a gain of 1,050 beyond the balance cap"
    );
    assert_eq!(desk.collateral(short), near_cap);
    assert_eq!(desk.wind_down.short_lots, 10);
    assert_eq!(desk.settle(long).unwrap().base, 10);
    assert_eq!(desk.w.markets[WOUND].book.open_interest, 0);
    assert_eq!(desk.wind_down.short_lots, 10, "the short still waits");
}

/// A refusal that is no seat's own, a broken invariant or a pool that does not read,
/// refuses the call, so a range never passes over it as one seat's numbers, and nothing
/// of the call stands.
#[test]
fn a_broken_invariant_or_an_unread_pool_refuses_the_call_not_the_seat() {
    let (mut desk, long, short) = pair();
    desk.start(900).unwrap();
    let broken = EngineError::InvariantBroken;
    let mut no_interest = desk.clone();
    no_interest.w.markets[WOUND].book.open_interest = 0;
    assert_eq!(
        no_interest.settle_or_pass(long, None),
        Err(broken),
        "a long of 10 lots on an open interest of none"
    );
    let mut no_shorts = desk.clone();
    no_shorts.wind_down.short_lots = 0;
    assert_eq!(no_shorts.settle_or_pass(short, None), Err(broken));

    let (mut desk, isolated, _) = bucket_in_debt(0);
    let before = desk.snapshot();
    let unread = {
        let mut view = desk.w.markets[WOUND].as_mut();
        let mut ledger = ledger(&mut desk.w.header, &mut desk.w.seats);
        let mut journal = Journal::new(&mut desk.w.journal);
        settle_wound_down(
            &mut ledger,
            &mut view,
            &mut journal,
            None,
            &mut desk.wind_down,
            isolated,
            None,
        )
    };
    assert_eq!(
        unread,
        Err(EngineError::ChainIncomplete),
        "a bucket read without the pool"
    );
    assert!(before == desk.snapshot());
}

#[test]
fn resting_orders_are_released_by_a_settlement_even_without_a_position() {
    let (mut desk, long, short) = pair();
    let quoting = desk.funded(5_000);
    desk.w.now -= i64::from(DEAD_AFTER);
    desk.set_mark(WOUND, 900);
    desk.place(WOUND, quoting, limit(Side::Bid, 870, 5))
        .unwrap();
    desk.place(WOUND, quoting, limit(Side::Ask, 930, 5))
        .unwrap();
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(900).unwrap();

    let settled = desk.settle(quoting).unwrap();
    assert_eq!(
        settled,
        WindDownSettlement {
            orders_cancelled: 2,
            ..WindDownSettlement::default()
        }
    );
    assert_eq!(desk.collateral(quoting), 5_000);
    let book = &desk.w.markets[WOUND].book;
    assert_eq!((book.bid_count, book.ask_count), (0, 0));
    desk.settle(long).unwrap();
    desk.settle(short).unwrap();
    desk.assert_complete();
}

#[test]
fn a_cross_seat_with_another_leg_keeps_its_loss_for_that_leg_and_is_paid_nothing() {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_500);
    let short = desk.funded(20_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 1), 1);
    desk.pay_in(INSURANCE_SEAT, 10_000);
    desk.set_mark(WOUND, 700);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(700).unwrap();

    let settled = desk.settle(long).unwrap();
    assert_eq!(settled.base, 10);
    assert_eq!((settled.insurance_paid, settled.uncovered), (0, 0));
    assert_eq!(desk.collateral(long), 2_500 - 3_000);
    desk.settle(short).unwrap();
    assert_eq!(desk.collateral(INSURANCE_SEAT), 10_000);
    assert_eq!(desk.recorded(), 0);
    desk.assert_complete();
}

/// The rules of a settlement under bit 12: market `WOUND` in the first group and `OTHER`
/// in the second, each group planned to gap `gap_bps`.
fn marking(gap_bps: u16) -> LossRules {
    LossRules {
        debt_marks: Some(PlannedGaps {
            gap_bps: [gap_bps; GROUPS],
            markets: [1 << WOUND, 1 << OTHER, 0],
        }),
        ..LossRules::default()
    }
}

impl Desk {
    /// The markets as the settlement's rows hold them, market `OTHER` closed 30 seconds
    /// after its last price.
    fn other_closed(&self) -> Vec<MarketRisk> {
        let mut risks = risks_of(&self.w);
        risks[OTHER].session = SESSION_CLOSED;
        risks[OTHER].session_changed_at = self.w.markets[OTHER].price.publish_time + 30;
        risks
    }

    /// The markets the settlement of `seat` marks, read from the seat as it stands and the
    /// markets as `risks` holds them.
    fn debt_marks(&self, seat: u32, risks: &[MarketRisk], rules: &LossRules) -> DebtMarks {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        settlement_debt_marks(
            &self.w.seats,
            Some(&store),
            risks,
            WOUND,
            seat,
            self.w.now,
            rules,
        )
        .unwrap()
    }
}

/// A debt on the closed legs of the markets in `markets`: profit waits for their marks.
fn waits_on(markets: u64) -> DebtMarks {
    DebtMarks {
        debt_waits: markets,
        owing: 0,
    }
}

/// A debt left on legs of the markets in `markets` whose marks may still act.
fn owed_on(markets: u64) -> DebtMarks {
    DebtMarks {
        debt_waits: 0,
        owing: markets,
    }
}

/// A cross seat of 2,500 long 10 lots bought at 1,000 on market `WOUND` and on market
/// `OTHER`, whose feed is silent since, settled on `WOUND` at 980: it keeps 2,300 and the
/// leg on `OTHER`. Returns (desk, seat).
fn settled_beside_other() -> (Desk, u32) {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_500);
    let short = desk.funded(20_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(980).unwrap();

    let settled = desk.settle(long).unwrap();
    assert_eq!((settled.base, settled.uncovered), (10, 0));
    assert_eq!(desk.collateral(long), 2_500 - 200);
    assert_eq!(desk.wide(long).slot(OTHER).unwrap().base, 10);
    (desk, long)
}

/// A cross seat long on market `WOUND` and on market `OTHER`, which closed with its feed
/// silent, settles a loss on `WOUND` that leaves it only the closed leg. Below zero once
/// that leg is valued at its group's planned gap, it owes a debt no takeover can record
/// before `OTHER` opens: the settlement marks `OTHER`, as a takeover would, and records no
/// amount anywhere. Nothing is marked when the leg survives the gap, when the account is
/// not below zero at a mark that may act, with bit 12 clear, or for a seat the settlement
/// left nothing on.
#[test]
fn a_settlement_that_leaves_a_debt_on_a_closed_leg_marks_that_market() {
    let (mut desk, long) = settled_beside_other();
    let closed = desk.other_closed();
    assert_eq!(
        desk.debt_marks(long, &closed, &marking(2_500)),
        waits_on(1 << OTHER),
        "valued at 750, the leg leaves 2,300 - 2,500 below zero"
    );
    assert_eq!(desk.recorded(), 0);
    assert_eq!(
        desk.debt_marks(long, &closed, &marking(200)),
        DebtMarks::default(),
        "valued at 980, the leg leaves 2,100"
    );
    assert_eq!(
        desk.debt_marks(long, &closed, &LossRules::default()),
        DebtMarks::default(),
        "with bit 12 clear nothing is marked"
    );

    desk.set_mark(OTHER, 1_000);
    let fresh = risks_of(&desk.w);
    assert_eq!(
        desk.debt_marks(long, &fresh, &marking(2_500)),
        DebtMarks::default(),
        "at its fresh mark the leg leaves the account above zero"
    );

    let flat = desk.funded(1_000);
    assert_eq!(
        desk.debt_marks(flat, &closed, &marking(2_500)),
        DebtMarks::default()
    );
}

/// A settlement that leaves its seat a leg on a dislocated market never fails for it,
/// with bit 12 set: the leg counts as equity that cannot be computed, so its market is
/// marked, open and in another group, and the seat stays settled.
#[test]
fn a_dislocated_other_leg_never_fails_a_settlement() {
    let (mut desk, long) = settled_beside_other();
    desk.set_mark(OTHER, 1_000);
    let mut dislocated = risks_of(&desk.w);
    dislocated[OTHER].oracle_health = ORACLE_DISLOCATED;
    assert_eq!(
        desk.debt_marks(long, &dislocated, &marking(2_500)),
        waits_on(1 << OTHER)
    );
}

/// A settlement that leaves its seat below zero on a leg that may not act marks that
/// leg's market, open and in another group: a feed silent past `max_price_age`, or a
/// market paused on a healthy, fresh feed. Unpaused at a fresh mark the leg may act, so
/// the debt is left on a leg a takeover can still reach.
#[test]
fn a_settlement_that_leaves_a_debt_on_a_stale_or_paused_leg_marks_that_market() {
    let (mut desk, long) = settled_beside_other();
    let stale = risks_of(&desk.w);
    assert_eq!(
        desk.debt_marks(long, &stale, &marking(2_500)),
        waits_on(1 << OTHER)
    );

    desk.set_mark(OTHER, 760);
    let fresh = risks_of(&desk.w);
    let paused = LossRules {
        paused: 1 << OTHER,
        ..marking(2_500)
    };
    assert_eq!(
        desk.debt_marks(long, &fresh, &paused),
        waits_on(1 << OTHER),
        "valued at 760, the leg leaves 2,300 - 2,400 below zero"
    );
    assert_eq!(
        desk.debt_marks(long, &fresh, &marking(2_500)),
        owed_on(1 << OTHER)
    );
}

/// A settlement that leaves a solvent seat a leg that may act and another with no price
/// marks nothing: whether it is below zero is read with every leg counted, the unpriced
/// one at its edge.
#[test]
fn a_settlement_of_a_solvent_seat_with_an_unpriced_leg_arms_nothing() {
    const THIRD: usize = 2;
    let mut desk = Desk::new(0);
    desk.w.add_market(params(2, 0));
    let long = desk.funded(3_100);
    let short = desk.funded(20_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(THIRD, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(980).unwrap();
    desk.set_mark(OTHER, 1_000);

    desk.settle(long).unwrap();
    assert_eq!(desk.collateral(long), 3_100 - 200);
    let rules = LossRules {
        debt_marks: Some(PlannedGaps {
            gap_bps: [2_500; GROUPS],
            markets: [1 << WOUND, 1 << OTHER | 1 << THIRD, 0],
        }),
        ..LossRules::default()
    };
    assert_eq!(
        desk.debt_marks(long, &risks_of(&desk.w), &rules),
        DebtMarks::default(),
        "counted: 2,900 + 0 - 500"
    );
}

impl Desk {
    /// `keeper` takes over every lot of `target` on market `m` it may, under `rules`, with
    /// the markets as `risks` holds them.
    fn liquidate(
        &mut self,
        m: usize,
        risks: &[MarketRisk],
        keeper: u32,
        target: u32,
        rules: &LossRules,
    ) -> (LiquidationOutcome, LossTally) {
        let key = self.w.key(keeper);
        let env = env_of(self.w.now, risks);
        let long = self.wide(target).slot(m).unwrap().base > 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if long { u64::MAX } else { 0 },
        };
        let done = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut view = self.w.markets[m].as_mut();
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            let mut journal = Journal::new(&mut self.w.journal);
            liquidate_with(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(&mut store),
                &env,
                Trader {
                    seat: keeper,
                    owner: &key,
                },
                &request,
                rules,
            )
            .unwrap()
        };
        self.check_money();
        done
    }
}

/// A seat holding a leg on a wound-down market, whose row carries the settlement price as
/// its mark, is liquidated on another market: the wound-down leg counts its loss at that
/// price and shields nothing, is never taken over, and is never marked under bit 12, since
/// its own settlement books its debt.
#[test]
fn a_wound_down_leg_never_shields_the_seat() {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_100);
    let short = desk.funded(50_000);
    let keeper = desk.funded(50_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(980).unwrap();
    desk.set_mark(OTHER, 800);
    let mut rows = risks_of(&desk.w);
    rows[WOUND].wound_down = true;
    rows[WOUND].mark = 980;

    let (outcome, tally) = desk.liquidate(OTHER, &rows, keeper, long, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    let wide = desk.wide(long);
    let left = |m: usize| wide.slot(m).unwrap().base;
    assert_eq!((left(WOUND), left(OTHER)), (10, 0));
    assert!(
        desk.collateral(long) < 200,
        "the leg's loss of 200 at 980 leaves the account below zero"
    );
    assert_eq!(tally.debt_waits, 0, "the wound-down leg is never marked");
}

/// The start leaves the settlement price as the row's mark. Even with that mark inside
/// its price age, the wound-down leg is not a priced position to lean on for a new order.
#[test]
fn a_wound_down_leg_inside_its_price_age_refuses_new_orders() {
    let mut desk = Desk::new(0);
    let long = desk.funded(1_100);
    let short = desk.funded(50_000);
    let maker = desk.funded(50_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(1_030).unwrap();
    desk.set_mark(OTHER, 1_000);
    desk.place(OTHER, maker, limit(Side::Ask, 1_000, 3))
        .unwrap();

    let mut rows = risks_of(&desk.w);
    rows[WOUND].wound_down = true;
    rows[WOUND].mark = 1_030;
    rows[WOUND].publish_time = desk.w.now;
    rows[WOUND].max_price_age = 86_400;
    assert_eq!(rows[WOUND].oracle_health, ORACLE_SETTLING);
    assert_eq!(
        desk.place_on(OTHER, long, ioc(Side::Bid, 1_000, 3), &rows),
        Err(EngineError::StalePrice)
    );
}

/// A winning leg on a wound-down market counts its loss side only: its profit never
/// makes up for a losing leg elsewhere.
#[test]
fn a_wound_down_winner_never_props_up_a_losing_leg() {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_700);
    let short = desk.funded(50_000);
    let keeper = desk.funded(50_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(1_030).unwrap();
    desk.set_mark(OTHER, 800);
    let mut rows = risks_of(&desk.w);
    rows[WOUND].wound_down = true;
    rows[WOUND].mark = 1_030;

    let (outcome, _) = desk.liquidate(OTHER, &rows, keeper, long, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::Liquidated);
    assert_eq!(desk.wide(long).slot(WOUND).unwrap().base, 10);
}

/// A losing leg on a wound-down market counts at the settlement price, which is what its
/// settlement pays, and not across a planned gap.
#[test]
fn a_wound_down_loser_counts_at_the_settlement_price_not_its_edge() {
    let mut desk = Desk::new(0);
    let long = desk.funded(2_100);
    let short = desk.funded(50_000);
    let keeper = desk.funded(50_000);
    assert_eq!(desk.trade(WOUND, long, short, 1_000, 10), 10);
    assert_eq!(desk.trade(OTHER, long, short, 1_000, 10), 10);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.start(970).unwrap();
    desk.set_mark(OTHER, 940);
    let mut rows = risks_of(&desk.w);
    rows[WOUND].wound_down = true;
    rows[WOUND].mark = 970;

    let (outcome, _) = desk.liquidate(OTHER, &rows, keeper, long, &marking(2_500));
    assert_eq!(outcome.status, LiquidationStatus::NotLiquidatable);
}

#[derive(Clone, Debug)]
struct TraderPlan {
    collateral: u64,
    /// The share of its collateral, in percent, the trader moves into a bucket of market
    /// `WOUND`, when it holds that market in isolated margin.
    bucket_percent: Option<u64>,
}

#[derive(Clone, Debug)]
struct Deal {
    buyer: usize,
    seller: usize,
    market: usize,
    price: u64,
    lots: u64,
}

#[derive(Clone, Debug)]
struct Rest {
    trader: usize,
    bid: bool,
    step: u64,
    lots: u64,
}

#[derive(Clone, Debug)]
struct Scene {
    traders: Vec<TraderPlan>,
    deals: Vec<Deal>,
    rests: Vec<Rest>,
    funding: i64,
    mark: u64,
    offset_bps: i64,
    insurance: u64,
    fees: u64,
    fee_bps: u16,
    /// The insurance room every settlement is given, as a group cap would.
    room: Option<u64>,
}

fn trader_plan() -> impl Strategy<Value = TraderPlan> {
    (300u64..6_000, prop::option::weighted(0.4, 0u64..=100)).prop_map(
        |(collateral, bucket_percent)| TraderPlan {
            collateral,
            bucket_percent,
        },
    )
}

fn deal() -> impl Strategy<Value = Deal> {
    let market = prop_oneof![3 => Just(WOUND), 1 => Just(OTHER)];
    (0..TRADERS, 0..TRADERS, market, 97u64..=103, 1u64..=20).prop_map(
        |(buyer, seller, market, ticks, lots)| Deal {
            buyer,
            seller,
            market,
            price: ticks * 10,
            lots,
        },
    )
}

fn rest() -> impl Strategy<Value = Rest> {
    (0..TRADERS, any::<bool>(), 0u64..=5, 1u64..=10).prop_map(|(trader, bid, step, lots)| Rest {
        trader,
        bid,
        step,
        lots,
    })
}

fn scene() -> impl Strategy<Value = Scene> {
    let book = (
        prop::collection::vec(trader_plan(), TRADERS),
        prop::collection::vec(deal(), 0..32),
        prop::collection::vec(rest(), 0..6),
    );
    let prices = (-20i64..=20, 750u64..=1_250, -300i64..=300);
    let payers = (
        prop_oneof![Just(0u64), 0u64..=6_000],
        prop_oneof![Just(0u64), 0u64..=1_500],
        prop_oneof![Just(0u16), Just(10u16)],
        prop::option::of(0u64..=3_000),
    );
    (book, prices, payers).prop_map(
        |(
            (traders, deals, rests),
            (funding, mark, offset_bps),
            (insurance, fees, fee_bps, room),
        )| {
            Scene {
                traders,
                deals,
                rests,
                funding,
                mark,
                offset_bps,
                insurance,
                fees,
                fee_bps,
                room,
            }
        },
    )
}

fn order() -> impl Strategy<Value = Vec<u32>> {
    Just((0..SEATS as u32).collect::<Vec<u32>>()).prop_shuffle()
}

/// The scene traded, its funding index moved, its last mark set, its feed silent for
/// `DEAD_AFTER`, and its wind-down started.
fn build(scene: &Scene) -> Desk {
    let mut desk = Desk::new(scene.fee_bps);
    let seats: Vec<u32> = scene
        .traders
        .iter()
        .map(|plan| {
            let seat = desk.funded(plan.collateral);
            if let Some(percent) = plan.bucket_percent {
                desk.isolate(seat, plan.collateral * percent / 100);
            }
            seat
        })
        .collect();
    for deal in &scene.deals {
        if deal.buyer != deal.seller {
            let (buyer, seller) = (seats[deal.buyer], seats[deal.seller]);
            desk.trade(deal.market, buyer, seller, deal.price, deal.lots);
        }
    }
    for rest in &scene.rests {
        let (side, price) = if rest.bid {
            (Side::Bid, 900 + rest.step * 10)
        } else {
            (Side::Ask, 1_100 - rest.step * 10)
        };
        let _ = desk.place(WOUND, seats[rest.trader], limit(side, price, rest.lots));
    }
    if scene.insurance > 0 {
        desk.pay_in(INSURANCE_SEAT, scene.insurance);
    }
    if scene.fees > 0 {
        desk.pay_in(FEE_SEAT, scene.fees);
    }
    desk.w.markets[WOUND].book.funding_index = scene.funding;
    desk.w.markets[OTHER].book.funding_index = -scene.funding;
    desk.set_mark(WOUND, scene.mark);
    desk.w.now += i64::from(DEAD_AFTER);
    desk.check_money();
    let held = desk.held(WOUND);
    assert_eq!(held, 0, "longs equal shorts before the start");
    desk.start(band_price(scene.mark, scene.offset_bps))
        .unwrap();
    desk
}

/// Settles every seat of `order` in turn under `room`; what each seat's settlement did,
/// by seat.
fn settle_all(desk: &mut Desk, order: &[u32], room: Option<u64>) -> Vec<WindDownSettlement> {
    let mut done = vec![WindDownSettlement::default(); SEATS];
    for seat in order {
        done[*seat as usize] = desk.settle_under(*seat, room).unwrap();
    }
    done
}

fn totals(done: &[WindDownSettlement]) -> (u64, u64, u64) {
    done.iter()
        .fold((0, 0, 0), |(insurance, fees, uncovered), one| {
            (
                insurance + one.insurance_paid,
                fees + one.fee_seat_paid,
                uncovered + one.uncovered,
            )
        })
}

fn is_debtor(done: &WindDownSettlement) -> bool {
    done.insurance_paid + done.fee_seat_paid + done.uncovered > 0
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Over random books of cross and isolated seats: after every settlement custody
    /// equals I1' with the wound-down market's positions at the settlement price, a
    /// settlement sent again changes nothing, and once every seat is settled nothing is
    /// left on the market, longs equal shorts again and no flat seat owes more than the
    /// markets record.
    #[test]
    fn every_settlement_keeps_money_and_a_second_one_changes_nothing(
        scene in scene(),
        order in order(),
    ) {
        let mut desk = build(&scene);
        for seat in &order {
            desk.settle_under(*seat, scene.room).unwrap();
            let again = desk.settle_under(*seat, scene.room).unwrap();
            prop_assert_eq!(again, WindDownSettlement::default());
        }
        desk.assert_complete();
        for seat in 0..SEATS as u32 {
            prop_assert_eq!(desk.settle(seat).unwrap(), WindDownSettlement::default());
        }
    }

    /// Two orders of settlement over the same book: the same position closed for every
    /// seat at the same value, the same totals paid and recorded, every seat that owed
    /// nothing ending the same, the debtors together ending the same, and when nothing
    /// was recorded every seat ending the same.
    #[test]
    fn the_order_of_settlements_changes_no_result_the_rule_keeps(
        scene in scene(),
        first in order(),
        second in order(),
    ) {
        let started = build(&scene);
        let mut a = started.clone();
        let mut b = started.clone();
        let done_a = settle_all(&mut a, &first, scene.room);
        let done_b = settle_all(&mut b, &second, scene.room);

        prop_assert_eq!(totals(&done_a), totals(&done_b));
        let market = |desk: &Desk| {
            let params = &desk.w.markets[WOUND].params;
            (params.uncovered_shortfall, params.oracle_health, params.status)
        };
        prop_assert_eq!(market(&a), market(&b));

        let traders: Vec<u32> = started
            .open_seats()
            .into_iter()
            .filter(|seat| *seat as usize >= RESERVED_SEATS)
            .collect();
        let (mut debts_a, mut debts_b) = (0i128, 0i128);
        for seat in &traders {
            let at = *seat as usize;
            prop_assert_eq!(done_a[at].base, done_b[at].base);
            prop_assert_eq!(is_debtor(&done_a[at]), is_debtor(&done_b[at]));
            let received = |done: &WindDownSettlement| {
                i128::from(done.insurance_paid) + i128::from(done.fee_seat_paid)
            };
            let realized_a = a.money(*seat) - started.money(*seat) - received(&done_a[at]);
            let realized_b = b.money(*seat) - started.money(*seat) - received(&done_b[at]);
            prop_assert_eq!(realized_a, realized_b, "the close of seat {} moved", seat);
            if is_debtor(&done_a[at]) {
                debts_a += a.money(*seat);
                debts_b += b.money(*seat);
                prop_assert!(a.owing(*seat) <= 0 && b.owing(*seat) <= 0, "a debtor above zero");
            } else {
                prop_assert_eq!(a.money(*seat), b.money(*seat), "seat {} owed nothing", seat);
            }
        }
        prop_assert_eq!(debts_a, debts_b);
        for reserved in [FEE_SEAT, INSURANCE_SEAT] {
            prop_assert_eq!(a.collateral(reserved), b.collateral(reserved));
        }
        if totals(&done_a).2 == 0 {
            for seat in &traders {
                prop_assert_eq!(a.money(*seat), b.money(*seat));
            }
        }
    }
}
