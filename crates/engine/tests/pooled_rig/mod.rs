//! A world of perp markets with the sidecar rows and the pool pages, driven through the
//! engine's public calls. Every call checks that a refusal left every byte as it was.

#![allow(dead_code)]

use super::common::*;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::*;

pub struct Rig {
    pub w: World,
    pub rows: Vec<u8>,
    pub pages: Vec<Vec<u64>>,
    pub undo: Vec<BodyUndo>,
    /// The wait bits every call writes into the seats it touches; none leaves the store
    /// without them.
    pub waits: Option<GroupWaits>,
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
    OverflowStore::new(rows, pages, undo).unwrap()
}

pub fn risks_of(w: &World) -> Vec<MarketRisk> {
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

impl Rig {
    pub fn new(seats: usize, book: usize, markets: &[MarketParams]) -> Rig {
        let mut w = World::new(seats, book);
        for params in markets {
            w.add_market(*params);
        }
        Rig {
            w,
            rows: vec![0; seats * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(64)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            waits: Some(GroupWaits::known(0)),
        }
    }

    pub fn funded(&mut self, amount: u64) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let free = ledger.header.free_head as u8;
        let key = [100u8.wrapping_add(free); 32];
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        self.deposit(seat, amount);
        seat
    }

    pub fn deposit(&mut self, seat: u32, amount: u64) {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
        self.w.custody_collateral += i128::from(amount);
    }

    pub fn set_mark(&mut self, market: usize, price: u64) {
        let now = self.w.now;
        self.w.markets[market].price = Price {
            price,
            publish_time: now,
            accepted_at: now,
        };
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut bytes = self.w.bytes();
        bytes.extend_from_slice(&self.rows);
        for page in &self.pages {
            bytes.extend_from_slice(bytemuck::cast_slice(page));
        }
        bytes
    }

    fn guarded<T>(
        &mut self,
        call: impl FnOnce(&mut World, &mut OverflowStore<'_>) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let before = self.snapshot();
        let result = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            if let Some(waits) = self.waits {
                store.set_group_waits(waits);
            }
            call(&mut self.w, &mut store)
        };
        if result.is_err() {
            assert!(before == self.snapshot(), "a refused call changed state");
        }
        result
    }

    pub fn place(
        &mut self,
        market: usize,
        seat: u32,
        order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_order_under(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                &order,
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                &mut w.fills,
            )
        })
    }

    pub fn place_shared(
        &mut self,
        market: usize,
        seat: u32,
        order: NewOrder,
    ) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_shared_order(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                &order,
                SharedLimits { show_cap: u64::MAX },
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                &mut w.fills,
            )
        })
    }

    pub fn cancel(&mut self, market: usize, seat: u32, order_seq: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cancel_order(
                &mut ledger,
                &mut view,
                Some(store),
                Trader { seat, owner: &key },
                order_seq,
            )
        })
    }

    pub fn mode(&mut self, seat: u32, market: usize, isolated: bool) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            set_margin_mode(
                &mut ledger,
                Some(store),
                Trader { seat, owner: &key },
                market as u8,
                isolated,
            )
        })
    }

    pub fn move_bucket(&mut self, seat: u32, market: usize, amount: i64) -> EngineResult<i64> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            move_isolated(
                &mut ledger,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                market as u8,
                amount,
                true,
            )
        })
    }

    pub fn liquidate(
        &mut self,
        market: usize,
        liquidator: u32,
        target: u32,
    ) -> EngineResult<LiquidationOutcome> {
        let key = self.w.key(liquidator);
        let held = self.wide(target).slot(market).map(|slot| slot.base);
        let short = held.unwrap_or(0) < 0;
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            liquidate(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader {
                    seat: liquidator,
                    owner: &key,
                },
                &request,
            )
        })
    }

    pub fn withdraw(&mut self, seat: u32, amount: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            withdraw(
                &mut ledger,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                Asset::Collateral,
                amount,
            )?;
            w.custody_collateral -= i128::from(amount);
            Ok(())
        })
    }

    /// A collateral withdrawal under `hold`.
    pub fn withdraw_held(&mut self, seat: u32, amount: u64, hold: &Hold<'_>) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            withdraw_held(
                &mut ledger,
                Some(store),
                &env,
                Trader { seat, owner: &key },
                Asset::Collateral,
                amount,
                hold,
            )?;
            w.custody_collateral -= i128::from(amount);
            Ok(())
        })
    }

    /// A sweep of `count` seats from `start` on `market` by `liquidator`, any size at any
    /// price.
    pub fn liquidate_range(
        &mut self,
        market: usize,
        liquidator: u32,
        start: u32,
        count: u16,
    ) -> EngineResult<RangeOutcome> {
        let key = self.w.key(liquidator);
        let request = RangeRequest {
            start,
            count,
            size: u64::MAX,
            worst_price: u64::MAX,
            max_takeovers: u8::MAX,
        };
        self.guarded(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            liquidate_range(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                Trader {
                    seat: liquidator,
                    owner: &key,
                },
                &request,
            )
        })
    }

    /// Settles `seat` on the wound-down `market` at `wind_down.price`.
    pub fn settle(
        &mut self,
        market: usize,
        wind_down: &mut WindDown,
        seat: u32,
    ) -> EngineResult<WindDownSettlement> {
        self.guarded(|w, store| {
            let mut view = w.markets[market].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            settle_wound_down(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                wind_down,
                seat,
                None,
            )?
        })
    }

    pub fn cover(&mut self, market: usize, seat: u32) -> EngineResult<u64> {
        self.guarded(|w, store| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cover_shortfall(
                &mut ledger,
                &mut w.markets[market].params,
                Some(store),
                seat,
            )
        })
    }

    pub fn house_lots(&mut self, record: HouseSeat, market: usize) -> i64 {
        let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        house_lots(&self.w.seats, Some(&store), record, market as u8).unwrap()
    }

    pub fn wide(&self, seat: u32) -> Wide {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let stored = self.w.seats[seat as usize];
        Wide {
            overflow: store.load(seat, &stored).unwrap(),
            ..Wide::inline(stored)
        }
    }

    pub fn open_seats(&self) -> Vec<u32> {
        (0..self.w.seats.len() as u32)
            .filter(|seat| self.w.seats[*seat as usize].is_open())
            .collect()
    }

    /// Custody against every seat's collateral, bucket cash and positions net of unpaid
    /// funding, and each market's longs against its shorts.
    pub fn check_money(&self) {
        let mut money = 0i128;
        let mut net = vec![0i128; self.w.markets.len()];
        for seat in self.open_seats() {
            let wide = self.wide(seat);
            money += i128::from(wide.seat.collateral);
            money += wide
                .overflow
                .cash
                .iter()
                .map(|cash| i128::from(*cash))
                .sum::<i128>();
            for (market, slot) in wide.positions() {
                let index = self.w.markets[market].book.funding_index;
                let unpaid = i128::from(slot.base) * i128::from(index - slot.funding_checkpoint);
                money += i128::from(slot.quote) - unpaid;
                net[market] += i128::from(slot.base);
            }
        }
        assert_eq!(money, self.w.custody_collateral, "custody");
        assert!(net.iter().all(|lots| *lots == 0), "longs equal shorts");
    }
}
