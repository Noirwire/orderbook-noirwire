#![allow(dead_code)]

pub mod lean;
pub mod pool;
pub mod rig;

use bytemuck::Zeroable;
use noirwire_orderbook_engine::*;
use sha2::{Digest, Sha256 as Sha2};

pub const QUOTE: u8 = 0;
pub const BASE: u8 = 1;
pub const START: i64 = 1_000_000;
pub const MARK: u64 = 1_000;

pub fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

pub fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

pub fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

pub fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

pub fn sha(data: &[u8]) -> [u8; 32] {
    Sha2::digest(data).into()
}

/// A seat read the way the fixed eight-market layout read it: one position and one
/// order count per market id, a market without a slot flat with no orders.
pub trait SeatExt {
    fn perp(&self) -> [PerpSlot; MARKETS];
    fn open_orders(&self) -> [u8; MARKETS];
}

impl SeatExt for Seat {
    fn perp(&self) -> [PerpSlot; MARKETS] {
        core::array::from_fn(|market| *self.slot(market).unwrap())
    }

    fn open_orders(&self) -> [u8; MARKETS] {
        core::array::from_fn(|market| self.open_order_count(market).unwrap())
    }
}

pub fn spot_params(market_id: u8) -> MarketParams {
    MarketParams {
        tick: 10,
        base_lot: 100,
        min_size: 1,
        funding_interval: 3_600,
        max_price_age: 60,
        open_interest_cap: 1_000_000,
        position_cap: MAX_OPEN_INTEREST_CAP,
        band_bps: 2_000,
        im_bps: 3_000,
        mm_bps: 500,
        liq_penalty_bps: 100,
        taker_fee_bps: 30,
        max_move_bps: 300,
        min_publish_gap: 1,
        max_open_orders: 4,
        kind: KIND_SPOT,
        market_id,
        base_token: BASE,
        quote_token: QUOTE,
        ..MarketParams::zeroed()
    }
}

pub fn perp_params(market_id: u8) -> MarketParams {
    MarketParams {
        tick: 10,
        base_lot: 1,
        min_size: 1,
        funding_interval: 3_600,
        max_price_age: 60,
        open_interest_cap: 1_000_000,
        position_cap: MAX_OPEN_INTEREST_CAP,
        band_bps: 500,
        im_bps: 1_000,
        mm_bps: 500,
        taker_fee_bps: 30,
        liq_penalty_bps: 100,
        funding_cap_bps: 50,
        max_move_bps: 300,
        min_publish_gap: 1,
        max_open_orders: 4,
        kind: KIND_PERP,
        market_id,
        ..MarketParams::zeroed()
    }
}

/// `ops/deployment.ts` LIMITS with the NSOL-PERP tick and lot.
pub fn deployed_perp(market_id: u8) -> MarketParams {
    MarketParams {
        tick: 100,
        base_lot: 1_000_000,
        min_size: 1,
        min_notional: 1_000_000,
        funding_interval: 60,
        max_price_age: 10,
        open_interest_cap: 10_000_000,
        position_cap: 2_000_000,
        band_bps: 400,
        im_bps: 1_000,
        mm_bps: 500,
        taker_fee_bps: 5,
        liq_penalty_bps: 200,
        funding_cap_bps: 100,
        max_move_bps: 250,
        min_publish_gap: 1,
        max_open_orders: 32,
        liq_buffer_bps: 100,
        liq_insurance_share_bps: 5_000,
        fee_insurance_share_bps: 5_000,
        kind: KIND_PERP,
        market_id,
        ..MarketParams::zeroed()
    }
}

/// NSOL-PERP's initial mark under `deployed_perp`: quote atoms per lot of 0.001 SOL.
pub const DEPLOYED_MARK: u64 = 150_000;

/// RULES 12: funding at a nonzero cap needs a taker fee, so a fee-free perp has none.
pub fn free_perp() -> MarketParams {
    let mut params = perp_params(0);
    params.taker_fee_bps = 0;
    params.funding_cap_bps = 0;
    params
}

pub fn perp_world(params: MarketParams) -> (World, usize) {
    let mut w = World::new(10, 8);
    let m = w.add_market(params);
    (w, m)
}

/// A new seat holding `collateral`.
pub fn funded(w: &mut World, collateral: u64) -> u32 {
    let seat = w.open();
    w.deposit(seat, Asset::Collateral, collateral).unwrap();
    seat
}

pub fn access(maker_markets: u8, taker_markets: u8, blocked: bool) -> SeatAccess {
    SeatAccess {
        maker_markets,
        taker_markets,
        blocked,
    }
}

/// `buyer` takes `size` lots from `seller`'s resting ask at `price`.
pub fn buy_from(w: &mut World, m: usize, buyer: u32, seller: u32, price: u64, size: u64) {
    w.place(m, seller, limit(Side::Ask, price, size)).unwrap();
    let outcome = w.place(m, buyer, ioc(Side::Bid, price, size)).unwrap();
    assert_eq!(outcome.filled, size);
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

pub fn expiring(mut new_order: NewOrder, expiry: i64) -> NewOrder {
    new_order.expiry = expiry;
    new_order
}

const BPS: i128 = 10_000;

/// The margin arithmetic of RULES 6 written a second time, for the harness only:
/// (equity, initial margin, maintenance margin), the two margins multiplied by 10,000.
/// `None` when the numbers are too large to compare, which only the fuzz tests reach.
pub fn try_margins(seat: &Seat, risks: &[MarketRisk]) -> Option<(i128, i128, i128)> {
    let mut equity = i128::from(seat.collateral);
    let (mut initial, mut maintenance) = (0i128, 0i128);
    for (slot, risk) in seat.perp().iter().zip(risks) {
        let base = i128::from(slot.base);
        let mark = i128::from(risk.mark);
        let moved = i128::from(risk.funding_index) - i128::from(slot.funding_checkpoint);
        let quote = i128::from(slot.quote);
        let value = base.checked_mul(mark)?.checked_add(quote)?;
        equity = equity.checked_add(value.checked_sub(base.checked_mul(moved)?)?)?;
        let long = (base + i128::from(slot.open_bid_lots)).max(0);
        let short = (i128::from(slot.open_ask_lots) - base).max(0);
        let worst = long.max(short).checked_mul(mark)?;
        initial = initial.checked_add(worst.checked_mul(i128::from(risk.im_bps))?)?;
        let held = base.abs().checked_mul(mark)?;
        maintenance = maintenance.checked_add(held.checked_mul(i128::from(risk.mm_bps))?)?;
    }
    Some((equity, initial, maintenance))
}

pub fn margins(seat: &Seat, risks: &[MarketRisk]) -> (i128, i128, i128) {
    try_margins(seat, risks).unwrap()
}

/// Equity as a liquidation counts it, RULES 8 written a second time: a leg whose mark may
/// act (`MarketRisk::usable_mark`) at that mark; a wound-down leg at its mark, and any other
/// leg at its mark moved against it by its planned gap, never less than `MIN_GAP_BPS`,
/// rounded against it; both adding their loss there and never their profit. Maintenance is
/// `try_margins`' own, at the stored marks.
pub fn try_counted_equity(seat: &Seat, risks: &[MarketRisk], now: i64) -> Option<i128> {
    let mut equity = i128::from(seat.collateral);
    for (slot, risk) in seat.perp().iter().zip(risks) {
        let base = i128::from(slot.base);
        let live = base == 0 || (!risk.wound_down && risk.usable_mark(now).is_some());
        let mark = i128::from(risk.mark);
        let gap_bps = i128::from(risk.gap_bps.max(MIN_GAP_BPS));
        let gap = if live || risk.wound_down {
            0
        } else {
            (mark.checked_mul(gap_bps)? + BPS - 1) / BPS
        };
        let at = if base > 0 {
            (mark - gap).max(0)
        } else {
            mark + gap
        };
        let moved = i128::from(risk.funding_index) - i128::from(slot.funding_checkpoint);
        let value = base
            .checked_mul(at)?
            .checked_add(i128::from(slot.quote))?
            .checked_sub(base.checked_mul(moved)?)?;
        equity = equity.checked_add(if live { value } else { value.min(0) })?;
    }
    Some(equity)
}

fn grows(base_before: i64, base_after: i64) -> bool {
    let reduced = base_before.signum() == base_after.signum()
        && base_after.unsigned_abs() < base_before.unsigned_abs();
    base_after != 0 && !reduced
}

pub fn limit(side: Side, price: u64, size: u64) -> NewOrder {
    order(side, OrderType::Limit, price, size)
}

pub fn ioc(side: Side, price: u64, size: u64) -> NewOrder {
    order(side, OrderType::ImmediateOrCancel, price, size)
}

pub fn market(side: Side, worst_price: u64, size: u64) -> NewOrder {
    order(side, OrderType::Market, worst_price, size)
}

pub fn post_only(side: Side, price: u64, size: u64) -> NewOrder {
    order(side, OrderType::PostOnly, price, size)
}

pub fn reduce_only(mut new_order: NewOrder) -> NewOrder {
    new_order.reduce_only = true;
    new_order
}

/// (filled, rested, cancelled) of one order.
pub fn sizes(outcome: &PlaceOutcome) -> (u64, u64, u64) {
    (outcome.filled, outcome.rested, outcome.cancelled)
}

fn refused_sizes(outcome: &PlaceOutcome) -> (u64, u64, u64, u64, u64) {
    (
        outcome.filled,
        outcome.rested,
        outcome.cancelled,
        outcome.filled_notional,
        outcome.fee_paid,
    )
}

/// The sequence number of the remainder that rests.
pub fn seq(outcome: &PlaceOutcome) -> u64 {
    outcome.resting_order_seq.unwrap()
}

pub fn bid_lock(price: u64, size: u64, fee_bps: u16) -> u128 {
    let notional = u128::from(price) * u128::from(size);
    notional + (notional * u128::from(fee_bps)).div_ceil(10_000)
}

/// A ledger as the engine takes it.
pub fn ledger<'a>(header: &'a mut LedgerHeader, seats: &'a mut [Seat]) -> LedgerMut<'a> {
    LedgerMut { header, seats }
}

#[derive(Clone)]
pub struct MarketState {
    pub params: MarketParams,
    pub book: BookHeader,
    pub bids: Vec<Order>,
    pub asks: Vec<Order>,
    pub price: Price,
    /// The last incident `sync` recorded, which `update_funding` reads.
    pub incident: Incident,
}

impl MarketState {
    /// The market as the engine takes it.
    pub fn as_mut(&mut self) -> MarketMut<'_> {
        MarketMut {
            params: &mut self.params,
            book: &mut self.book,
            bids: &mut self.bids,
            asks: &mut self.asks,
            price: &self.price,
        }
    }

    pub fn live(&self, side: Side) -> &[Order] {
        match side {
            Side::Bid => &self.bids[..self.book.bid_count as usize],
            Side::Ask => &self.asks[..self.book.ask_count as usize],
        }
    }

    /// Resting orders of one side, best first.
    pub fn resting(&self, side: Side) -> Vec<Order> {
        self.live(side).iter().rev().copied().collect()
    }
}

