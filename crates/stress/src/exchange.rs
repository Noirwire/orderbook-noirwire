//! The exchange in memory, changed only through the engine's public calls, with the loss
//! rules the program builds when group caps and the house first are open. Every call is
//! checked: a refused call must leave every byte it was given as it was, an engine error
//! that reports a broken state is a failure, and after every call custody, longs against
//! shorts, open interest, the books and the shortfall record are checked against the seats.

use crate::launch::{
    LaunchMarket, CALL_STEPS, FUNDING_BASE_MICRO_BP, FUNDING_SCALE_ATOMS,
    FUNDING_SKEW_MAX_MICRO_BP, INSURANCE, MARKETS, PLACE_STEPS, SHOW_CAP, SIZING,
};
use bytemuck::Zeroable;
use noirwire_orderbook_engine::*;
use sha2::Digest;

pub const SEATS: usize = 56;
const BOOK_SIDE: usize = 48;
const PAGE_SLOTS: u32 = 48;
const JOURNAL_ENTRIES: usize = 64;
const MAX_CANCELS: u32 = 32;

pub struct Market {
    pub spec: &'static LaunchMarket,
    pub params: MarketParams,
    pub book: BookHeader,
    bids: Vec<Order>,
    asks: Vec<Order>,
    pub feed: PriceFeed,
    pub clock: FundingClock,
    pub insurance_spent: u64,
    pub loss_capped: bool,
}

impl Market {
    fn new(id: usize, now: i64) -> Market {
        let spec = &MARKETS[id];
        let mark = spec.planning_mark;
        let mut feed = PriceFeed::zeroed();
        feed.binding = spec.binding();
        feed.price = Price {
            price: mark,
            publish_time: now,
            accepted_at: now,
        };
        feed.source = SourceRecord {
            raw_price: spec.raw_price(mark),
            publish_time: now,
            target: mark,
            observed_at: now,
            ..SourceRecord::zeroed()
        };
        Market {
            spec,
            params: spec.params(id as u8),
            book: BookHeader {
                market_id: id as u8,
                last_funding_time: now,
                ..BookHeader::zeroed()
            },
            bids: vec![Order::zeroed(); BOOK_SIDE],
            asks: vec![Order::zeroed(); BOOK_SIDE],
            feed,
            clock: FundingClock::default(),
            insurance_spent: 0,
            loss_capped: false,
        }
    }

    pub fn mark(&self) -> u64 {
        self.feed.price.price
    }

    fn risk(&self) -> MarketRisk {
        let mut risk = MarketRisk::new(&self.params, &self.feed.price, &self.book);
        risk.gap_bps = group_of(self.spec.asset_class)
            .ok()
            .and_then(|group| SIZING.gap_bps.get(group).copied())
            .unwrap_or(0);
        risk
    }

    fn step_inputs(&self) -> StepInputs {
        StepInputs::of(
            &self.params,
            &self.feed.price,
            false,
            PauseRecord::default(),
            FUNDING_BASE_MICRO_BP,
            FUNDING_SKEW_MAX_MICRO_BP,
            FUNDING_SCALE_ATOMS,
            self.spec.funding_mult_ppm(),
        )
    }

    fn live(&self, side: Side) -> &[Order] {
        let (orders, count) = match side {
            Side::Bid => (&self.bids, self.book.bid_count),
            Side::Ask => (&self.asks, self.book.ask_count),
        };
        orders.get(..count as usize).unwrap_or(orders)
    }
}

/// What the calls did, for the report.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub fills: u64,
    pub liquidations: u64,
    pub short_liquidations: u64,
    pub house_takes: u64,
    pub insurance_peak: i64,
    pub insurance_drawdown: i64,
    pub not_paid_by_insurance: u64,
    pub peak_funding_micro_bp: i64,
    pub failures: u64,
    pub first_failure: Option<String>,
}

