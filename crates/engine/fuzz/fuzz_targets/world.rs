//! A small exchange in memory for the fuzz targets that need seats and markets: perp
//! markets with a taker fee and a funding clock that charges longs at the cap, seats
//! opened, funded and traded through the engine's own calls, and custody counted as the
//! deposits made.
//!
//! Every call the world makes is checked for what it moved, not only for the totals: a
//! fill pays exactly its taker fee, split between the fee seat and the insurance seat
//! (`check_fees`); a funding clock writes exactly the steps that ended, each at the capped
//! rate, longs paying (`Market::settle_funding`); and each call debits and credits only the
//! money classes its row of the table allows (`Call::allowed`), seat by seat, with money
//! in equal to money out plus what was deposited.
#![allow(dead_code)]

use bytemuck::Zeroable;
use noirwire_orderbook_engine::*;

pub const MARK: u64 = 1_000;
const START: i64 = 1_000_000;
pub const TAKER_FEE_BPS: u16 = 10;
/// The most funding a market charges, per eight hours: its whole margin gap.
const FUNDING_CAP_BPS: u16 = 500;
/// The funding clock's base rate, in micro-basis-points per eight hours: twice the cap, so
/// the cap binds and every step charges longs the most it may.
const FUNDING_RATE_MICRO_BP: u32 = 2 * FUNDING_CAP_BPS as u32 * 1_000_000;
/// The funding step, in seconds: short, so a few minutes of a run already charge.
const FUNDING_INTERVAL: i64 = 60;
const BOOK: usize = 16;
const JOURNAL: usize = MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES + LIQUIDATION_JOURNAL_ENTRIES;
/// Micro-basis-points in one basis point.
const MICRO: i64 = 1_000_000;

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
    /// The wind-down record: a zero price while the market is not wound down.
    pub wind_down: WindDown,
}

impl Market {
    /// Brings the funding clock up to `now` under the mark in force, as a change of an
    /// input of a step must first: every step that ended is written into the book's index.
    /// The index with its carry moves by exactly what `steps_due` works out for the steps
    /// that ended, and the clock keeps the rate the last of them charged.
    pub fn settle_funding(&mut self, now: i64) {
        let before = self.clock;
        let index = self.book.funding_index;
        let carry = self.book.funding_carry;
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
        let (units, rate) = self.steps_due(&before, now);
        let moved = (i128::from(self.book.funding_index) - i128::from(index)) * FUNDING_CARRY_SCALE
            + i128::from(self.book.funding_carry)
            - i128::from(carry);
        assert!(
            moved == units,
            "funding moved the index by {moved} units, its steps charge {units}"
        );
        if let Some(rate) = rate {
            assert!(
                self.clock.rate == rate,
                "a step charged {} a lot, not {rate}",
                self.clock.rate
            );
        }
    }