/// A whole exchange in memory, with custody modelled as counters that only deposits
/// and withdrawals move. Every call made through it is checked: a refused call must
/// leave every byte as it was, every invariant must hold afterwards, and money moves only
/// between the classes the call's row of `MONEY_TABLE` names.
#[derive(Clone)]
pub struct World {
    pub header: LedgerHeader,
    pub seats: Vec<Seat>,
    pub keys: Vec<[u8; 32]>,
    pub markets: Vec<MarketState>,
    pub journal: Vec<JournalEntry>,
    pub fills: Fills,
    pub now: i64,
    pub paused: bool,
    /// RULES 9a: whether the USDC guard passes.
    pub quote_ok: bool,
    pub max_steps: u32,
    pub book_capacity: usize,
    pub custody_collateral: i128,
    pub custody_spot: [u128; SPOT_TOKENS],
    /// False only in the fuzz tests, where amounts are too large for the harness to
    /// redo the engine's arithmetic exactly.
    pub sane_numbers: bool,
    /// How every order is held to its market's minimum notional.
    pub minimum: MinimumNotional,
    /// Whether every order runs while the exchange takes new risk.
    pub trading: Trading,
    next_key: u8,
}

impl World {
    pub fn new(seat_capacity: usize, book_capacity: usize) -> World {
        let mut world = World {
            header: LedgerHeader::zeroed(),
            seats: vec![Seat::zeroed(); seat_capacity],
            keys: vec![[0; 32]; seat_capacity],
            markets: Vec::new(),
            journal: vec![JournalEntry::zeroed(); MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES],
            fills: Fills::new(),
            now: START,
            paused: false,
            quote_ok: true,
            max_steps: 8,
            book_capacity,
            custody_collateral: 0,
            custody_spot: [0; SPOT_TOKENS],
            sane_numbers: true,
            minimum: MinimumNotional::EveryOrderAtItsPrice,
            trading: Trading::Open,
            next_key: 1,
        };
        for reserved in [FEE_SEAT, INSURANCE_SEAT] {
            let key = world.fresh_key();
            world.keys[reserved as usize] = key;
            let mut ledger = ledger(&mut world.header, &mut world.seats);
            open_reserved_seat(&mut ledger, reserved, &key).unwrap();
        }
        let capacity = seat_capacity as u32;
        let mut ledger = ledger(&mut world.header, &mut world.seats);
        push_new_seats(&mut ledger, RESERVED_SEATS as u32, capacity).unwrap();
        world
    }

    fn fresh_key(&mut self) -> [u8; 32] {
        let key = [self.next_key; 32];
        self.next_key += 1;
        key
    }

    pub fn add_market(&mut self, params: MarketParams) -> usize {
        assert_eq!(usize::from(params.market_id), self.markets.len());
        self.markets.push(MarketState {
            params,
            book: BookHeader {
                market_id: params.market_id,
                last_funding_time: self.now,
                ..BookHeader::zeroed()
            },
            bids: vec![Order::zeroed(); self.book_capacity],
            asks: vec![Order::zeroed(); self.book_capacity],
            price: Price {
                price: MARK,
                publish_time: self.now,
                accepted_at: self.now,
            },
            incident: Incident::zeroed(),
        });
        self.markets.len() - 1
    }

