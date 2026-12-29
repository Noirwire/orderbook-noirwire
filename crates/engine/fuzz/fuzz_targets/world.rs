//! A small exchange in memory for the fuzz targets that need seats and markets: perp
//! markets with a taker fee and a funding clock that charges longs at the cap, seats
//! opened, funded and traded through the engine's own calls, and custody counted as the
//! deposits made.
#![allow(dead_code)]

use bytemuck::Zeroable;
use noirwire_orderbook_engine::*;

pub const MARK: u64 = 1_000;
const START: i64 = 1_000_000;
pub const TAKER_FEE_BPS: u16 = 10;
/// The most funding a market charges, per eight hours: its whole margin gap.
const FUNDING_CAP_BPS: u16 = 500;
/// The funding clock's interest rate, in micro-basis-points per eight hours: the cap, so
/// every step charges longs the most it may.
const FUNDING_RATE_MICRO_BP: u32 = FUNDING_CAP_BPS as u32 * 1_000_000;
/// The funding step, in seconds: short, so a few minutes of a run already charge.
const FUNDING_INTERVAL: i64 = 60;
const BOOK: usize = 16;
const JOURNAL: usize = MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES + LIQUIDATION_JOURNAL_ENTRIES;

/// The fuzzer's bytes read one at a time, zero once they run out.
pub struct Input<'a>(pub &'a [u8]);

impl Input<'_> {
    pub fn byte(&mut self) -> u8 {
        let (first, rest) = self.0.split_first().map_or((0, self.0), |(b, r)| (*b, r));
        self.0 = rest;
        first
    }

    pub fn flag(&mut self) -> bool {
        self.byte() & 1 == 1
    }

    /// A value in `low..=high`.
    pub fn within(&mut self, low: u64, high: u64) -> u64 {
        let word = u64::from(u16::from_le_bytes([self.byte(), self.byte()]));
        low + word % (high - low + 1)
    }

    /// A group's room: none, a small one or one that never binds.
    pub fn room(&mut self) -> Option<u64> {
        match self.byte() % 3 {
            0 => None,
            1 => Some(self.within(0, 3_000)),
            _ => Some(u64::MAX),
        }
    }
}

/// The markets of a staged world.
pub const USED: usize = 3;
pub const PLENTY: u64 = 1_000_000_000;

pub struct Staged {
    pub w: World,
    /// The other side of every position, funded with plenty.
    pub maker: u32,
    pub liquidator: u32,
}

/// Three markets with the penalty and insurance share the input picks, a keeper, an
/// insurance seat, and up to seven traders each with a position on every market it picks
/// and perhaps a resting bid, opened at the mark with the margin and fees it takes; then up
/// to eight hours of funding pass and the marks move.
pub fn stage(input: &mut Input) -> Staged {
    let holders = 1 + input.byte() % 7;
    let penalty = input.within(0, 190) as u16;
    let share = input.within(0, 10_000) as u16;
    let markets = (0..USED as u8).map(|id| perp(id, penalty, share)).collect();
    let mut w = World::new(usize::from(holders) + 4, markets);
    let maker = w.funded(PLENTY);
    let keeper = if input.flag() {
        PLENTY
    } else {
        input.within(0, 20_000)
    };
    let liquidator = w.funded(keeper);
    let insurance = match input.byte() % 3 {
        0 => 0,
        1 => input.within(0, 3_000),
        _ => PLENTY,
    };
    w.deposit(INSURANCE_SEAT, insurance);
    for _ in 0..holders {
        let lots: [i64; USED] = core::array::from_fn(|_| input.within(0, 40) as i64 - 20);
        let spare = input.within(0, 800);
        let notional: u64 = lots.iter().map(|lots| lots.unsigned_abs()).sum::<u64>() * MARK;
        let fees = notional * u64::from(TAKER_FEE_BPS) / 10_000 + USED as u64;
        let seat = w.funded(notional / 10 + fees + spare + 1);
        for (market, lots) in lots.iter().enumerate() {
            let size = lots.unsigned_abs();
            if *lots > 0 {
                w.trade(market, seat, maker, size);
            } else if *lots < 0 {
                w.trade(market, maker, seat, size);
            }
        }
        if input.flag() {
            let market = usize::from(input.byte()) % USED;
            let price = MARK - 10 * input.within(1, 5);
            let resting = order(Side::Bid, OrderType::Limit, price, input.within(1, 3));
            w.place(market, seat, &resting);
        }
    }
    w.pass_time(input.within(0, 8 * 3_600));
    for market in 0..USED {
        let mark = 10 * input.within(30, 200);
        w.set_mark(market, mark);
    }
    w.check_conserved();
    Staged {
        w,
        maker,
        liquidator,
    }
}

