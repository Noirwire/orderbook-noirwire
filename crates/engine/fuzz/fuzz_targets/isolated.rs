//! Decodes the input into a world with the pool and the sidecar, three traders, a maker,
//! a keeper and an insurance seat, perhaps the first trader holding a position in isolated
//! margin from the start, then a list of steps: a margin mode change, a move in
//! or out of a bucket, a trade opened or closed, a move of a mark, a liquidation and a
//! cover under a group room the input picks, and a deposit to the insurance seat
//! (`docs/next-layout/02-money-margin-and-liquidation.md`, section 4).
//!
//! Checked after every step: money is conserved across collateral, buckets and positions;
//! a refused call changes nothing; a move shifts exactly its amount between collateral and
//! the bucket; trading or a liquidation on a market held in isolated margin never takes
//! from the trader's collateral; and the insurance seat pays no more than the room it was
//! given.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

const MARKETS_HERE: usize = 2;
const TRADERS: u32 = 3;

struct Iso {
    w: World,
    first: u32,
    maker: u32,
    liquidator: u32,
}

fn stage(input: &mut Input) -> Iso {
    let penalty = input.within(0, 190) as u16;
    let share = input.within(0, 10_000) as u16;
    let markets = (0..MARKETS_HERE as u8)
        .map(|id| perp(id, penalty, share))
        .collect();
    let seats = RESERVED_SEATS + TRADERS as usize + 2;
    let mut w = World::new(seats, markets);
    w.sidecar = Some(Sidecar::new(seats));
    let maker = w.funded(PLENTY);
    let liquidator = w.funded(PLENTY);
    let first = w.funded(input.within(0, 5_000));
    for _ in 1..TRADERS {
        let collateral = input.within(0, 5_000);
        w.funded(collateral);
    }
    let insurance = input.within(0, 3_000);
    w.deposit(INSURANCE_SEAT, insurance);
    if input.flag() {
        let market = usize::from(input.byte()) % MARKETS_HERE;
        let _ = set_mode(&mut w, first, market, true);
        let _ = move_cash(&mut w, first, market, input.within(1, 2_000) as i64, true);
        let lots = input.within(1, 10);
        if input.flag() {
            w.trade(market, first, maker, lots);
        } else {
            w.trade(market, maker, first, lots);
        }
    }
    w.check_conserved();
    Iso {
        w,
        first,
        maker,
        liquidator,
    }
}

fn is_isolated(w: &World, seat: u32, market: usize) -> bool {
    matches!(w.wide(seat).isolated_slot(market), Ok(Some(_)))
}

fn collateral(w: &World, seat: u32) -> i64 {
    w.seats[seat as usize].collateral
}

fn base(w: &World, seat: u32, market: usize) -> i64 {
    w.wide(seat).slot(market).map_or(0, |slot| slot.base)
}

fn set_mode(w: &mut World, seat: u32, market: usize, isolated: bool) -> EngineResult<()> {
    let key = w.keys[seat as usize];
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let trader = Trader { seat, owner: &key };
    set_margin_mode(&mut ledger, store.as_mut(), trader, market as u8, isolated)
}

fn move_cash(
    w: &mut World,
    seat: u32,
    market: usize,
    amount: i64,
    open: bool,
) -> EngineResult<i64> {
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.keys[seat as usize];
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let trader = Trader { seat, owner: &key };
    move_isolated(
        &mut ledger,
        store.as_mut(),
        &env,
        trader,
        market as u8,
        amount,
        open,
    )
}

fn cover(w: &mut World, seat: u32, market: usize, room: Option<u64>) -> EngineResult<CoverTally> {
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut store = w.sidecar.as_mut().map(Sidecar::store);
    let params = &mut w.markets[market].params;
    cover_shortfall_with(&mut ledger, params, store.as_mut(), seat, room)
}

fn step(iso: &mut Iso, input: &mut Input) {
    let seat = iso.first + u32::from(input.byte()) % TRADERS;
    let market = usize::from(input.byte()) % MARKETS_HERE;
    let isolated = is_isolated(&iso.w, seat, market);
    let (bytes, held, insurance) = (iso.w.bytes(), collateral(&iso.w, seat), iso.w.insurance());
    let cash = iso.w.wide(seat).bucket_cash(market).unwrap();
    let w = &mut iso.w;
    let refused = match input.byte() % 8 {
        0 => {
            let wanted = input.flag();
            let done = set_mode(w, seat, market, wanted);
            if done.is_ok() {
                let changed = is_isolated(w, seat, market) == wanted;
                assert!(changed, "the mode did not change");
                let returned = if isolated && !wanted { cash } else { 0 };
                let kept = collateral(w, seat) == held + returned;
                assert!(kept, "a mode change moved money");
            }
            done.is_err()
        }
        1 => {
            let amount = input.within(1, 2_000) as i64 * if input.flag() { 1 } else { -1 };
            let done = move_cash(w, seat, market, amount, input.flag());
            if let Ok(after) = done {
                assert!(after == cash + amount, "the bucket moved by another amount");
                let moved = collateral(w, seat) == held - amount;
                assert!(moved, "collateral moved by another amount");
            }
            done.is_err()
        }
        2 | 3 => {
            let lots = input.within(1, 10);
            let long = match base(w, seat, market) {
                0 => input.flag(),
                held_base => held_base < 0,
            };
            let maker = iso.maker;
            if long {
                w.trade(market, seat, maker, lots);
            } else {
                w.trade(market, maker, seat, lots);
            }
            if isolated {
                let kept = collateral(w, seat) >= held;
                assert!(kept, "an isolated trade took collateral");
            }
            false
        }
        4 => {
            let mark = 10 * input.within(30, 200);
            w.set_mark(market, mark);
            false
        }
        5 => {
            let rules = LossRules {
                insurance_room: input.room(),
                ..LossRules::default()
            };
            match w.liquidate(market, iso.liquidator, seat, &rules) {
                Ok((_, tally)) => {
                    w.check_room(insurance, tally.insurance_spent, rules.insurance_room);
                    if isolated {
                        let now = collateral(w, seat);
                        assert!(now >= held, "an isolated liquidation took collateral");
                    }
                    false
                }
                Err(_) => true,
            }
        }
        6 => {
            let room = input.room();
            match cover(w, seat, market, room) {
                Ok(tally) => {
                    let fell = insurance - w.insurance();
                    let counted = fell == i128::from(tally.insurance_spent);
                    assert!(counted, "the cover miscounted");
                    w.check_room(insurance, tally.insurance_spent, room);
                    false
                }
                Err(_) => true,
            }
        }
        _ => {
            let amount = input.within(0, 3_000);
            w.deposit(INSURANCE_SEAT, amount);
            false
        }
    };
    if refused {
        assert!(bytes == w.bytes(), "a refused call changed state");
    }
    w.check_conserved();
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut iso = stage(&mut input);
    for _ in 0..24 {
        if input.0.is_empty() {
            break;
        }
        step(&mut iso, &mut input);
    }
});