    pub fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKETS];
        for market in &self.markets {
            risks[usize::from(market.params.market_id)] =
                MarketRisk::new(&market.params, &market.price, &market.book);
        }
        risks
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(bytemuck::bytes_of(&self.header));
        bytes.extend_from_slice(bytemuck::cast_slice(&self.seats));
        for market in &self.markets {
            bytes.extend_from_slice(bytemuck::bytes_of(&market.params));
            bytes.extend_from_slice(bytemuck::bytes_of(&market.book));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.bids));
            bytes.extend_from_slice(bytemuck::cast_slice(&market.asks));
            bytes.extend_from_slice(bytemuck::bytes_of(&market.price));
        }
        bytes
    }

    /// RULES 13.2 and the seat version rule, then every other invariant, then the row of
    /// the money table for the engine function `call` names.
    fn guarded<T>(
        &mut self,
        call: &'static str,
        parties: Parties,
        engine_call: impl FnOnce(&mut World) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let bytes_before = self.bytes();
        let seats_before = self.seats.clone();
        let money_before = self.money_held();
        let result = engine_call(self);
        if result.is_err() {
            assert!(bytes_before == self.bytes(), "a refused call changed state");
        }
        for (before, after) in seats_before.iter().zip(&self.seats) {
            let mut ignoring_version = *before;
            ignoring_version.version = after.version;
            let expected = if ignoring_version == *after {
                before.version
            } else {
                before.version + 1
            };
            assert_eq!(after.version, expected, "seat version rule");
        }
        self.check_invariants();
        self.check_money_moves(call, &parties, money_before.as_ref());
        result
    }

    /// Takes a seat for `key`. The engine does not look for the owner's other seat: one
    /// view holds one seat, which the program keeps, so the harness keeps it here.
    pub fn open_with_key(&mut self, key: [u8; 32]) -> EngineResult<u32> {
        let owns_one = self
            .seats
            .iter()
            .skip(RESERVED_SEATS)
            .any(|seat| seat.is_open() && seat.owner == key);
        if owns_one {
            return Err(EngineError::SeatAlreadyOpen);
        }
        let seat = self.guarded("take_seat", Parties::none(), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            take_seat(&mut ledger, &key)
        })?;
        self.keys[seat as usize] = key;
        Ok(seat)
    }

    pub fn try_open(&mut self) -> EngineResult<u32> {
        let key = self.fresh_key();
        self.open_with_key(key)
    }

    pub fn open(&mut self) -> u32 {
        self.try_open().unwrap()
    }

    pub fn close_as(&mut self, seat: u32, key: [u8; 32]) -> EngineResult<()> {
        let result = self.guarded("close_seat", Parties::actor(seat), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            close_seat(&mut ledger, Trader { seat, owner: &key })
        });
        never_refused_by_the_lists(&result);
        result
    }

    pub fn close(&mut self, seat: u32) -> EngineResult<()> {
        self.close_as(seat, self.key(seat))
    }

    pub fn key(&self, seat: u32) -> [u8; 32] {
        self.keys.get(seat as usize).copied().unwrap_or([0xEE; 32])
    }

    pub fn deposit(&mut self, seat: u32, asset: Asset, amount: u64) -> EngineResult<()> {
        let result = self.guarded("deposit", Parties::actor(seat), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            deposit(&mut ledger, seat, asset, amount)?;
            match asset {
                Asset::Collateral => w.custody_collateral += i128::from(amount),
                Asset::Spot(token) => w.custody_spot[usize::from(token)] += u128::from(amount),
            }
            Ok(())
        });
        never_refused_by_the_lists(&result);
        result
    }

    pub fn withdraw_as(
        &mut self,
        seat: u32,
        key: [u8; 32],
        asset: Asset,
        amount: u64,
    ) -> EngineResult<()> {
        let result = self.guarded("withdraw", Parties::actor(seat), |w| {
            let risks = w.risks();
            let env = w.env(&risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            withdraw(
                &mut ledger,
                None,
                &env,
                Trader { seat, owner: &key },
                asset,
                amount,
            )?;
            match asset {
                Asset::Collateral => w.custody_collateral -= i128::from(amount),
                Asset::Spot(token) => w.custody_spot[usize::from(token)] -= u128::from(amount),
            }
            Ok(())
        });
        never_refused_by_the_lists(&result);
        result
    }

    pub fn withdraw(&mut self, seat: u32, asset: Asset, amount: u64) -> EngineResult<()> {
        self.withdraw_as(seat, self.key(seat), asset, amount)
    }

    pub fn env<'a>(&self, risks: &'a [MarketRisk]) -> Env<'a> {
        Env {
            now: self.now,
            exchange_paused: self.paused,
            quote_ok: self.quote_ok,
            max_steps: self.max_steps,
            markets: risks,
            hash: sha,
        }
    }

    pub fn place_as(
        &mut self,
        market: usize,
        seat: u32,
        key: [u8; 32],
        new_order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let next_fill_seq = self.markets[market].book.next_fill_seq;
        let next_order_seq = self.markets[market].book.next_order_seq;
        let bytes_before = self.bytes();
        let seats_before = self.seats.clone();
        let parties = Parties {
            actor: Some(seat),
            named: NamedSeats::Makers,
        };
        let result = self.guarded("place_order_under", parties, |w| {
            let risks = w.risks();
            let env = w.env(&risks);
            let state = &mut w.markets[market];
            let mut view = state.as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_order_under(
                &mut ledger,
                &mut view,
                &mut journal,
                None,
                &env,
                Trader { seat, owner: &key },
                &new_order,
                w.minimum,
                w.trading,
                &mut w.fills,
            )
        });
        match &result {
            Ok(outcome) if outcome.status == PlaceStatus::RefusedPostOnlyWouldMatch => {
                let unchanged = bytes_before == self.bytes();
                assert!(unchanged, "a refused outcome changed state");
                assert!(self.fills.as_slice().is_empty());
                assert_eq!(new_order.order_type, OrderType::PostOnly);
                assert_eq!(refused_sizes(outcome), (0, 0, new_order.size, 0, 0));
                assert_eq!(outcome.resting_order_seq, None);
            }
            Ok(outcome) => {
                self.check_fills(market, seat, &new_order, outcome, next_fill_seq);
                self.check_fill_margins(market, seat, &new_order, outcome, &seats_before);
                self.check_fee_split(market, outcome, &seats_before);
                self.check_access_of_fills(market, seat, &new_order, outcome);
                let book = &self.markets[market].book;
                assert_eq!(book.next_order_seq, next_order_seq + 1);
                let expected = (outcome.rested > 0).then_some(next_order_seq);
                assert_eq!(outcome.resting_order_seq, expected);
            }
            Err(_) => assert!(self.fills.as_slice().is_empty()),
        }
        if new_order.reduce_only {
            never_refused_by_the_lists(&result);
        }
        result
    }

    /// RULES 13.9d and 13.9e: every maker could make at its fill, the taker of an order
    /// that is not reduce-only could take, and an order rests only for a seat that may
    /// make there. No placement changes a seat's lists or a market's switches, so the
    /// state after the call is the state at each fill.
    fn check_access_of_fills(
        &self,
        market: usize,
        taker: u32,
        new_order: &NewOrder,
        outcome: &PlaceOutcome,
    ) {
        let params = &self.markets[market].params;
        let fills = self.fills.as_slice();
        for fill in fills {
            let maker = &self.seats[fill.maker_seat as usize];
            assert!(maker.may_make(params), "RULES 13.9d a barred maker filled");
        }
        let taker_seat = &self.seats[taker as usize];
        if !fills.is_empty() && !new_order.reduce_only {
            assert!(taker_seat.may_take(params), "RULES 13.9e a barred taker");
        }
        if outcome.rested > 0 {
            assert!(
                taker_seat.may_make(params),
                "RULES 13.9d a barred order rested"
            );
        }
    }

    /// RULES 3a: the admin sets the lists of the open trader seat owned by `owner`, with
    /// every perp market's book. Afterwards the seat holds exactly what was set, and no
    /// order on a market whose maker bit was cleared.
    pub fn set_seat_access_of(&mut self, owner: [u8; 32], access: SeatAccess) -> EngineResult<u32> {
        let found = self
            .seats
            .iter()
            .enumerate()
            .skip(RESERVED_SEATS)
            .find(|(_, seat)| seat.is_open() && seat.owner == owner)
            .map(|(position, _)| position as u32);
        match found {
            Some(seat) => self.set_seat_access_at(seat, owner, access),
            None => Err(EngineError::SeatNotOpen),
        }
    }

    /// The same by seat index, as the program calls it from the owner's view.
    pub fn set_seat_access_at(
        &mut self,
        seat: u32,
        owner: [u8; 32],
        access: SeatAccess,
    ) -> EngineResult<u32> {
        let before = self.seats.clone();
        let result = self.guarded("set_seat_access", Parties::actor(seat), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut books: Vec<PerpBook<'_>> = w
                .markets
                .iter_mut()
                .filter(|state| state.params.kind == KIND_PERP)
                .map(|state| PerpBook {
                    book: &mut state.book,
                    bids: &mut state.bids,
                    asks: &mut state.asks,
                })
                .collect();
            set_seat_access(
                &mut ledger,
                &mut books,
                None,
                Trader {
                    seat,
                    owner: &owner,
                },
                access,
            )
        });
        if let Ok(seat) = result {
            let stored = &self.seats[seat as usize];
            assert!(seat as usize >= RESERVED_SEATS);
            assert_eq!(stored.owner, owner);
            let set = (stored.maker_markets, stored.taker_markets, stored.blocked);
            let asked = (
                access.maker_markets,
                access.taker_markets,
                u8::from(access.blocked),
            );
            assert_eq!(set, asked);
            let cleared = before[seat as usize].maker_markets & !access.maker_markets;
            for (id, open) in stored.open_orders().iter().enumerate() {
                if cleared >> id & 1 == 1 {
                    assert_eq!(*open, 0, "a cleared maker bit left an order resting");
                }
            }
        }
        result
    }

    pub fn set_seat_access(&mut self, seat: u32, access: SeatAccess) -> EngineResult<u32> {
        self.set_seat_access_of(self.key(seat), access)
    }

    pub fn set_market_access(
        &mut self,
        market: usize,
        makers_listed: bool,
        takers_listed: bool,
    ) -> EngineResult<()> {
        self.guarded("set_market_access", Parties::none(), |w| {
            set_market_access(&mut w.markets[market].params, makers_listed, takers_listed)
        })
    }

    pub fn place(
        &mut self,
        market: usize,
        seat: u32,
        new_order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        self.place_as(market, seat, self.key(seat), new_order)
    }

    /// RULES 13.9a: no fill makes a seat's equity negative, and a fill that grows a
    /// position leaves the taker at or above initial margin and the maker at or above
    /// maintenance margin, at the current mark.
    fn check_fill_margins(
        &self,
        market: usize,
        taker: u32,
        new_order: &NewOrder,
        outcome: &PlaceOutcome,
        seats_before: &[Seat],
    ) {
        if self.markets[market].params.kind != KIND_PERP {
            return;
        }
        let risks = self.risks();
        let fills = self.fills.as_slice();
        let mut involved = vec![taker];
        involved.extend(fills.iter().map(|fill| fill.maker_seat));
        involved.dedup();
        if fills.is_empty() {
            return;
        }
        for seat in involved {
            let before = &seats_before[seat as usize];
            let mut after = self.seats[seat as usize];
            let is_taker = seat == taker;
            if is_taker {
                let at = after.slot_index(market).expect("the taker has a slot");
                let slot = &mut after.perp[at];
                match new_order.side {
                    Side::Bid => slot.open_bid_lots -= outcome.rested,
                    Side::Ask => slot.open_ask_lots -= outcome.rested,
                }
            }
            let (Some(valued_before), Some(valued_after)) =
                (try_margins(before, &risks), try_margins(&after, &risks))
            else {
                continue;
            };
            let (equity_before, _, maintenance_before) = valued_before;
            let (equity_after, initial, maintenance) = valued_after;
            if equity_after.checked_mul(2 * BPS).is_none() {
                continue;
            }
            assert!(equity_after >= 0, "RULES 13.9a negative equity after fill");
            let base_before = before.slot(market).unwrap().base;
            let base_after = after.slot(market).unwrap().base;
            if grows(base_before, base_after) {
                let cap = self.markets[market].params.position_cap;
                assert!(
                    base_after.unsigned_abs() <= cap,
                    "RULES 6 a growing fill passed the position cap"
                );
                let (held, needed) = if is_taker {
                    (equity_after * BPS, initial)
                } else {
                    (2 * equity_after * BPS, initial + maintenance)
                };
                assert!(held >= needed, "RULES 13.9a margin after a growing fill");
                continue;
            }
            let fills_of_seat = fills.iter().filter(|f| f.maker_seat == seat).count();
            let judged_once = !is_taker && fills_of_seat == 1 || is_taker && fills.len() == 1;
            let orders_after = i32::from(self.seats[seat as usize].open_orders()[market]);
            let orders_before = i32::from(before.open_orders()[market]);
            let orders_only_moved_by_the_fill = if is_taker {
                orders_after == orders_before + i32::from(outcome.rested > 0)
            } else {
                orders_before - orders_after <= 1
            };
            if !(judged_once && orders_only_moved_by_the_fill) {
                continue;
            }
            let not_riskier = if maintenance == 0 {
                equity_after >= 0
            } else {
                maintenance <= maintenance_before
                    && equity_after * maintenance_before >= equity_before * maintenance
            };
            let holds = equity_after * BPS >= initial || not_riskier;
            assert!(holds, "RULES 13.9a a reducing fill left it riskier");
        }
    }

    /// RULES 5: each perp fee is split between the insurance seat, rounded down, and the
    /// fee seat, and the two parts add up to what the taker paid. A spot fee goes wholly
    /// to the fee seat.
    fn check_fee_split(&self, market: usize, outcome: &PlaceOutcome, seats_before: &[Seat]) {
        let params = &self.markets[market].params;
        let share = match params.kind {
            KIND_SPOT => 0,
            _ => u128::from(params.fee_insurance_share_bps),
        };
        let fee_bps = u128::from(params.taker_fee_bps);
        let mut to_insurance = 0u128;
        for fill in self.fills.as_slice() {
            let notional = u128::from(fill.price) * u128::from(fill.size);
            to_insurance += (notional * fee_bps).div_ceil(10_000) * share / 10_000;
        }
        let received = |seat: u32| -> i128 {
            let holding = |seat: &Seat| match params.kind {
                KIND_SPOT => {
                    let balance = seat.spot[usize::from(params.quote_token)];
                    i128::from(balance.available) + i128::from(balance.locked)
                }
                _ => i128::from(seat.collateral),
            };
            holding(&self.seats[seat as usize]) - holding(&seats_before[seat as usize])
        };
        let to_insurance = to_insurance as i128;
        assert_eq!(received(INSURANCE_SEAT), to_insurance, "insurance share");
        let to_fee_seat = i128::from(outcome.fee_paid) - to_insurance;
        assert_eq!(received(FEE_SEAT), to_fee_seat, "fee seat share");
    }

    /// RULES 13.4: every fill respects tick, limit price and the step limit, carries
    /// consecutive sequence numbers and the receipts of RULES 10.
    fn check_fills(
        &self,
        market: usize,
        seat: u32,
        new_order: &NewOrder,
        outcome: &PlaceOutcome,
        first_fill_seq: u64,
    ) {
        let state = &self.markets[market];
        let fills = self.fills.as_slice();
        assert!(fills.len() <= self.max_steps as usize);
        assert_eq!(
            outcome.filled + outcome.rested + outcome.cancelled,
            new_order.size
        );
        assert_eq!(fills.iter().map(|f| f.size).sum::<u64>(), outcome.filled);
        let mut fee = 0u128;
        let mut filled_notional = 0u128;
        for (offset, fill) in fills.iter().enumerate() {
            assert_eq!(fill.fill_seq, first_fill_seq + offset as u64);
            assert!(fill.size > 0);
            assert_eq!(fill.price % state.params.tick, 0);
            assert_eq!(fill.taker_side, new_order.side);
            assert_eq!(fill.taker_seat, seat);
            assert_ne!(fill.maker_seat, seat);
            match new_order.side {
                Side::Bid => assert!(fill.price <= new_order.price),
                Side::Ask => assert!(fill.price >= new_order.price),
            }
            let taker = receipt(sha, &new_order.secret, fill.fill_seq, ROLE_TAKER);
            assert_eq!(fill.taker_receipt, taker);
            let notional = u128::from(fill.price) * u128::from(fill.size);
            fee += (notional * u128::from(state.params.taker_fee_bps)).div_ceil(10_000);
            filled_notional += notional;
        }
        assert_eq!(u128::from(outcome.filled_notional), filled_notional);
        for pair in fills.windows(2) {
            match new_order.side {
                Side::Bid => assert!(pair[0].price <= pair[1].price),
                Side::Ask => assert!(pair[0].price >= pair[1].price),
            }
        }
        assert_eq!(u128::from(outcome.fee_paid), fee);
        assert_eq!(
            state.book.next_fill_seq,
            first_fill_seq + fills.len() as u64
        );
        let expected_status = if outcome.status == PlaceStatus::RemainderCancelledWalkLimit {
            assert!(outcome.truncated && self.trading == Trading::Stopped);
            assert!(outcome.cancelled > 0 && outcome.rested == 0);
            PlaceStatus::RemainderCancelledWalkLimit
        } else if outcome.truncated {
            PlaceStatus::RemainderCancelledStepLimit
        } else if outcome.status == PlaceStatus::RemainderCancelledFillCheck {
            assert!(outcome.cancelled > 0 && outcome.rested == 0);
            PlaceStatus::RemainderCancelledFillCheck
        } else if outcome.rested > 0 {
            PlaceStatus::Rested
        } else if outcome.cancelled == 0 {
            PlaceStatus::Filled
        } else if outcome.status == PlaceStatus::RemainderCancelledBookFull {
            let own = state.live(new_order.side);
            assert_eq!(
                own.len(),
                self.book_capacity,
                "a remainder needs a full side"
            );
            let no_better = match new_order.side {
                Side::Bid => new_order.price <= own[0].price,
                Side::Ask => new_order.price >= own[0].price,
            };
            assert!(no_better, "RULES 3.8 a strictly better remainder evicts");
            let expired = own.iter().any(|order| order.is_expired(self.now));
            assert!(!expired, "RULES 3.8 a remainder evicts an expired order");
            let barred = own
                .iter()
                .any(|order| !self.seat(order.seat).may_make(&state.params));
            assert!(!barred, "RULES 3.8 a remainder evicts a barred order");
            assert!(!new_order.reduce_only);
            let rests = [OrderType::Limit, OrderType::PostOnly];
            assert!(rests.contains(&new_order.order_type));
            PlaceStatus::RemainderCancelledBookFull
        } else {
            PlaceStatus::RemainderCancelled
        };
        assert_eq!(outcome.status, expected_status);
        if outcome.status != PlaceStatus::Rested {
            assert_eq!(outcome.rested, 0);
        }
    }

    pub fn cancel_as(
        &mut self,
        market: usize,
        seat: u32,
        key: [u8; 32],
        order_seq: u64,
    ) -> EngineResult<()> {
        let result = self.guarded("cancel_order", Parties::actor(seat), |w| {
            let state = &mut w.markets[market];
            let mut view = state.as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cancel_order(
                &mut ledger,
                &mut view,
                None,
                Trader { seat, owner: &key },
                order_seq,
            )
        });
        never_refused_by_the_lists(&result);
        result
    }

    pub fn cancel(&mut self, market: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        self.cancel_as(market, seat, self.key(seat), order_seq)
    }

    pub fn cancel_all_as(
        &mut self,
        market: usize,
        seat: u32,
        key: [u8; 32],
        max_cancels: u32,
    ) -> EngineResult<u32> {
        let result = self.guarded("cancel_all", Parties::actor(seat), |w| {
            let state = &mut w.markets[market];
            let mut view = state.as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cancel_all(
                &mut ledger,
                &mut view,
                None,
                Trader { seat, owner: &key },
                max_cancels,
            )
        });
        never_refused_by_the_lists(&result);
        result
    }

    pub fn cancel_all(&mut self, market: usize, seat: u32, max_cancels: u32) -> EngineResult<u32> {
        self.cancel_all_as(market, seat, self.key(seat), max_cancels)
    }

    pub fn fund(&mut self, market: usize) -> EngineResult<bool> {
        self.guarded("update_funding", Parties::none(), |w| {
            let risks = w.risks();
            let env = w.env(&risks);
            let state = &mut w.markets[market];
            let incident = state.incident;
            let mut view = state.as_mut();
            update_funding(&mut view, &incident, &env)
        })
    }

    /// Liquidates with a worst price that accepts whatever the liquidation price is.
    pub fn liquidate_as(
        &mut self,
        market: usize,
        liquidator: u32,
        key: [u8; 32],
        target: u32,
        size: u64,
    ) -> EngineResult<LiquidationOutcome> {
        let target_is_short = self
            .seats
            .get(target as usize)
            .is_some_and(|seat| seat.slot(market).unwrap().base < 0);
        let request = LiquidationRequest {
            target,
            size,
            worst_price: if target_is_short { 0 } else { u64::MAX },
        };
        self.liquidate_with(market, liquidator, key, request)
    }

    /// RULES 8.3 written a second time: the most lots a liquidation may take, with equity
    /// as a liquidation counts it (`try_counted_equity`).
    fn liquidation_cap(&self, market: usize, target: u32, requested: u64) -> Option<u64> {
        let seat = self.seats.get(target as usize)?;
        let params = &self.markets[market].params;
        let risks = self.risks();
        let (_, _, maintenance) = try_margins(seat, &risks)?;
        let equity = try_counted_equity(seat, &risks, self.now)?;
        let position = seat.slot(market).unwrap().base.unsigned_abs();
        let mark = i128::from(self.markets[market].price.price);
        let buffer = i128::from(params.liq_buffer_bps);
        let buffered = i128::from(position).checked_mul(mark * buffer)?;
        let shortage = maintenance.checked_add(buffered)? - equity.checked_mul(BPS)?;
        let penalty = (mark * i128::from(params.liq_penalty_bps) + BPS - 1) / BPS;
        let per_lot = mark * (i128::from(params.mm_bps) + buffer) - penalty * BPS;
        if shortage <= 0 {
            return None;
        }
        let restores = if per_lot <= 0 {
            u64::MAX
        } else {
            u64::try_from((shortage + per_lot - 1) / per_lot).unwrap_or(u64::MAX)
        };
        let size = requested.min(position).min(restores);
        let left = position - size;
        let dust = left > 0 && left < params.min_size;
        Some(if dust { position } else { size })
    }

    pub fn liquidate_with(
        &mut self,
        market: usize,
        liquidator: u32,
        key: [u8; 32],
        request: LiquidationRequest,
    ) -> EngineResult<LiquidationOutcome> {
        let target = request.target;
        let was_liquidatable = self
            .seats
            .get(target as usize)
            .map(|seat| Wide::inline(*seat).is_liquidatable(&self.risks(), market, self.now));
        let cap = self.liquidation_cap(market, target, request.size);
        let seats_before = self.seats.clone();
        let bytes_before = self.bytes();
        let parties = Parties {
            actor: Some(liquidator),
            named: NamedSeats::Seats(vec![target]),
        };
        let result = self.guarded("liquidate", parties, |w| {
            let risks = w.risks();
            let env = w.env(&risks);
            let state = &mut w.markets[market];
            let mut view = state.as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            liquidate(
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
            )
        });
        match &result {
            Ok(outcome) if outcome.status == LiquidationStatus::Liquidated => {
                assert_eq!(was_liquidatable, Some(Ok(true)), "RULES 13.9");
                assert!(outcome.liquidated > 0);
                if self.sane_numbers {
                    assert_eq!(Some(outcome.liquidated), cap, "RULES 8.3 liquidation size");
                    let parties = (liquidator, target);
                    self.check_penalty_split(market, parties, outcome, &seats_before);
                }
            }
            Ok(outcome) => {
                let unchanged = bytes_before == self.bytes();
                assert!(unchanged, "a liquidation that did nothing changed state");
                let nothing = (outcome.liquidated, outcome.price, outcome.orders_cancelled);
                assert_eq!(nothing, (0, 0, 0));
                let paid = (
                    outcome.insurance_paid,
                    outcome.fee_seat_paid,
                    outcome.uncovered,
                );
                assert_eq!(paid, (0, 0, 0));
            }
            Err(_) => {}
        }
        result
    }

    /// RULES 8.3: the penalty per lot is the full penalty, capped by the target's counted
    /// equity shared over its whole position and rounded down; when the cap binds, what
    /// the rounding leaves of that equity goes from the target to the insurance seat.
    /// RULES 8.3a: the penalty is split between the liquidator and the insurance seat,
    /// whose share rounds up, and nothing of it is lost: the target pays exactly what the
    /// two receive. An insurance seat that could not take its share and that left-over
    /// gets neither: the liquidator keeps the penalty and the target the rest.
    /// RULES 8.5: a deficit is paid by the insurance seat first, then by the fee seat,
    /// which pays only once the insurance seat has nothing left.
    fn check_penalty_split(
        &self,
        market: usize,
        parties: (u32, u32),
        outcome: &LiquidationOutcome,
        seats_before: &[Seat],
    ) {
        let (liquidator, target) = parties;
        let params = &self.markets[market].params;
        let mark = self.markets[market].price.price;
        let risks = self.risks();
        let held = &seats_before[target as usize];
        let full = (u128::from(mark) * u128::from(params.liq_penalty_bps)).div_ceil(10_000);
        let position = u128::from(held.slot(market).unwrap().base.unsigned_abs());
        let equity = try_counted_equity(held, &risks, self.now).unwrap();
        let payable = equity.max(0).unsigned_abs();
        let per_lot = full.min(payable / position);
        let charged = u128::from(mark.abs_diff(outcome.price));
        assert_eq!(charged, per_lot, "RULES 8.3 penalty per lot");
        let left_over = if per_lot < full {
            payable - per_lot * position
        } else {
            0
        };
        let penalty = per_lot * u128::from(outcome.liquidated);
        let share = (penalty * u128::from(params.liq_insurance_share_bps)).div_ceil(10_000);
        let insurance = i128::from(seats_before[INSURANCE_SEAT as usize].collateral);
        let credit = (share + left_over) as i128;
        let fits = (insurance + credit).unsigned_abs() <= u128::from(BALANCE_CAP);
        let (share, left_over) = if fits { (share, left_over) } else { (0, 0) };
        assert_eq!(u128::from(outcome.penalty_to_insurance), share + left_over);
        let gain = |seat: u32| {
            let before = margins(&seats_before[seat as usize], &risks).0;
            margins(&self.seats[seat as usize], &risks).0 - before
        };
        let to_insurance = i128::from(outcome.penalty_to_insurance);
        assert_eq!(gain(liquidator), (penalty - share) as i128);
        let from_insurance = i128::from(outcome.insurance_paid);
        let from_fees = i128::from(outcome.fee_seat_paid);
        assert_eq!(gain(INSURANCE_SEAT), to_insurance - from_insurance);
        assert_eq!(gain(FEE_SEAT), -from_fees);
        let target_paid = (penalty + left_over) as i128;
        assert_eq!(gain(target), from_insurance + from_fees - target_paid);
        if from_fees > 0 {
            assert!(self.seats[INSURANCE_SEAT as usize].collateral <= 0);
        }
        if outcome.uncovered > 0 {
            assert!(self.seats[FEE_SEAT as usize].collateral <= 0);
        }
    }

    pub fn cover_shortfall(&mut self, market: usize, seat: u32) -> EngineResult<u64> {
        let parties = Parties {
            actor: None,
            named: NamedSeats::Seats(vec![seat]),
        };
        self.guarded("cover_shortfall", parties, |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cover_shortfall(&mut ledger, &mut w.markets[market].params, None, seat)
        })
    }

    /// A whole sweep of the seat table in one call. Returns what was removed from the
    /// recorded shortfalls. The records only fall, and afterwards never exceed what
    /// seats with no position still owe unless they were already at or below it.
    pub fn reconcile(&mut self) -> u64 {
        self.reconcile_in(u16::MAX).unwrap()
    }

    /// One `reconcile_shortfall` call of `count` seats. The records only fall, by
    /// exactly what the call returns, and a refused call changes nothing.
    pub fn reconcile_in(&mut self, count: u16) -> EngineResult<u64> {
        let before: Vec<u64> = self.recorded_shortfalls();
        let mut params: Vec<MarketParams> = self.markets.iter().map(|m| m.params).collect();
        let result = self.guarded("reconcile_shortfall", Parties::none(), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            reconcile_shortfall(&mut ledger, &mut params, count)
        });
        let removed = result?;
        for (state, reconciled) in self.markets.iter_mut().zip(params) {
            state.params = reconciled;
        }
        let after = self.recorded_shortfalls();
        assert!(before.iter().zip(&after).all(|(old, new)| new <= old));
        let fell_by: u64 = before.iter().sum::<u64>() - after.iter().sum::<u64>();
        assert_eq!(fell_by, removed);
        self.check_invariants();
        Ok(removed)
    }

    /// What seats with no position on any market truly owe now.
    pub fn flat_debt(&self) -> u64 {
        self.seats
            .iter()
            .filter(|seat| seat.is_open() && seat.collateral < 0)
            .filter(|seat| seat.perp.iter().all(|slot| slot.base == 0))
            .map(|seat| seat.collateral.unsigned_abs())
            .sum()
    }

    pub fn total_recorded(&self) -> u64 {
        self.recorded_shortfalls().iter().sum()
    }

    fn recorded_shortfalls(&self) -> Vec<u64> {
        let recorded = |state: &MarketState| state.params.uncovered_shortfall;
        self.markets.iter().map(recorded).collect()
    }

    pub fn resume(&mut self, market: usize) -> EngineResult<()> {
        self.guarded("resume_market", Parties::none(), |w| {
            let markets: Vec<MarketParams> = w.markets.iter().map(|m| m.params).collect();
            resume_market(&mut w.markets[market].params, &markets)
        })
    }

    pub fn move_fees_to_insurance(&mut self, amount: u64) -> EngineResult<()> {
        self.guarded("move_fees_to_insurance", Parties::none(), |w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            move_fees_to_insurance(&mut ledger, amount)
        })
    }

    pub fn collect_fees(&mut self, asset: Asset, amount: u64) -> EngineResult<()> {
        self.guarded("collect_fees", Parties::none(), |w| {
            let markets: Vec<MarketParams> = w.markets.iter().map(|m| m.params).collect();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            collect_fees(&mut ledger, &markets, asset, amount)?;
            match asset {
                Asset::Collateral => w.custody_collateral -= i128::from(amount),
                Asset::Spot(token) => w.custody_spot[usize::from(token)] -= u128::from(amount),
            }
            Ok(())
        })
    }

    pub fn liquidate(
        &mut self,
        market: usize,
        liquidator: u32,
        target: u32,
        size: u64,
    ) -> EngineResult<LiquidationOutcome> {
        self.liquidate_as(market, liquidator, self.key(liquidator), target, size)
    }

    /// A sweep changes the liquidator once per takeover, so it is not held to the
    /// one-version-step rule of a single call; the global invariants still are.
    pub fn liquidate_range(
        &mut self,
        market: usize,
        liquidator: u32,
        request: &RangeRequest,
    ) -> EngineResult<RangeOutcome> {
        let key = self.key(liquidator);
        let money_before = self.money_held();
        let risks = self.risks();
        let env = self.env(&risks);
        let state = &mut self.markets[market];
        let mut view = state.as_mut();
        let mut ledger = ledger(&mut self.header, &mut self.seats);
        let mut journal = Journal::new(&mut self.journal);
        let result = liquidate_range(
            &mut ledger,
            &mut view,
            &mut journal,
            None,
            &env,
            Trader {
                seat: liquidator,
                owner: &key,
            },
            request,
        );
        self.check_invariants();
        let parties = Parties {
            actor: Some(liquidator),
            named: NamedSeats::Seats(self.seats_from(request.start, request.count)),
        };
        self.check_money_moves("liquidate_range", &parties, money_before.as_ref());
        result
    }

    pub fn cover_shortfall_range(
        &mut self,
        market: usize,
        start: u32,
        count: u16,
    ) -> EngineResult<u64> {
        let money_before = self.money_held();
        let mut ledger = ledger(&mut self.header, &mut self.seats);
        let result = cover_shortfall_range(
            &mut ledger,
            &mut self.markets[market].params,
            None,
            start,
            count,
        );
        self.check_invariants();
        let parties = Parties {
            actor: None,
            named: NamedSeats::Seats(self.seats_from(start, count)),
        };
        self.check_money_moves("cover_shortfall_range", &parties, money_before.as_ref());
        result
    }

    pub fn publish(&mut self, market: usize, price: u64, publish_time: i64) -> EngineResult<()> {
        self.guarded("publish_price", Parties::none(), |w| {
            let now = w.now;
            let state = &mut w.markets[market];
            publish_price(&mut state.price, &state.params, price, publish_time, now)
        })
    }

    pub fn reset(&mut self, market: usize, price: u64, publish_time: i64) -> EngineResult<()> {
        self.guarded("reset_price", Parties::none(), |w| {
            let now = w.now;
            let state = &mut w.markets[market];
            reset_price(
                &mut state.price,
                &mut state.params,
                price,
                publish_time,
                now,
            )
        })
    }

    /// RULES 9: `sync_source` on `market`. `feed` holds the source, binding and incident;
    /// the mark is the market's own, and the market takes the result.
    pub fn sync(
        &mut self,
        market: usize,
        feed: &mut PriceFeed,
        observed: Observation,
    ) -> EngineResult<()> {
        self.guarded("sync_source", Parties::none(), |w| {
            let now = w.now;
            let state = &mut w.markets[market];
            let mut working = PriceFeed {
                price: state.price,
                ..*feed
            };
            sync_source(&mut working, &mut state.params, &observed, now)?;
            state.price = working.price;
            state.incident = working.incident;
            *feed = working;
            Ok(())
        })
    }

    /// RULES 7: the funding index with its carry, in 1/`FUNDING_CARRY_SCALE` of an atom.
    pub fn funding_units(&self, market: usize) -> i128 {
        let book = &self.markets[market].book;
        i128::from(book.funding_index) * FUNDING_CARRY_SCALE + i128::from(book.funding_carry)
    }

    /// Jumps the funding index to a value that `update_funding` would need many
    /// intervals to reach. Total long equals total short, so no invariant moves.
    pub fn set_funding_index(&mut self, market: usize, index: i64) -> bool {
        self.markets[market].book.funding_index = index;
        self.check_invariants();
        true
    }

    /// Writes the mark directly, stamped with the current time, so a test can stage any
    /// move of the market without the feed's own limits or the reset's status change.
    pub fn set_price(&mut self, market: usize, price: u64) {
        self.set_mark(market, price);
        self.check_invariants();
    }

    /// `set_price` without the invariant check.
    pub fn set_mark(&mut self, market: usize, price: u64) {
        self.markets[market].price = Price {
            price,
            publish_time: self.now,
            accepted_at: self.now,
        };
    }

    pub fn snapshot_as(
        &mut self,
        market: usize,
        seat: u32,
        key: [u8; 32],
    ) -> EngineResult<SeatSnapshot> {
        let state = &mut self.markets[market];
        let view = state.as_mut();
        let mut out = SeatSnapshot::zeroed();
        let result = snapshot_seat(
            &self.seats,
            &view,
            None,
            Trader { seat, owner: &key },
            &mut out,
        );
        never_refused_by_the_lists(&result);
        result.map(|()| out)
    }

    pub fn seat(&self, seat: u32) -> &Seat {
        &self.seats[seat as usize]
    }

    pub fn spot(&self, seat: u32, token: u8) -> TokenBalance {
        self.seat(seat).spot[usize::from(token)]
    }

    pub fn slot(&self, seat: u32, market: usize) -> PerpSlot {
        *self.seat(seat).slot(market).unwrap()
    }

    pub fn collateral(&self, seat: u32) -> i64 {
        self.seat(seat).collateral
    }

    /// The seat as the pool-aware valuation reads it: a seat of this world holds no
    /// overflow position.
    pub fn wide(&self, seat: u32) -> Wide {
        Wide::inline(*self.seat(seat))
    }

    pub fn equity(&self, seat: u32) -> i128 {
        self.wide(seat).equity(&self.risks()).unwrap()
    }

    pub fn initial_margin(&self, seat: u32) -> i128 {
        self.wide(seat).initial_margin(&self.risks()).unwrap()
    }

    pub fn maintenance_margin(&self, seat: u32) -> i128 {
        self.wide(seat).maintenance_margin(&self.risks()).unwrap()
    }

    pub fn is_liquidatable(&self, seat: u32, market: usize) -> bool {
        self.wide(seat)
            .is_liquidatable(&self.risks(), market, self.now)
            .unwrap()
    }

    /// RULES 13, everything the engine can see.
    pub fn check_invariants(&self) {
        let seat_count = self.seats.len();
        let mut open_orders = vec![[0u8; MARKETS]; seat_count];
        let mut locked = vec![[0u128; SPOT_TOKENS]; seat_count];
        let mut bid_lots = vec![[0u64; MARKETS]; seat_count];
        let mut ask_lots = vec![[0u64; MARKETS]; seat_count];

        for state in &self.markets {
            let params = &state.params;
            let id = usize::from(params.market_id);
            assert_eq!(state.book.market_id, params.market_id);
            let mut sequences = Vec::new();
            for side in [Side::Bid, Side::Ask] {
                let live = state.live(side);
                let all = match side {
                    Side::Bid => &state.bids,
                    Side::Ask => &state.asks,
                };
                assert!(all[live.len()..].iter().all(|o| *o == Order::zeroed()));
                for pair in live.windows(2) {
                    let (worse, better) = (&pair[0], &pair[1]);
                    match side {
                        Side::Bid => assert!(worse.price <= better.price, "bids sorted"),
                        Side::Ask => assert!(worse.price >= better.price, "asks sorted"),
                    }
                    if worse.price == better.price {
                        assert!(worse.sequence > better.sequence, "time priority");
                    }
                }
                for resting in live {
                    let owner = resting.seat as usize;
                    assert!(self.seats[owner].is_open());
                    assert!(resting.remaining > 0);
                    assert!(resting.price > 0);
                    assert_eq!(resting.price % params.tick, 0);
                    assert!(resting.sequence < state.book.next_order_seq);
                    let is_ask = resting.flags & ORDER_FLAG_ASK != 0;
                    assert_eq!(is_ask, side == Side::Ask);
                    sequences.push(resting.sequence);
                    open_orders[owner][id] += 1;
                    match (params.kind, side) {
                        (KIND_SPOT, Side::Bid) => {
                            let lock =
                                bid_lock(resting.price, resting.remaining, params.taker_fee_bps);
                            assert_eq!(u128::from(resting.locked), lock);
                            locked[owner][usize::from(params.quote_token)] += lock;
                        }
                        (KIND_SPOT, Side::Ask) => {
                            assert_eq!(resting.locked, 0);
                            locked[owner][usize::from(params.base_token)] +=
                                u128::from(resting.remaining) * u128::from(params.base_lot);
                        }
                        _ if resting.is_shared() => assert_eq!(resting.locked, 0),
                        (_, Side::Bid) => {
                            assert_eq!(resting.locked, 0);
                            bid_lots[owner][id] += resting.remaining;
                        }
                        (_, Side::Ask) => {
                            assert_eq!(resting.locked, 0);
                            ask_lots[owner][id] += resting.remaining;
                        }
                    }
                }
            }
            let unique = sequences.len();
            sequences.sort_unstable();
            sequences.dedup();
            assert_eq!(sequences.len(), unique, "order sequences are unique");
            let best_bid = state.live(Side::Bid).last().map(|o| o.price);
            let best_ask = state.live(Side::Ask).last().map(|o| o.price);
            if let (Some(bid), Some(ask)) = (best_bid, best_ask) {
                assert!(bid < ask, "the book never rests a crossing order");
            }
            let net: i128 = self
                .seats
                .iter()
                .map(|seat| i128::from(seat.slot(id).unwrap().base))
                .sum();
            assert_eq!(net, 0, "RULES 13.6 total long equals total short");
            let long: i128 = self
                .seats
                .iter()
                .map(|seat| i128::from(seat.slot(id).unwrap().base.max(0)))
                .sum();
            assert_eq!(i128::from(state.book.open_interest), long, "open interest");
        }

        let mut spot_total = [0u128; SPOT_TOKENS];
        let mut collateral_total = 0i128;
        let mut open = 0u32;
        let mut debt_of_flat_seats = 0u128;
        for (position, seat) in self.seats.iter().enumerate() {
            let flat = seat.perp.iter().all(|slot| slot.base == 0);
            if flat && seat.collateral < 0 {
                debt_of_flat_seats += u128::from(seat.collateral.unsigned_abs());
            }
            let collateral_size = seat.collateral.unsigned_abs();
            assert!(collateral_size <= BALANCE_CAP, "RULES 12 collateral cap");
            for balance in &seat.spot {
                let held = u128::from(balance.available) + u128::from(balance.locked);
                assert!(held <= u128::from(BALANCE_CAP), "RULES 12 balance cap");
            }
            if !seat.is_open() {
                let mut blank = Seat::zeroed();
                blank.version = seat.version;
                blank.next_free = seat.next_free;
                blank.seat_epoch = seat.seat_epoch;
                blank.set_generations(seat.generations()).unwrap();
                assert_eq!(*seat, blank, "a free seat holds nothing");
                continue;
            }
            assert_eq!(seat.next_free, 0, "an open seat is on no list");
            check_slots(seat);
            if position < RESERVED_SEATS {
                check_reserved_seat(seat);
            }
            open += 1;
            assert_eq!(
                seat.open_orders(),
                open_orders[position],
                "open order counts"
            );
            collateral_total += i128::from(seat.collateral);
            for (token, balance) in seat.spot.iter().enumerate() {
                assert_eq!(u128::from(balance.locked), locked[position][token], "locks");
                spot_total[token] += u128::from(balance.available) + u128::from(balance.locked);
            }
            for (id, slot) in seat.perp().iter().enumerate() {
                assert_eq!(slot.open_bid_lots, bid_lots[position][id], "open bid lots");
                assert_eq!(slot.open_ask_lots, ask_lots[position][id], "open ask lots");
                if slot.base == 0 {
                    assert_eq!(slot.quote, 0, "a flat position holds no quote");
                }
                let funding_index = self
                    .markets
                    .get(id)
                    .map(|state| state.book.funding_index)
                    .unwrap_or(0);
                let moved = i128::from(funding_index) - i128::from(slot.funding_checkpoint);
                let unpaid = i128::from(slot.base).wrapping_mul(moved);
                let settled_quote = i128::from(slot.quote).wrapping_sub(unpaid);
                collateral_total = collateral_total.wrapping_add(settled_quote);
            }
        }
        assert_eq!(open, self.header.open_seats);
        self.check_free_list();
        let recorded: u128 = self
            .markets
            .iter()
            .map(|state| u128::from(state.params.uncovered_shortfall))
            .sum();
        assert!(
            debt_of_flat_seats <= recorded,
            "RULES 13.9b: a seat with no position owes {debt_of_flat_seats}, recorded {recorded}"
        );
        assert_eq!(spot_total, self.custody_spot, "RULES 13.1 spot custody");
        assert_eq!(
            collateral_total, self.custody_collateral,
            "RULES 13.1 and 13.7 collateral custody"
        );
    }
}