    /// What the steps that end by `now` charge a long lot from `clock`, in units of
    /// 1/`FUNDING_CARRY_SCALE` of an atom, and the rate the last of them charged; no rate
    /// when none ended. The world's users hold no net position against a house, so every
    /// step charges the base rate held to the market's cap, longs paying: on the mark, for
    /// the seconds of the step that counted, over the eight hours the rate is quoted for,
    /// rounded toward zero. A second counts while the market is not paused; a step whose
    /// end the mark is older than its price age at, or before it, or whose market is not
    /// healthy, charges nothing.
    fn steps_due(&self, clock: &FundingClock, now: i64) -> (i128, Option<i64>) {
        if now <= clock.touch || now < clock.due {
            return (0, None);
        }
        let open = self.params.status != STATUS_PAUSED;
        let interval = self.params.funding_interval;
        let cap = i64::from(self.params.funding_cap_bps) * MICRO;
        let rate = i64::from(FUNDING_RATE_MICRO_BP).min(cap);
        let mark = self.price.price;
        let usable = |end: i64| {
            let age = end - self.price.publish_time;
            mark > 0
                && self.params.oracle_health == ORACLE_HEALTHY
                && (0..=self.params.max_price_age).contains(&age)
        };
        let charge = |seconds: i64| {
            i128::from(mark) * i128::from(rate) * FUNDING_CARRY_SCALE * i128::from(seconds)
                / STEP_DENOMINATOR
        };
        let counted =
            i64::from(clock.open_seconds) + if open { clock.due - clock.touch } else { 0 };
        let first = usable(clock.due) && counted > 0;
        let mut units = if first { charge(counted) } else { 0 };
        let mut last = if first { rate } else { 0 };
        let rest = (now - clock.due) / interval;
        for step in 1..=rest {
            let charges = open && usable(clock.due + step * interval);
            if charges {
                units += charge(interval);
            }
            last = if charges { rate } else { 0 };
        }
        (units, Some(last))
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

/// A money class: where a call may take money from or put it. A seat's money is its
/// collateral, the cash of its buckets and its positions' quote less the funding they owe,
/// each position on a wound-down market also at the settlement price (`World::money_of`).
/// A seat falls in the first class that names it, in the order below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The seat that makes the call: the depositor, the taker, the liquidator, the seat
    /// settled on a wound-down market.
    Actor,
    FeeSeat,
    Insurance,
    /// The seat a liquidation takes over.
    Target,
    /// The house seat a liquidation's rules name.
    House,
    /// The other seats the call's fills name: the makers of an order, every seat a fired
    /// order filled.
    Counterparty,
    /// Every other open seat.
    Bystander,
    /// The markets' recorded shortfall: owed to the seats, not held.
    Shortfall,
}

const CLASSES: usize = 8;

/// How a call may move one class: not at all, up only (credited), down only (debited), or
/// either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum May {
    Nothing,
    Rise,
    Fall,
    Either,
}

impl May {
    fn admits(self, moved: i128) -> bool {
        match self {
            May::Nothing => moved == 0,
            May::Rise => moved >= 0,
            May::Fall => moved <= 0,
            May::Either => true,
        }
    }
}

/// The calls the world makes, each with the classes it may debit and credit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// A call the engine refused.
    Refused,
    Deposit,
    /// An order, its fills against makers.
    Place,
    /// The orders an exit pass fired, their fills against makers.
    Fire,
    /// A cancel of resting orders.
    Cancel,
    /// A margin mode change or a move between a seat's collateral and its bucket.
    MoveIsolated,
    /// Time passing and a mark published: the funding steps that ended.
    Funding,
    Liquidate,
    /// The start of a market's wind-down, which values its positions at the price.
    WindDownStart,
    /// The settlement of one seat on a wound-down market.
    WindDownSettle,
}

impl Call {
    /// The debit and credit table, one entry for each class in the order of `Class`:
    /// actor, fee seat, insurance, target, house, counterparty, bystander, shortfall.
    ///
    /// A deposit credits its seat alone. An order or a fired order moves money between the
    /// seats its fills name and credits the fee seat and the insurance seat their fees. A
    /// cancel, a margin move and a refusal move nothing. Funding moves money between the
    /// seats that hold positions, never the reserved seats. A liquidation moves the money
    /// of its liquidator, target and house, the insurance seat either way (its share of
    /// the penalty in, a debt it covers out), takes the fee seat's money only toward a debt
    /// and only raises the record. A wind-down start values every position on the market
    /// at the price. A settlement only raises its seat, by what the insurance seat and the
    /// fee seat paid toward its debt, and only raises the record. No call touches a
    /// bystander but funding and a start.
    pub const fn allowed(self) -> [May; CLASSES] {
        use May::*;
        match self {
            Call::Refused | Call::Cancel | Call::MoveIsolated => [Nothing; CLASSES],
            Call::Deposit => [
                Rise, Nothing, Nothing, Nothing, Nothing, Nothing, Nothing, Nothing,
            ],
            Call::Place | Call::Fire => [
                Either, Rise, Rise, Nothing, Nothing, Either, Nothing, Nothing,
            ],
            Call::Funding | Call::WindDownStart => [
                Nothing, Nothing, Nothing, Nothing, Nothing, Nothing, Either, Nothing,
            ],
            Call::Liquidate => [Either, Fall, Either, Either, Either, Nothing, Nothing, Rise],
            Call::WindDownSettle => [Rise, Fall, Fall, Nothing, Nothing, Nothing, Nothing, Rise],
        }
    }
}

/// The seats a call names.
#[derive(Clone, Debug, Default)]
pub struct Roles {
    pub actor: Option<u32>,
    pub target: Option<u32>,
    pub house: Option<u32>,
    pub counterparties: Vec<u32>,
}