pub struct Exchange {
    pub now: i64,
    header: LedgerHeader,
    seats: Vec<Seat>,
    keys: Vec<[u8; 32]>,
    next_key: u8,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    pub markets: Vec<Market>,
    journal: Vec<JournalEntry>,
    fills: Fills,
    custody: i128,
    before: Vec<u8>,
    house: Option<(u32, HouseSeat)>,
    pub tally: Tally,
}

impl Exchange {
    /// The launch's eleven markets at their planning marks, the fee and insurance seats
    /// open, and the insurance fund deposited.
    pub fn launch(now: i64) -> Exchange {
        let mut exchange = Exchange {
            now,
            header: LedgerHeader::zeroed(),
            seats: vec![Seat::zeroed(); SEATS],
            keys: vec![[0; 32]; SEATS],
            next_key: 1,
            rows: vec![0; SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(PAGE_SLOTS)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            markets: (0..MARKETS.len()).map(|id| Market::new(id, now)).collect(),
            journal: vec![JournalEntry::zeroed(); JOURNAL_ENTRIES],
            fills: Fills::new(),
            custody: 0,
            before: Vec::new(),
            house: None,
            tally: Tally::default(),
        };
        for reserved in [FEE_SEAT, INSURANCE_SEAT] {
            let key = exchange.fresh_key();
            exchange.keys[reserved as usize] = key;
            let mut ledger = exchange.ledger();
            open_reserved_seat(&mut ledger, reserved, &key).expect("a reserved seat opens");
        }
        let mut ledger = exchange.ledger();
        push_new_seats(&mut ledger, RESERVED_SEATS as u32, SEATS as u32)
            .expect("the seat table is listed");
        exchange.deposit(INSURANCE_SEAT, INSURANCE);
        exchange.tally.insurance_peak = exchange.insurance();
        for market in 0..exchange.markets.len() {
            exchange.settle_funding(market);
        }
        exchange
    }

    fn fresh_key(&mut self) -> [u8; 32] {
        let key = [self.next_key; 32];
        self.next_key += 1;
        key
    }

    fn ledger(&mut self) -> LedgerMut<'_> {
        LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        }
    }

    fn deposit(&mut self, seat: u32, amount: u64) {
        let mut ledger = self.ledger();
        deposit(&mut ledger, seat, Asset::Collateral, amount).expect("a deposit is taken");
        self.custody += i128::from(amount);
    }

    /// A new seat with `amount` deposited.
    pub fn open_seat(&mut self, amount: u64) -> u32 {
        let key = self.fresh_key();
        let mut ledger = self.ledger();
        let seat = take_seat(&mut ledger, &key).expect("a free seat");
        self.keys[seat as usize] = key;
        self.deposit(seat, amount);
        seat
    }

    /// Names `seat` the house, whose position the funding clocks count and which takes a
    /// bankrupt position first.
    pub fn name_house(&mut self, seat: u32) {
        let record = HouseSeat::of(seat, &self.keys[seat as usize]).expect("a house record");
        self.house = Some((seat, record));
    }

    pub fn insurance(&self) -> i64 {
        self.seats[INSURANCE_SEAT as usize].collateral
    }

    pub fn recorded_shortfall(&self) -> u64 {
        self.markets
            .iter()
            .map(|market| market.params.uncovered_shortfall)
            .sum()
    }

    pub fn mark(&self, market: usize) -> u64 {
        self.markets[market].mark()
    }

    pub fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
        for (id, market) in self.markets.iter().enumerate() {
            risks[id] = market.risk();
        }
        risks
    }

    pub fn last_fills(&self) -> &[Fill] {
        self.fills.as_slice()
    }

    /// Seat `seat` with its pool positions.
    pub fn wide(&mut self, seat: u32) -> Option<Wide> {
        let store = store_over(&mut self.rows, &mut self.pages, &mut self.undo).ok()?;
        let stored = *self.seats.get(seat as usize)?;
        Some(Wide {
            overflow: store.load(seat, &stored).ok()?,
            ..Wide::inline(stored)
        })
    }

    pub fn position(&mut self, seat: u32, market: usize) -> i64 {
        self.wide(seat).map_or(0, |wide| base_of(&wide, market))
    }

    fn fail(&mut self, reason: String) {
        self.tally.failures += 1;
        if self.tally.first_failure.is_none() {
            self.tally.first_failure = Some(format!("at {}: {reason}", self.now));
        }
    }

    /// Takes a print of `mark` from the market's source, stamped now.
    pub fn print(&mut self, market: usize, mark: u64) -> EngineResult<()> {
        let now = self.now;
        let state = &mut self.markets[market];
        let observed = Observation {
            price: state.spec.raw_price(mark),
            publish_time: now,
        };
        let before = (state.feed, state.params);
        let result = sync_source(&mut state.feed, &mut state.params, &observed, now);
        let changed = (state.feed, state.params) != before;
        if let Err(error) = result {
            self.refused(error, market, changed);
        }
        result
    }

    /// Brings the market's funding clock up to now.
    pub fn settle_funding(&mut self, market: usize) {
        let now = self.now;
        let state = &mut self.markets[market];
        let inputs = state.step_inputs();
        let result = touch_clock(&mut state.clock, &mut state.book, &inputs, now, true);
        let rate = state.clock.rate.abs();
        self.tally.peak_funding_micro_bp = self.tally.peak_funding_micro_bp.max(rate);
        if let Err(error) = result {
            self.fail(format!(
                "{error:?} settling funding on {}",
                MARKETS[market].symbol
            ));
        }
    }

    /// The admin's `resume_market`, refused while any shortfall is recorded or the
    /// market's feed is not healthy.
    pub fn resume(&mut self, market: usize) -> EngineResult<()> {
        let all: Vec<MarketParams> = self.markets.iter().map(|m| m.params).collect();
        let state = &mut self.markets[market];
        let before = state.params;
        let result = resume_market(&mut state.params, &all);
        let changed = state.params != before;
        if let Err(error) = result {
            self.refused(error, market, changed);
        }
        result
    }

    pub fn place(
        &mut self,
        market: usize,
        seat: u32,
        order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.keys[seat as usize];
        let trading = Trading::Open.on_market(&self.markets[market].params);
        let result = self.guarded(
            market,
            PLACE_STEPS,
            |ledger, view, journal, store, env, fills| {
                place_order_within(
                    ledger,
                    view,
                    journal,
                    Some(store),
                    env,
                    Trader { seat, owner: &key },
                    &order,
                    MinimumNotional::ClosingExempt,
                    trading,
                    true,
                    None,
                    fills,
                )
            },
        );
        if result.is_ok() {
            self.tally.fills += self.fills.as_slice().len() as u64;
        }
        result
    }

    pub fn place_shared(
        &mut self,
        market: usize,
        seat: u32,
        order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.keys[seat as usize];
        let trading = Trading::Open.on_market(&self.markets[market].params);
        self.guarded(
            market,
            PLACE_STEPS,
            |ledger, view, journal, store, env, fills| {
                place_shared_order(
                    ledger,
                    view,
                    journal,
                    Some(store),
                    env,
                    Trader { seat, owner: &key },
                    &order,
                    SharedLimits { show_cap: SHOW_CAP },
                    MinimumNotional::ClosingExempt,
                    trading,
                    fills,
                )
            },
        )
    }

    pub fn cancel(&mut self, market: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        let key = self.keys[seat as usize];
        self.guarded(market, PLACE_STEPS, |ledger, view, _, store, _, _| {
            cancel_order(
                ledger,
                view,
                Some(store),
                Trader { seat, owner: &key },
                order_seq,
            )
        })
    }

    pub fn cancel_all(&mut self, market: usize, seat: u32) -> EngineResult<u32> {
        let key = self.keys[seat as usize];
        self.guarded(market, PLACE_STEPS, |ledger, view, _, store, _, _| {
            cancel_all(
                ledger,
                view,
                Some(store),
                Trader { seat, owner: &key },
                MAX_CANCELS,
            )
        })
    }

    /// The program's liquidation with group caps and the house first open: the insurance
    /// seat pays up to the room of the market's group, a settling mark may act, and the
    /// house takes a bankrupt last leg before the liquidator.
    pub fn liquidate(
        &mut self,
        market: usize,
        liquidator: u32,
        target: u32,
    ) -> EngineResult<(LiquidationOutcome, LossTally)> {
        let key = self.keys[liquidator as usize];
        let short = self.position(target, market) < 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        let rules = match self.loss_rules(market) {
            Ok(rules) => rules,
            Err(error) => {
                self.fail(format!("{error:?} building the loss rules"));
                return Err(error);
            }
        };
        let result = self.guarded(
            market,
            CALL_STEPS,
            |ledger, view, journal, store, env, _| {
                liquidate_with(
                    ledger,
                    view,
                    journal,
                    Some(store),
                    env,
                    Trader {
                        seat: liquidator,
                        owner: &key,
                    },
                    &request,
                    &rules,
                )
            },
        );
        if let Ok((outcome, loss)) = &result {
            let state = &mut self.markets[market];
            state.insurance_spent += loss.insurance_spent;
            if outcome.uncovered > 0 {
                state.loss_capped = true;
            }
            let took = outcome.liquidated > 0 || loss.house_lots > 0;
            if took {
                self.tally.liquidations += 1;
            }
            if loss.house_lots > 0 {
                self.tally.house_takes += 1;
            }
            if outcome.insurance_paid + outcome.fee_seat_paid + outcome.uncovered > 0 {
                self.tally.short_liquidations += 1;
            }
            self.tally.not_paid_by_insurance += outcome.fee_seat_paid + outcome.uncovered;
        }
        result
    }

    /// `cover_shortfall_v4`: a capped record is paid by the fee seat alone.
    pub fn cover(&mut self, market: usize, seat: u32) -> EngineResult<CoverTally> {
        let room = self.markets[market].loss_capped.then_some(0);
        let result = self.guarded(market, CALL_STEPS, |ledger, view, _, store, _, _| {
            cover_shortfall_with(ledger, view.params, Some(store), seat, room)
        });
        if let Ok(cover) = &result {
            let state = &mut self.markets[market];
            state.insurance_spent += cover.insurance_spent;
            if state.params.uncovered_shortfall == 0 {
                state.loss_capped = false;
            }
            self.tally.not_paid_by_insurance = self
                .tally
                .not_paid_by_insurance
                .saturating_sub(cover.insurance_spent);
        }
        result
    }

    fn loss_rules(&self, market: usize) -> EngineResult<LossRules> {
        let spent = spent_by_group(
            self.markets
                .iter()
                .map(|state| (state.spec.asset_class, state.insurance_spent)),
        )?;
        let group = group_of(self.markets[market].spec.asset_class)?;
        Ok(LossRules {
            insurance_room: Some(group_room(&SIZING, group, self.insurance(), &spent)?),
            house: self.house.map(|(seat, _)| seat),
            settling: true,
            ..LossRules::default()
        })
    }

    fn house_lots_on(&mut self, market: usize) -> i64 {
        let Some((_, record)) = self.house else {
            return 0;
        };
        let lots = store_over(&mut self.rows, &mut self.pages, &mut self.undo)
            .and_then(|store| house_lots(&self.seats, Some(&store), record, market as u8));
        match lots {
            Ok(lots) => lots,
            Err(error) => {
                self.fail(format!("{error:?} reading the house position"));
                0
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn guarded<T>(
        &mut self,
        market: usize,
        max_steps: u32,
        call: impl FnOnce(
            &mut LedgerMut<'_>,
            &mut MarketMut<'_>,
            &mut Journal<'_>,
            &mut OverflowStore<'_>,
            &Env<'_>,
            &mut Fills,
        ) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let risks = self.risks();
        let house_before = self.house_lots_on(market);
        let mut before = core::mem::take(&mut self.before);
        before.clear();
        snapshot(&mut before, self, market);
        let result = {
            let env = Env {
                now: self.now,
                exchange_paused: false,
                quote_ok: true,
                max_steps,
                markets: &risks,
                hash: sha,
            };
            match store_over(&mut self.rows, &mut self.pages, &mut self.undo) {
                Err(error) => Err(error),
                Ok(mut store) => {
                    store.set_group_waits(GroupWaits::known(0));
                    let state = &mut self.markets[market];
                    let mut view = MarketMut {
                        params: &mut state.params,
                        book: &mut state.book,
                        bids: &mut state.bids,
                        asks: &mut state.asks,
                        price: &state.feed.price,
                    };
                    let mut ledger = LedgerMut {
                        header: &mut self.header,
                        seats: &mut self.seats,
                    };
                    let mut journal = Journal::new(&mut self.journal);
                    call(
                        &mut ledger,
                        &mut view,
                        &mut journal,
                        &mut store,
                        &env,
                        &mut self.fills,
                    )
                }
            }
        };
        if let Err(error) = &result {
            let mut after = Vec::with_capacity(before.len());
            snapshot(&mut after, self, market);
            self.refused(*error, market, after != before);
        }
        self.before = before;
        let house_after = self.house_lots_on(market);
        if house_after != house_before {
            let now = self.now;
            let state = &mut self.markets[market];
            let inputs = state.step_inputs();
            let delta = house_after - house_before;
            if let Err(error) =
                house_moved(&mut state.clock, &mut state.book, &inputs, now, true, delta)
            {
                self.fail(format!("{error:?} moving the house on the funding clock"));
            }
        }
        self.after_call();
        result
    }

    fn refused(&mut self, error: EngineError, market: usize, changed: bool) {
        let symbol = MARKETS[market].symbol;
        if reports_broken_state(error) {
            self.fail(format!("{error:?} from a call on {symbol}"));
        }
        if changed {
            self.fail(format!(
                "a refused call on {symbol} ({error:?}) changed state"
            ));
        }
    }

    fn after_call(&mut self) {
        let insurance = self.insurance();
        self.tally.insurance_peak = self.tally.insurance_peak.max(insurance);
        self.tally.insurance_drawdown = self
            .tally
            .insurance_drawdown
            .max(self.tally.insurance_peak - insurance);
        if let Err(reason) = self.check() {
            self.fail(reason);
        }
    }

    /// Checks the invariants once outside any call, as after the funding clocks settle.
    pub fn check_now(&mut self) {
        if let Err(reason) = self.check() {
            self.fail(reason);
        }
    }

    /// RULES 13.1 and 13.7 custody, 13.6 longs against shorts, open interest, the reserved
    /// seats, 13.9b the debt of flat seats against the record, and each book sorted and
    /// never crossed.
    fn check(&mut self) -> Result<(), String> {
        let store = store_over(&mut self.rows, &mut self.pages, &mut self.undo)
            .map_err(|error| format!("{error:?} reading the pool"))?;
        let count = self.markets.len();
        let mut money = 0i128;
        let mut net = vec![0i128; count];
        let mut long = vec![0i128; count];
        let mut flat_debt = 0u128;
        for (index, seat) in self.seats.iter().enumerate() {
            if !seat.is_open() {
                continue;
            }
            let wide = Wide {
                overflow: store
                    .load(index as u32, seat)
                    .map_err(|error| format!("{error:?} loading seat {index}"))?,
                ..Wide::inline(*seat)
            };
            money += i128::from(seat.collateral);
            money += wide
                .overflow
                .cash
                .iter()
                .map(|cash| i128::from(*cash))
                .sum::<i128>();
            for (market, slot) in wide.positions() {
                let state = self
                    .markets
                    .get(market)
                    .ok_or_else(|| format!("seat {index} holds market {market}"))?;
                let moved =
                    i128::from(state.book.funding_index) - i128::from(slot.funding_checkpoint);
                money += i128::from(slot.quote) - i128::from(slot.base) * moved;
                net[market] += i128::from(slot.base);
                long[market] += i128::from(slot.base.max(0));
                if index < RESERVED_SEATS && slot.base != 0 {
                    return Err(format!("reserved seat {index} holds a position"));
                }
            }
            if index < RESERVED_SEATS && seat.collateral < 0 {
                return Err(format!("reserved seat {index} holds negative collateral"));
            }
            if wide.is_flat() && seat.collateral < 0 {
                flat_debt += u128::from(seat.collateral.unsigned_abs());
            }
        }
        if money != self.custody {
            return Err(format!("custody {} against seats {money}", self.custody));
        }
        for (id, state) in self.markets.iter().enumerate() {
            let symbol = state.spec.symbol;
            if net[id] != 0 {
                return Err(format!("{symbol}: longs and shorts differ by {}", net[id]));
            }
            if long[id] != i128::from(state.book.open_interest) {
                return Err(format!(
                    "{symbol}: open interest {} against longs {}",
                    state.book.open_interest, long[id]
                ));
            }
            check_book(state)?;
        }
        let recorded = u128::from(self.recorded_shortfall());
        if flat_debt > recorded {
            return Err(format!(
                "seats with no position owe {flat_debt}, the record holds {recorded}"
            ));
        }
        Ok(())
    }
}

fn check_book(state: &Market) -> Result<(), String> {
    let symbol = state.spec.symbol;
    let bids = state.live(Side::Bid);
    let asks = state.live(Side::Ask);
    if bids.windows(2).any(|pair| pair[0].price > pair[1].price) {
        return Err(format!("{symbol}: bids out of order"));
    }
    if asks.windows(2).any(|pair| pair[0].price < pair[1].price) {
        return Err(format!("{symbol}: asks out of order"));
    }
    if let (Some(bid), Some(ask)) = (bids.last(), asks.last()) {
        if bid.price >= ask.price {
            return Err(format!("{symbol}: the book rests a crossing order"));
        }
    }
    Ok(())
}

/// An engine error that says the state is broken, not that the call was refused.
fn reports_broken_state(error: EngineError) -> bool {
    matches!(
        error,
        EngineError::InvariantBroken
            | EngineError::MathOverflow
            | EngineError::PoolCorrupt
            | EngineError::PoolStaleHandle
            | EngineError::JournalFull
    )
}

pub fn base_of(wide: &Wide, market: usize) -> i64 {
    match wide.holds_slot(market) {
        Ok(true) => wide.slot(market).map_or(0, |slot| slot.base),
        _ => 0,
    }
}

fn sha(data: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(data).into()
}

fn page(slots: u32) -> Vec<u64> {
    let bytes = Pool::byte_len(slots as usize).expect("a page size");
    let mut storage = vec![0u64; bytes.div_ceil(8)];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage)).expect("a page");
    pool.grow(slots).expect("the page holds its slots");
    pool.set_limits(u32::MAX, u32::MAX);
    storage
}

fn store_over<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
) -> EngineResult<OverflowStore<'a>> {
    let mut supplied = pages
        .iter_mut()
        .map(|page| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()));
    let pages: [Option<&mut [u8]>; HOME_PAGES] = core::array::from_fn(|_| supplied.next());
    OverflowStore::new(rows, pages, undo)
}

/// Every byte a call on `market` is given: the ledger, the pool and the market.
fn snapshot(out: &mut Vec<u8>, exchange: &Exchange, market: usize) {
    out.extend_from_slice(bytemuck::bytes_of(&exchange.header));
    out.extend_from_slice(bytemuck::cast_slice(&exchange.seats));
    out.extend_from_slice(&exchange.rows);
    for page in &exchange.pages {
        out.extend_from_slice(bytemuck::cast_slice(page));
    }
    let state = &exchange.markets[market];
    out.extend_from_slice(bytemuck::bytes_of(&state.params));
    out.extend_from_slice(bytemuck::bytes_of(&state.book));
    out.extend_from_slice(bytemuck::cast_slice(&state.bids));
    out.extend_from_slice(bytemuck::cast_slice(&state.asks));
}