impl World {
    /// RULES 12: every closed trader seat is on the free list exactly once, no open or
    /// reserved seat is, and the list is as long as the table has closed seats.
    pub fn check_free_list(&self) {
        let mut seen = vec![false; self.seats.len()];
        let mut length = 0usize;
        let mut link = self.header.free_head;
        while link != 0 {
            let at = link as usize - 1;
            assert!(at >= RESERVED_SEATS && at < self.seats.len(), "list index");
            assert!(!seen[at], "a seat is on the free list twice");
            assert!(
                !self.seats[at].is_open(),
                "an open seat is on the free list"
            );
            seen[at] = true;
            length += 1;
            link = u32::from(self.seats[at].next_free);
        }
        let closed = self
            .seats
            .iter()
            .skip(RESERVED_SEATS)
            .filter(|seat| !seat.is_open())
            .count();
        assert_eq!(length, closed, "free list length");
        for (at, seat) in self.seats.iter().enumerate().skip(RESERVED_SEATS) {
            assert_eq!(seat.is_open(), !seen[at], "a closed seat is on the list");
        }
    }
}

/// RULES 6: slots belong to a market by tag. At most one slot per market, an untagged
/// slot is zero, and no slot counts more orders than a market allows.
fn check_slots(seat: &Seat) {
    for (at, tag) in seat.slot_markets.iter().enumerate() {
        assert!(usize::from(*tag) <= MARKETS, "a tag names no market");
        if *tag == 0 {
            assert_eq!(seat.perp[at], PerpSlot::zeroed(), "an untagged slot holds");
            assert_eq!(seat.slot_orders[at], 0, "an untagged slot counts orders");
        } else {
            let twins = seat.slot_markets.iter().filter(|t| *t == tag).count();
            assert_eq!(twins, 1, "two slots for one market");
        }
        assert!(usize::from(seat.slot_orders[at]) <= MAX_OPEN_ORDERS);
    }
}