/// Stands in for SHA-256, which only the fill receipts read: a fixed function of the bytes
/// that starts with an input of up to 32 bytes, a receipt's among them, so the receipts of
/// secrets that differ in their first eight bytes differ.
pub fn digest(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (at, byte) in data.iter().enumerate() {
        out[at % 32] = out[at % 32].rotate_left(3) ^ byte;
    }
    out
}

/// A perp market of id `market_id`: ten percent initial margin, five maintenance, the
/// taker fee, funding capped at the margin gap per eight hours in steps of a minute, the
/// penalty and the insurance seat's share of it given.
pub fn perp(market_id: u8, penalty_bps: u16, insurance_share_bps: u16) -> MarketParams {
    let params = MarketParams {
        tick: 10,
        base_lot: 1,
        min_size: 1,
        taker_fee_bps: TAKER_FEE_BPS,
        funding_cap_bps: FUNDING_CAP_BPS,
        funding_interval: FUNDING_INTERVAL,
        max_price_age: 60,
        open_interest_cap: 1_000_000,
        position_cap: MAX_OPEN_INTEREST_CAP,
        band_bps: 500,
        im_bps: 1_000,
        mm_bps: 500,
        liq_penalty_bps: penalty_bps,
        max_move_bps: 300,
        min_publish_gap: 1,
        max_open_orders: MAX_OPEN_ORDERS as u16,
        liq_insurance_share_bps: insurance_share_bps,
        kind: KIND_PERP,
        market_id,
        ..MarketParams::zeroed()
    };
    let valid = params.check_next_layout().is_ok();
    assert!(valid, "the fuzz market is valid");
    params
}

#[derive(Clone)]
pub struct Market {
    pub params: MarketParams,
    pub book: BookHeader,
    pub bids: Vec<Order>,
    pub asks: Vec<Order>,
    pub price: Price,
    pub clock: FundingClock,
}

impl Market {
    /// Brings the funding clock up to `now` under the mark in force, as a change of an
    /// input of a step must first: every step that ended is written into the book's index.
    fn settle_funding(&mut self, now: i64) {
        let inputs = StepInputs::of(
            &self.params,
            &self.price,
            false,
            PauseRecord::default(),
            FUNDING_RATE_MICRO_BP,
            0,
            1,
            1_000_000,
        );
        touch_clock(&mut self.clock, &mut self.book, &inputs, now, true).unwrap();
    }

    pub fn view(&mut self) -> MarketMut<'_> {
        MarketMut {
            params: &mut self.params,
            book: &mut self.book,
            bids: &mut self.bids,
            asks: &mut self.asks,
            price: &self.price,
        }
    }
}

/// The sidecar rows, the pool pages and the undo scratch, which hold isolated buckets and
/// overflow positions.
#[derive(Clone)]
pub struct Sidecar {
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
}

impl Sidecar {
    pub fn new(seats: usize) -> Sidecar {
        let page = || {
            let mut words = vec![0u64; Pool::byte_len(64).unwrap() / 8];
            let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
            pool.grow(64).unwrap();
            pool.set_limits(u32::MAX, u32::MAX);
            words
        };
        Sidecar {
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page()).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
        }
    }

    pub fn store(&mut self) -> OverflowStore<'_> {
        let mut supplied = self
            .pages
            .iter_mut()
            .map(|page| Some(bytemuck::cast_slice_mut::<u64, u8>(page)));
        let pages = core::array::from_fn(|_| supplied.next().flatten());
        let mut store = OverflowStore::new(&mut self.rows, pages, &mut self.undo).unwrap();
        store.set_group_waits(GroupWaits::known(0));
        store
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = self.rows.clone();
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes
    }
}

#[derive(Clone)]
pub struct World {
    pub header: LedgerHeader,
    pub seats: Vec<Seat>,
    pub keys: Vec<[u8; 32]>,
    pub markets: Vec<Market>,
    pub journal: Vec<JournalEntry>,
    pub fills: Fills,
    pub now: i64,
    /// Collateral paid in, less collateral paid out.
    pub deposited: i128,
    /// When set, every call is given the pool and the sidecar.
    pub sidecar: Option<Sidecar>,
}