impl Roles {
    pub fn of(actor: u32) -> Roles {
        Roles {
            actor: Some(actor),
            ..Roles::default()
        }
    }

    /// `actor`'s call with `fills`: every other seat a fill names is a counterparty.
    pub fn filled(actor: Option<u32>, fills: &[Fill]) -> Roles {
        let counterparties = fills
            .iter()
            .flat_map(|fill| [fill.maker_seat, fill.taker_seat])
            .collect();
        Roles {
            actor,
            counterparties,
            ..Roles::default()
        }
    }

    fn class(&self, seat: u32) -> Class {
        if self.actor == Some(seat) {
            Class::Actor
        } else if seat == FEE_SEAT {
            Class::FeeSeat
        } else if seat == INSURANCE_SEAT {
            Class::Insurance
        } else if self.target == Some(seat) {
            Class::Target
        } else if self.house == Some(seat) {
            Class::House
        } else if self.counterparties.contains(&seat) {
            Class::Counterparty
        } else {
            Class::Bystander
        }
    }
}

/// Every seat's money (zero for a seat that is not open), the markets' recorded shortfall
/// and the money paid in, as a call finds them.
#[derive(Clone, Debug)]
pub struct Footprint {
    money: Vec<i128>,
    shortfall: i128,
    deposited: i128,
}