/// RULES 12a: the fee seat and the insurance seat only collect and pay. Neither ever
/// owes, holds a position, rests an order or has anything locked.
fn check_reserved_seat(seat: &Seat) {
    let access = (seat.maker_markets, seat.taker_markets, seat.blocked);
    assert_eq!(access, (0, 0, 0), "RULES 13.9c a reserved seat is listed");
    assert!(
        seat.collateral >= 0,
        "a reserved seat's collateral is negative"
    );
    for slot in &seat.perp {
        let flat = (
            slot.base,
            slot.quote,
            slot.open_bid_lots,
            slot.open_ask_lots,
        );
        assert_eq!(flat, (0, 0, 0, 0), "a reserved seat holds a position");
    }
    assert!(
        seat.slot_orders.iter().all(|n| *n == 0),
        "a reserved seat rests an order"
    );
    assert!(
        seat.spot.iter().all(|b| b.locked == 0),
        "a reserved seat has a lock"
    );
}

/// Where money sits, as the money table sorts it. Each seat counts collateral plus, per
/// position, its quote less the funding it has not settled, and each spot token available
/// plus locked: what `check_invariants` sums against custody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoneyClass {
    /// The trader seat the instruction acts for: the taker, the liquidator, the seat a
    /// deposit pays into or a withdrawal pays out of.
    Actor,
    /// The other trader seats it names: the makers of an order's fills, a liquidation's
    /// target, the seats a cover or a sweep reads.
    Named,
    /// Every other trader seat.
    Others,
    FeeSeat,
    Insurance,
    /// The tokens outside custody: a deposit debits it, a withdrawal credits it.
    Outside,
}