impl World {
    pub fn new(seats: usize, markets: Vec<MarketParams>) -> World {
        let mut world = World {
            header: LedgerHeader::zeroed(),
            seats: vec![Seat::zeroed(); seats],
            keys: vec![[0; 32]; seats],
            markets: Vec::new(),
            journal: vec![JournalEntry::zeroed(); JOURNAL],
            fills: Fills::new(),
            now: START,
            deposited: 0,
            sidecar: None,
        };
        for params in markets {
            let mut clock = FundingClock::default();
            start_clock(&mut clock, params.funding_interval, START).unwrap();
            world.markets.push(Market {
                params,
                book: BookHeader {
                    market_id: params.market_id,
                    last_funding_time: START,
                    ..BookHeader::zeroed()
                },
                bids: vec![Order::zeroed(); BOOK],
                asks: vec![Order::zeroed(); BOOK],
                price: Price {
                    price: MARK,
                    publish_time: START,
                    accepted_at: START,
                },
                clock,
            });
        }
        for reserved in [FEE_SEAT, INSURANCE_SEAT] {
            let key = world.key_for(reserved);
            open_reserved_seat(&mut world.ledger(), reserved, &key).unwrap();
        }
        let capacity = seats as u32;
        push_new_seats(&mut world.ledger(), RESERVED_SEATS as u32, capacity).unwrap();
        world
    }

    fn key_for(&mut self, seat: u32) -> [u8; 32] {
        let key = [seat as u8 + 1; 32];
        self.keys[seat as usize] = key;
        key
    }