impl Footprint {
    /// The money of `seat` as the footprint found it.
    pub fn of(&self, seat: u32) -> i128 {
        self.money.get(seat as usize).copied().unwrap_or(0)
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
                wind_down: WindDown::default(),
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
            let before = self.footprint();
            deposit(&mut self.ledger(), seat, Asset::Collateral, amount).unwrap();
            self.deposited += i128::from(amount);
            self.check_footprint(Call::Deposit, &Roles::of(seat), &before);
        }
    }

    /// Every market's risk, a wound-down one at its settlement price.
    pub fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKETS];
        for market in &self.markets {
            let live = MarketRisk::new(&market.params, &market.price, &market.book);
            risks[usize::from(market.params.market_id)] = match market.wind_down.price {
                0 => live,
                price => MarketRisk {
                    mark: price,
                    wound_down: true,
                    ..live
                },
            };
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

    /// The collateral of the fee seat and of the insurance seat, before a call whose fees
    /// `check_fees` then counts.
    pub fn reserved(&self) -> [i64; 2] {
        [FEE_SEAT, INSURANCE_SEAT].map(|seat| self.seats[seat as usize].collateral)
    }

    /// RULES 5: `fills`, made on a market of `params`, paid the fee seat and the insurance
    /// seat, whose collateral was `reserved` before, exactly the taker fee of each fill,
    /// rounded up, the insurance seat its share rounded down and the fee seat the rest; and
    /// the call's outcomes count `fee_paid`, every fee in full.
    pub fn check_fees(
        &self,
        params: &MarketParams,
        fills: &[Fill],
        fee_paid: u64,
        reserved: [i64; 2],
    ) {
        let (mut fees, mut shares) = (0u128, 0u128);
        for fill in fills {
            let notional = u128::from(fill.price) * u128::from(fill.size);
            let fee = (notional * u128::from(params.taker_fee_bps)).div_ceil(10_000);
            fees += fee;
            shares += fee * u128::from(params.fee_insurance_share_bps) / 10_000;
        }
        let [fee_seat, insurance] = self.reserved();
        let to_fee_seat = i128::from(fee_seat) - i128::from(reserved[0]);
        let to_insurance = i128::from(insurance) - i128::from(reserved[1]);
        assert!(
            to_fee_seat == (fees - shares) as i128,
            "the fee seat took {to_fee_seat} of fees {fees}, insurance share {shares}"
        );
        assert!(
            to_insurance == shares as i128,
            "the insurance seat took {to_insurance} of fees {fees}, its share {shares}"
        );
        assert!(
            u128::from(fee_paid) == fees,
            "the outcomes count {fee_paid} of fees {fees}"
        );
    }

    pub fn place(&mut self, market: usize, seat: u32, order: &NewOrder) -> Option<u64> {
        let (before, reserved) = (self.footprint(), self.reserved());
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
        let placed = place_order_under(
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
        );
        let fills = self.fills.as_slice().to_vec();
        match placed {
            Ok(outcome) => {
                let params = self.markets[market].params;
                self.check_fees(&params, &fills, outcome.fee_paid, reserved);
                self.check_footprint(Call::Place, &Roles::filled(Some(seat), &fills), &before);
                Some(outcome.filled)
            }
            Err(_) => {
                self.check_footprint(Call::Refused, &Roles::default(), &before);
                None
            }
        }
    }

    /// `buyer` takes up to `size` lots from `seller` at the mark; whatever is not filled
    /// is cancelled. Returns the lots filled.
    pub fn trade(&mut self, market: usize, buyer: u32, seller: u32, size: u64) -> u64 {
        let price = self.markets[market].price.price;
        let ask = order(Side::Ask, OrderType::Limit, price, size);
        let bid = order(Side::Bid, OrderType::ImmediateOrCancel, price, size);
        self.place(market, seller, &ask);
        let filled = self.place(market, buyer, &bid).unwrap_or(0);
        self.cancel_all(market, seller);
        filled
    }

    /// Cancels every resting order of `seat` on `market`; returns how many.
    pub fn cancel_all(&mut self, market: usize, seat: u32) -> u32 {
        let before = self.footprint();
        let key = self.keys[seat as usize];
        let mut view = self.markets[market].view();
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader { seat, owner: &key };
        let cancelled =
            cancel_all(&mut ledger, &mut view, store.as_mut(), trader, u32::MAX).unwrap();
        self.check_footprint(Call::Cancel, &Roles::of(seat), &before);
        cancelled
    }

    /// `seat` holds `market` in isolated margin, or in cross margin again.
    pub fn set_margin_mode(
        &mut self,
        seat: u32,
        market: usize,
        isolated: bool,
    ) -> EngineResult<()> {
        let before = self.footprint();
        let key = self.keys[seat as usize];
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader { seat, owner: &key };
        let set = set_margin_mode(&mut ledger, store.as_mut(), trader, market as u8, isolated);
        self.check_footprint(Call::MoveIsolated, &Roles::of(seat), &before);
        set
    }

    /// `seat` moves `amount` of its collateral into its bucket on `market`, or out of it
    /// when negative.
    pub fn move_isolated(&mut self, seat: u32, market: usize, amount: i64) -> EngineResult<i64> {
        let before = self.footprint();
        let risks = self.risks();
        let env = self.env(&risks);
        let key = self.keys[seat as usize];
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let trader = Trader { seat, owner: &key };
        let moved = move_isolated(
            &mut ledger,
            store.as_mut(),
            &env,
            trader,
            market as u8,
            amount,
            true,
        );
        self.check_footprint(Call::MoveIsolated, &Roles::of(seat), &before);
        moved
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
        let before = self.footprint();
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
        let liquidated = liquidate_with(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &env,
            trader,
            &request,
            rules,
        );
        let roles = Roles {
            target: Some(target),
            house: rules.house,
            ..Roles::of(liquidator)
        };
        match liquidated {
            Ok(_) => self.check_footprint(Call::Liquidate, &roles, &before),
            Err(_) => self.check_footprint(Call::Refused, &roles, &before),
        }
        liquidated
    }

    /// Moves the mark of `market`, stamped now, as a feed that passed every check would,
    /// once the funding steps that ended under the old mark are written.
    pub fn set_mark(&mut self, market: usize, price: u64) {
        let before = self.footprint();
        self.publish(market, price);
        self.check_footprint(Call::Funding, &Roles::default(), &before);
    }

    fn publish(&mut self, market: usize, price: u64) {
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
        self.pass_time_with(seconds, None);
    }

    /// Lets `seconds` pass as `pass_time` does, but the feed of market `silent`, if any,
    /// and of every wound-down market publishes nothing: their clocks are only brought up
    /// to the same times.
    pub fn pass_time_with(&mut self, seconds: u64, silent: Option<usize>) {
        let before = self.footprint();
        let end = self.now + seconds as i64;
        while self.now < end {
            let age = self.markets.iter().map(|m| m.params.max_price_age).min();
            self.now = (self.now + age.unwrap_or(1).max(1)).min(end);
            for market in 0..self.markets.len() {
                let wound = self.markets[market].wind_down.price != 0;
                if wound || Some(market) == silent {
                    self.markets[market].settle_funding(self.now);
                } else {
                    let price = self.markets[market].price.price;
                    self.publish(market, price);
                }
            }
        }
        self.check_footprint(Call::Funding, &Roles::default(), &before);
    }

    /// Starts the wind-down of `market` at `price` for `starter`, the funding clock
    /// settled first as the caller must. A refused start changes nothing; a start moves
    /// money only as its row allows.
    pub fn start_wind_down(
        &mut self,
        market: usize,
        feed: &DeadFeed,
        price: u64,
        starter: Starter,
    ) -> EngineResult<()> {
        self.markets[market].settle_funding(self.now);
        let (bytes, before) = (self.bytes(), self.footprint());
        let held = &mut self.markets[market];
        let mut view = MarketMut {
            params: &mut held.params,
            book: &mut held.book,
            bids: &mut held.bids,
            asks: &mut held.asks,
            price: &held.price,
        };
        let started = start_wind_down(&mut view, &mut held.wind_down, feed, price, starter);
        match started {
            Ok(()) => self.check_footprint(Call::WindDownStart, &Roles::default(), &before),
            Err(_) => assert!(bytes == self.bytes(), "a refused start changed state"),
        }
        started
    }

    /// Settles `seat` on the wound-down `market` under `room`. A refusal, of the call or
    /// of the seat, and a settlement of nothing change nothing; a settlement moves money
    /// only as its row allows.
    pub fn settle_wound_down(
        &mut self,
        market: usize,
        seat: u32,
        room: Option<u64>,
    ) -> EngineResult<Result<WindDownSettlement, EngineError>> {
        let (bytes, before) = (self.bytes(), self.footprint());
        let held = &mut self.markets[market];
        let mut view = MarketMut {
            params: &mut held.params,
            book: &mut held.book,
            bids: &mut held.bids,
            asks: &mut held.asks,
            price: &held.price,
        };
        let mut ledger = LedgerMut {
            header: &mut self.header,
            seats: &mut self.seats,
        };
        let mut journal = Journal::new(&mut self.journal);
        let mut store = self.sidecar.as_mut().map(Sidecar::store);
        let settled = settle_wound_down(
            &mut ledger,
            &mut view,
            &mut journal,
            store.as_mut(),
            &mut held.wind_down,
            seat,
            room,
        );
        match settled {
            Ok(Ok(done)) if done != WindDownSettlement::default() => {
                self.check_footprint(Call::WindDownSettle, &Roles::of(seat), &before)
            }
            _ => assert!(
                bytes == self.bytes(),
                "a settlement that did nothing changed state"
            ),
        }
        settled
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

    /// Every seat as `wide` reads it, through one copy of the sidecar; none for a seat
    /// that is not open.
    pub fn wides(&self) -> Vec<Option<Wide>> {
        let mut sidecar = self.sidecar.clone();
        self.wides_through(sidecar.as_mut())
    }

    /// Every seat as `wide` reads it, through `sidecar`, which only loading reads.
    fn wides_through(&self, sidecar: Option<&mut Sidecar>) -> Vec<Option<Wide>> {
        let store = sidecar.map(Sidecar::store);
        let seats = self.seats.iter().enumerate();
        seats
            .map(|(at, stored)| {
                stored.is_open().then(|| match &store {
                    None => Wide::inline(*stored),
                    Some(store) => Wide {
                        overflow: store.load(at as u32, stored).unwrap(),
                        ..Wide::inline(*stored)
                    },
                })
            })
            .collect()
    }

    pub fn equity(&self, seat: u32) -> i128 {
        self.wide(seat).equity(&self.risks()).unwrap()
    }

    /// RULES 13.1: the seat's money: collateral, the cash of every bucket, and every
    /// position's quote less the funding it owes at its market's index, a position on a
    /// wound-down market also at the settlement price.
    pub fn money_of(&self, wide: &Wide) -> i128 {
        let cash: i128 = wide
            .overflow
            .cash
            .iter()
            .map(|cash| i128::from(*cash))
            .sum();
        let positions: i128 = wide
            .positions()
            .map(|(market, slot)| {
                let market = &self.markets[market];
                let base = i128::from(slot.base);
                let owed =
                    i128::from(market.book.funding_index) - i128::from(slot.funding_checkpoint);
                i128::from(slot.quote) - base * owed + base * i128::from(market.wind_down.price)
            })
            .sum();
        i128::from(wide.seat.collateral) + cash + positions
    }

    /// What every seat holds and the record, read through the world's own sidecar, which
    /// is held aside for the reading, never copied, so a footprint costs no allocation of
    /// the pool pages.
    pub fn footprint(&mut self) -> Footprint {
        let mut sidecar = self.sidecar.take();
        let wides = self.wides_through(sidecar.as_mut());
        self.sidecar = sidecar;
        let money = wides
            .iter()
            .map(|wide| wide.as_ref().map_or(0, |wide| self.money_of(wide)))
            .collect();
        let shortfall = self
            .markets
            .iter()
            .map(|market| i128::from(market.params.uncovered_shortfall))
            .sum();
        Footprint {
            money,
            shortfall,
            deposited: self.deposited,
        }
    }

    /// The call moved every seat's money, and the record, only as `call`'s row allows for
    /// the class `roles` puts it in, and what the seats hold changed by exactly what was
    /// deposited since `before`.
    pub fn check_footprint(&mut self, call: Call, roles: &Roles, before: &Footprint) {
        let after = self.footprint();
        let allowed = call.allowed();
        for (at, (was, now)) in before.money.iter().zip(&after.money).enumerate() {
            let class = roles.class(at as u32);
            let moved = now - was;
            assert!(
                allowed[class as usize].admits(moved),
                "{call:?} moved seat {at}, its {class:?}, by {moved}"
            );
        }
        let recorded = after.shortfall - before.shortfall;
        assert!(
            allowed[Class::Shortfall as usize].admits(recorded),
            "{call:?} moved the recorded shortfall by {recorded}"
        );
        let held: i128 = after.money.iter().sum::<i128>() - before.money.iter().sum::<i128>();
        let paid_in = after.deposited - before.deposited;
        assert!(
            held == paid_in,
            "{call:?} moved {held} with {paid_in} paid in"
        );
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = bytemuck::bytes_of(&self.header).to_vec();
        bytes.extend_from_slice(bytemuck::cast_slice(&self.seats));
        for market in &self.markets {
            bytes.extend_from_slice(bytemuck::bytes_of(&market.params));
            bytes.extend_from_slice(bytemuck::bytes_of(&market.book));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.bids));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.asks));
            bytes.extend_from_slice(bytemuck::bytes_of(&market.wind_down));
        }
        if let Some(sidecar) = &self.sidecar {
            bytes.extend_from_slice(&sidecar.bytes());
        }
        bytes
    }

    /// RULES 13.1 and 13.6: the money held across every open seat (`money_of`) is exactly
    /// what was deposited; every market's open interest is the sum of its longs, and its
    /// shorts are as many, or on a wound-down market the short lots it has not settled;
    /// and what flat seats and buckets owe is recorded as shortfall.
    pub fn check_conserved(&self) {
        let mut held = 0i128;
        let mut owed = 0u128;
        let mut sides = vec![(0u128, 0u128); self.markets.len()];
        for wide in self.wides().iter().flatten() {
            held += self.money_of(wide);
            for cash in wide.overflow.cash {
                owed += u128::from(cash.min(0).unsigned_abs());
            }
            let mut flat = true;
            for (market, slot) in wide.positions() {
                let lots = u128::from(slot.base.unsigned_abs());
                if slot.base > 0 {
                    sides[market].0 += lots;
                } else {
                    sides[market].1 += lots;
                }
                flat &= slot.base == 0;
            }
            if flat {
                owed += u128::from(wide.seat.collateral.min(0).unsigned_abs());
            }
        }
        assert_eq!(held, self.deposited, "money appeared or vanished");
        for (market, (long, short)) in self.markets.iter().zip(sides) {
            assert_eq!(long, u128::from(market.book.open_interest), "open interest");
            let unsettled = match market.wind_down.price {
                0 => long,
                _ => u128::from(market.wind_down.short_lots),
            };
            assert_eq!(short, unsettled, "a market is not as long as it is short");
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