pub const MONEY_CLASSES: [MoneyClass; 6] = [
    MoneyClass::Actor,
    MoneyClass::Named,
    MoneyClass::Others,
    MoneyClass::FeeSeat,
    MoneyClass::Insurance,
    MoneyClass::Outside,
];

/// What an instruction may do to the shortfall the markets record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordMove {
    Kept,
    MayRise,
    MayFall,
}

/// One row of the money table: the classes an engine call may debit and credit.
pub struct MoneyRule {
    pub call: &'static str,
    pub debit: &'static [MoneyClass],
    pub credit: &'static [MoneyClass],
    pub record: RecordMove,
}

const fn money_rule(
    call: &'static str,
    debit: &'static [MoneyClass],
    credit: &'static [MoneyClass],
    record: RecordMove,
) -> MoneyRule {
    MoneyRule {
        call,
        debit,
        credit,
        record,
    }
}

/// Every engine call the test world makes, with where it may take money from and put it.
/// `docs/proof-map.md` shows the same table, and `proof_map.rs` holds the two equal.
pub static MONEY_TABLE: [MoneyRule; 21] = {
    use MoneyClass::{Actor, FeeSeat, Insurance, Named, Others, Outside};
    use RecordMove::{Kept, MayFall, MayRise};
    const TRADE: &[MoneyClass] = &[Actor, Named];
    const TAKEOVER_DEBITS: &[MoneyClass] = &[Actor, Named, FeeSeat, Insurance];
    const TAKEOVER_CREDITS: &[MoneyClass] = &[Actor, Named, Insurance];
    [
        money_rule("take_seat", &[], &[], Kept),
        money_rule("close_seat", &[], &[], Kept),
        money_rule("deposit", &[Outside], &[Actor, FeeSeat, Insurance], Kept),
        money_rule("withdraw", &[Actor], &[Outside], Kept),
        money_rule(
            "place_order_under",
            TRADE,
            &[Actor, Named, FeeSeat, Insurance],
            Kept,
        ),
        money_rule("cancel_order", &[], &[], Kept),
        money_rule("cancel_all", &[], &[], Kept),
        money_rule("set_seat_access", &[], &[], Kept),
        money_rule("set_market_access", &[], &[], Kept),
        money_rule("update_funding", &[Others], &[Others], Kept),
        money_rule("liquidate", TAKEOVER_DEBITS, TAKEOVER_CREDITS, MayRise),
        money_rule(
            "liquidate_range",
            TAKEOVER_DEBITS,
            TAKEOVER_CREDITS,
            MayRise,
        ),
        money_rule("cover_shortfall", &[FeeSeat, Insurance], &[Named], MayFall),
        money_rule(
            "cover_shortfall_range",
            &[FeeSeat, Insurance],
            &[Named],
            MayFall,
        ),
        money_rule("reconcile_shortfall", &[], &[], MayFall),
        money_rule("resume_market", &[], &[], Kept),
        money_rule("move_fees_to_insurance", &[FeeSeat], &[Insurance], Kept),
        money_rule("collect_fees", &[FeeSeat], &[Outside], Kept),
        money_rule("publish_price", &[], &[], Kept),
        money_rule("reset_price", &[], &[], Kept),
        money_rule("sync_source", &[], &[], Kept),
    ]
};