    pub fn ledger(&mut self) -> LedgerMut<'_> {
        LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        }
    }

    /// A new trader seat holding `collateral`.
    pub fn funded(&mut self, collateral: u64) -> u32 {
        let free = self.header.free_head - 1;
        let key = self.key_for(free);
        let seat = take_seat(&mut self.ledger(), &key).unwrap();
        assert_eq!(seat, free);
        self.deposit(seat, collateral);
        seat
    }

    pub fn deposit(&mut self, seat: u32, amount: u64) {
        if amount > 0 {
            deposit(&mut self.ledger(), seat, Asset::Collateral, amount).unwrap();
            self.deposited += i128::from(amount);
        }
    }

    pub fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKETS];
        for market in &self.markets {
            risks[usize::from(market.params.market_id)] =
                MarketRisk::new(&market.params, &market.price, &market.book);
        }
        risks
    }

    pub fn env<'a>(&self, risks: &'a [MarketRisk]) -> Env<'a> {
        Env {
            now: self.now,
            exchange_paused: false,
            quote_ok: true,
            max_steps: 8,
            markets: risks,
            hash: digest,
        }
    }

    pub fn place(&mut self, market: usize, seat: u32, order: &NewOrder) -> Option<u64> {
        let risks = self.risks();
        let env = self.env(&risks);
        let key = self.keys[seat as usize];
        let mut view = self.markets[market].view();
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut journal = Journal::new(&mut self.journal);
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader { seat, owner: &key };
        place_order_under(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &env,
            trader,
            order,
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            &mut self.fills,
        )
        .ok()
        .map(|outcome| outcome.filled)
    }

    /// `buyer` takes up to `size` lots from `seller` at the mark; whatever is not filled
    /// is cancelled. Returns the lots filled.
    pub fn trade(&mut self, market: usize, buyer: u32, seller: u32, size: u64) -> u64 {
        let price = self.markets[market].price.price;
        let ask = order(Side::Ask, OrderType::Limit, price, size);
        let bid = order(Side::Bid, OrderType::ImmediateOrCancel, price, size);
        self.place(market, seller, &ask);
        let filled = self.place(market, buyer, &bid).unwrap_or(0);
        let key = self.keys[seller as usize];
        let mut view = self.markets[market].view();
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader {
            seat: seller,
            owner: &key,
        };
        cancel_all(&mut ledger, &mut view, store.as_mut(), trader, u32::MAX).unwrap();
        filled
    }

    /// `liquidator` takes over all it may of `target` on `market` under `rules`, its worst
    /// price the mark, which accepts a long target and a short one alike.
    pub fn liquidate(
        &mut self,
        market: usize,
        liquidator: u32,
        target: u32,
        rules: &LossRules,
    ) -> EngineResult<(LiquidationOutcome, LossTally)> {
        let risks = self.risks();
        let env = self.env(&risks);
        let key = self.keys[liquidator as usize];
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: self.markets[market].price.price,
        };
        let mut view = self.markets[market].view();
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut journal = Journal::new(&mut self.journal);
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader {
            seat: liquidator,
            owner: &key,
        };
        liquidate_with(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &env,
            trader,
            &request,
            rules,
        )
    }

    /// Moves the mark of `market`, stamped now, as a feed that passed every check would,
    /// once the funding steps that ended under the old mark are written.
    pub fn set_mark(&mut self, market: usize, price: u64) {
        self.markets[market].settle_funding(self.now);
        self.markets[market].price = Price {
            price,
            publish_time: self.now,
            accepted_at: self.now,
        };
    }

    /// Lets `seconds` pass, every mark published again at least once a price age so each
    /// funding step that ends in the time charges.
    pub fn pass_time(&mut self, seconds: u64) {
        let end = self.now + seconds as i64;
        while self.now < end {
            let age = self.markets.iter().map(|m| m.params.max_price_age).min();
            self.now = (self.now + age.unwrap_or(1).max(1)).min(end);
            for market in 0..self.markets.len() {
                let price = self.markets[market].price.price;
                self.set_mark(market, price);
            }
        }
    }

    pub fn insurance(&self) -> i128 {
        i128::from(self.seats[INSURANCE_SEAT as usize].collateral)
    }

    /// The insurance seat counted `spent` paid and its collateral fell from `before`: the
    /// count may not pass the room, and the fall may not pass the count.
    pub fn check_room(&self, before: i128, spent: u64, room: Option<u64>) {
        let fell = before - self.insurance();
        let counted = fell <= i128::from(spent);
        assert!(counted, "the insurance seat paid {fell}, counted {spent}");
        if let Some(room) = room {
            assert!(spent <= room, "the insurance seat spent {spent} of {room}");
        }
    }

    /// The seat with its pool positions and buckets, read through the sidecar when the
    /// world has one.
    pub fn wide(&self, seat: u32) -> Wide {
        let stored = self.seats[seat as usize];
        match &self.sidecar {
            None => Wide::inline(stored),
            Some(sidecar) => {
                let mut copy = sidecar.clone();
                let overflow = copy.store().load(seat, &stored).unwrap();
                Wide {
                    overflow,
                    ..Wide::inline(stored)
                }
            }
        }
    }

    pub fn equity(&self, seat: u32) -> i128 {
        self.wide(seat).equity(&self.risks()).unwrap()
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = bytemuck::bytes_of(&self.header).to_vec();
        bytes.extend_from_slice(bytemuck::cast_slice(&self.seats));
        for market in &self.markets {
            bytes.extend_from_slice(bytemuck::bytes_of(&market.params));
            bytes.extend_from_slice(bytemuck::bytes_of(&market.book));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.bids));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.asks));
        }
        if let Some(sidecar) = &self.sidecar {
            bytes.extend_from_slice(&sidecar.bytes());
        }
        bytes
    }

    /// RULES 13.1 and 13.6: the money held across every open seat, collateral, bucket cash
    /// and settled position quote, is exactly what was deposited; every market is as long
    /// as it is short; and what flat seats and buckets owe is recorded as shortfall.
    pub fn check_conserved(&self) {
        let mut held = 0i128;
        let mut owed = 0u128;
        let mut net = vec![(0i128, 0i128); self.markets.len()];
        for (at, seat) in self.seats.iter().enumerate() {
            if !seat.is_open() {
                continue;
            }
            let wide = self.wide(at as u32);
            held += i128::from(seat.collateral);
            for cash in wide.overflow.cash {
                held += i128::from(cash);
                owed += u128::from(cash.min(0).unsigned_abs());
            }
            let mut flat = true;
            for (market, slot) in wide.positions() {
                let index = self.markets[market].book.funding_index;
                let unpaid = i128::from(slot.base)
                    * (i128::from(index) - i128::from(slot.funding_checkpoint));
                held += i128::from(slot.quote) - unpaid;
                net[market].0 += i128::from(slot.base);
                net[market].1 += i128::from(slot.base.max(0));
                flat &= slot.base == 0;
            }
            if flat {
                owed += u128::from(seat.collateral.min(0).unsigned_abs());
            }
        }
        assert_eq!(held, self.deposited, "money appeared or vanished");
        for (market, (sum, long)) in self.markets.iter().zip(net) {
            assert_eq!(sum, 0, "a market is not as long as it is short");
            assert_eq!(long, i128::from(market.book.open_interest), "open interest");
        }
        let recorded: u128 = self
            .markets
            .iter()
            .map(|market| u128::from(market.params.uncovered_shortfall))
            .sum();
        assert!(owed <= recorded, "seats owe {owed}, recorded {recorded}");
    }
}

pub fn order(side: Side, order_type: OrderType, price: u64, size: u64) -> NewOrder {
    NewOrder {
        side,
        order_type,
        price,
        size,
        secret: [7; 16],
        reduce_only: false,
        expiry: 0,
    }
}