fn money_rule_of(call: &str) -> &'static MoneyRule {
    MONEY_TABLE
        .iter()
        .find(|rule| rule.call == call)
        .unwrap_or_else(|| panic!("the money table has no row for {call}"))
}

/// The other trader seats an instruction names.
pub enum NamedSeats {
    Seats(Vec<u32>),
    /// The makers of the fills the call left in `World::fills`.
    Makers,
}

/// The seats an instruction acts for and names, which the money table sorts seats by.
pub struct Parties {
    pub actor: Option<u32>,
    pub named: NamedSeats,
}

impl Parties {
    pub fn none() -> Parties {
        Parties {
            actor: None,
            named: NamedSeats::Seats(Vec::new()),
        }
    }

    pub fn actor(seat: u32) -> Parties {
        Parties {
            actor: Some(seat),
            named: NamedSeats::Seats(Vec::new()),
        }
    }
}

/// Collateral first, then each spot token.
const MONEY_ASSETS: usize = 1 + SPOT_TOKENS;

/// Every seat's money per asset, what is outside custody per asset, and the shortfall the
/// markets record, at one moment.
pub struct MoneyHeld {
    seats: Vec<[i128; MONEY_ASSETS]>,
    outside: [i128; MONEY_ASSETS],
    recorded: u128,
}

impl World {
    /// `None` when a sum passes `i128`, which only the fuzz tests' amounts reach.
    pub fn money_held(&self) -> Option<MoneyHeld> {
        let seats = self
            .seats
            .iter()
            .map(|seat| self.seat_money(seat))
            .collect::<Option<Vec<_>>>()?;
        let mut outside = [0i128; MONEY_ASSETS];
        outside[0] = self.custody_collateral.checked_neg()?;
        for (token, held) in self.custody_spot.iter().enumerate() {
            outside[1 + token] = i128::try_from(*held).ok()?.checked_neg()?;
        }
        let recorded = self
            .markets
            .iter()
            .map(|state| u128::from(state.params.uncovered_shortfall))
            .sum();
        Some(MoneyHeld {
            seats,
            outside,
            recorded,
        })
    }

    fn seat_money(&self, seat: &Seat) -> Option<[i128; MONEY_ASSETS]> {
        let mut held = [0i128; MONEY_ASSETS];
        held[0] = i128::from(seat.collateral);
        for (id, slot) in seat.perp().iter().enumerate() {
            let index = self
                .markets
                .get(id)
                .map_or(0, |state| state.book.funding_index);
            let moved = i128::from(index) - i128::from(slot.funding_checkpoint);
            let unpaid = i128::from(slot.base).checked_mul(moved)?;
            let settled = i128::from(slot.quote).checked_sub(unpaid)?;
            held[0] = held[0].checked_add(settled)?;
        }
        for (token, balance) in seat.spot.iter().enumerate() {
            held[1 + token] = i128::from(balance.available) + i128::from(balance.locked);
        }
        Some(held)
    }

    /// The money table's row for `call`: from `before` to now, per asset, every class
    /// that lost money may be debited, every class that gained may be credited, debits
    /// equal credits, and the recorded shortfall moved only as the row allows.
    pub fn check_money_moves(&self, call: &str, parties: &Parties, before: Option<&MoneyHeld>) {
        let rule = money_rule_of(call);
        let (Some(before), Some(after)) = (before, self.money_held()) else {
            return;
        };
        let named: Vec<u32> = match &parties.named {
            NamedSeats::Seats(seats) => seats.clone(),
            NamedSeats::Makers => self.fills.as_slice().iter().map(|f| f.maker_seat).collect(),
        };
        let class_of = |seat: u32| match seat {
            FEE_SEAT => MoneyClass::FeeSeat,
            INSURANCE_SEAT => MoneyClass::Insurance,
            _ if parties.actor == Some(seat) => MoneyClass::Actor,
            _ if named.contains(&seat) => MoneyClass::Named,
            _ => MoneyClass::Others,
        };
        for asset in 0..MONEY_ASSETS {
            let mut moved = [0i128; MONEY_CLASSES.len()];
            let pairs = before.seats.iter().zip(&after.seats).enumerate();
            for (seat, (old, new)) in pairs {
                let class = class_of(seat as u32) as usize;
                let change = new[asset].checked_sub(old[asset]);
                let Some(sum) = change.and_then(|change| moved[class].checked_add(change)) else {
                    return;
                };
                moved[class] = sum;
            }
            let outside = MoneyClass::Outside as usize;
            moved[outside] = after.outside[asset] - before.outside[asset];
            for class in MONEY_CLASSES {
                let change = moved[class as usize];
                assert!(
                    change >= 0 || rule.debit.contains(&class),
                    "{call} debited {class:?} by {} (asset {asset})",
                    -change
                );
                assert!(
                    change <= 0 || rule.credit.contains(&class),
                    "{call} credited {class:?} by {change} (asset {asset})"
                );
            }
            let net = moved.iter().try_fold(0i128, |sum, m| sum.checked_add(*m));
            assert_eq!(net, Some(0), "{call}: debits equal credits (asset {asset})");
        }
        let (old, new) = (before.recorded, after.recorded);
        let allowed = match rule.record {
            RecordMove::Kept => new == old,
            RecordMove::MayRise => new >= old,
            RecordMove::MayFall => new <= old,
        };
        assert!(
            allowed,
            "{call} moved the recorded shortfall from {old} to {new}"
        );
    }

    /// The seats a range call reads: `start` and up to `count` after it, within the table.
    fn seats_from(&self, start: u32, count: u16) -> Vec<u32> {
        let end = start
            .saturating_add(u32::from(count))
            .min(self.seats.len() as u32);
        (start..end).collect()
    }
}

/// The three refusals that come from the access lists (RULES 3a).
pub const ACCESS_ERRORS: [EngineError; 3] = [
    EngineError::SeatBlocked,
    EngineError::MakerNotListed,
    EngineError::TakerNotListed,
];

/// RULES 13.9e: the lists never refuse a cancel, a reduce-only order, a deposit, a
/// withdrawal, a sync or a close.
pub fn never_refused_by_the_lists<T>(result: &EngineResult<T>) {
    if let Err(error) = result {
        assert!(
            !ACCESS_ERRORS.contains(error),
            "RULES 13.9e the lists refused an exit: {error:?}"
        );
    }
}
