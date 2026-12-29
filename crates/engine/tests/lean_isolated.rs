//! Isolated margin against the Lean model of it. The model is an executable that reads one
//! operation per line from stdin and answers each with its result, then the account on a
//! second line (protocol at the top of `lean/IsolatedMain.lean`).
//!
//! The engine side is a world of three perp markets with the sidecar rows and pool pages:
//! the trader holds market `ISO` in isolated margin and a position on `CROSS` in cross
//! margin, a maker and a second trader with plenty trade against it, and market `FLAG`,
//! which nobody holds, carries the shortfall and incident holds a move into the bucket
//! reads. The model starts from the engine's account (`acct`) once the trader's cross
//! position is open, and its `world` is every other seat's money and every seat's quotes
//! together, which the engine conserves.
//!
//! The model's own operations go to the engine's: `fund` and `remove` to `move_isolated`,
//! `cover` to `cover_shortfall`, `join` to `set_margin_mode` back to cross. Everything else
//! is a real call on the markets: the trader's fills on `ISO` as taker or maker, resting
//! orders and cancels, mark moves, a liquidation of the trader by the maker, and the second
//! trader's fills on `CROSS`, whose taker fees fill the fee seat. The test reads what such a
//! call moved and sends it as the model's operations: the fee seat's gain as `fee`, the rest
//! of the bucket's change as `trade` with the slot after it, `shortfall` after a
//! liquidation, and `close` when the slot went from in use to flat and idle. That split
//! holds by construction; the checks are the rest of the account: collateral moving only by
//! a close, a close returning all of the bucket's positive cash, the insurance and fee seats
//! paying a shortfall as the model splits it, the record, and the total.
//!
//! The markets pay no funding and give the insurance seat no share of a fee or a penalty:
//! the model has no operation that pays into the insurance seat.
//!
//! Not covered: a bucket on a pooled slot, exits, a room on what insurance pays, a
//! dislocated mark on `ISO`, and a market going back into isolated margin after `join`
//! (the model has no operation for it).
//!
//! The test is ignored so a plain `cargo test` needs no Lean; `make lean` builds the model
//! and runs it with `NOIRWIRE_LEAN_ISOLATED` set to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::{ioc, ledger, limit, perp_params, sha, World};
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_ISOLATED";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_isolated.txt";
const CASES: u32 = 500;
const ISO: usize = 0;
const CROSS: usize = 1;
const FLAG: usize = 2;
const PRICE: u64 = 100;
const PLENTY: u64 = 100_000_000;
const SEATS: usize = 8;

/// Five times leverage, a 10 bps taker fee, no funding, nothing to the insurance seat.
fn params(id: usize) -> MarketParams {
    let mut params = perp_params(u8::try_from(id).unwrap());
    params.im_bps = 2_000;
    params.mm_bps = 500;
    params.taker_fee_bps = 10;
    params.funding_cap_bps = 0;
    params.band_bps = 1_500;
    params.liq_insurance_share_bps = 0;
    params.fee_insurance_share_bps = 0;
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
    store.set_group_waits(GroupWaits::known(0));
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

fn bit(flag: bool) -> u8 {
    u8::from(flag)
}

/// The model's name for an engine refusal.
fn refusal(error: &EngineError) -> Option<&'static str> {
    Some(match error {
        EngineError::ZeroAmount => "zero_amount",
        EngineError::NotIsolated => "not_isolated",
        EngineError::IsolatedInflowClosed => "inflow_closed",
        EngineError::ShortfallOutstanding => "shortfall_outstanding",
        EngineError::OracleIncident => "oracle_incident",
        EngineError::InsufficientCollateral => "insufficient_collateral",
        EngineError::InsufficientMargin => "insufficient_margin",
        EngineError::IsolatedBucketShort => "bucket_short",
        EngineError::StalePrice => "stale_price",
        EngineError::MarginModeLocked => "margin_mode_locked",
        EngineError::IsolatedDebtOutstanding => "debt_outstanding",
        _ => return None,
    })
}

fn answer<T>(result: EngineResult<T>) -> Result<String, String> {
    match result {
        Ok(_) => Ok("ok".into()),
        Err(error) => refusal(&error)
            .map(|name| format!("refused {name}"))
            .ok_or_else(|| {
                format!("the engine refused {error:?}, which the model has no name for")
            }),
    }
}

/// The trader's account as the model holds it; `value` and `req` are of the `ISO` slot,
/// `req` times 10,000.
#[derive(Clone, Copy, Debug)]
struct Account {
    collateral: i64,
    cash: i64,
    in_use: bool,
    value: i128,
    req: i128,
    insurance: i64,
    fees: i64,
    world: i128,
    recorded: u64,
    isolated: bool,
}

impl Account {
    fn state_line(&self) -> String {
        let total = i128::from(self.collateral)
            + i128::from(self.cash)
            + i128::from(self.insurance)
            + i128::from(self.fees)
            + self.world;
        format!(
            "state {} {} {} {} {} {} {} {} {total}",
            self.collateral,
            self.cash,
            bit(self.in_use),
            self.insurance,
            self.fees,
            self.world,
            self.recorded,
            bit(self.isolated)
        )
    }

    fn slot_line(&self) -> String {
        format!("{} {} {}", bit(self.in_use), self.value, self.req)
    }
}

#[derive(Clone, Copy, Debug)]
struct Setup {
    collateral: u64,
    /// The trader's cross position on `CROSS`, long when positive.
    cross: i64,
    cross_mark: u64,
    insurance: u64,
    fees: u64,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Fund {
        amount: i64,
        inflow: bool,
        shortfall: bool,
        incident: bool,
    },
    /// A fund of what the bucket owes, or 1.
    Repay,
    Remove {
        amount: i64,
        stale: bool,
    },
    /// The trader takes `lots` on `ISO` at the mark from a resting order of the maker.
    Take(Side, u64),
    /// The trader rests `lots` on `ISO` this far from the mark.
    Rest(Side, u64, u64),
    Cancel,
    Mark(u64),
    Liquidate,
    /// The second trader buys this many lots on `CROSS` from the maker, paying the fee.
    OtherFee(u64),
    Cover,
    Join,
}

struct Rig {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    trader: u32,
    maker: u32,
    other: u32,
    world0: i128,
}

impl Rig {
    fn new(setup: &Setup) -> Rig {
        let mut w = World::new(SEATS, 8);
        for id in [ISO, CROSS, FLAG] {
            w.add_market(params(id));
        }
        let mut rig = Rig {
            w,
            rows: vec![0; SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page(64)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            trader: 0,
            maker: 0,
            other: 0,
            world0: 0,
        };
        for market in [ISO, CROSS, FLAG] {
            rig.set_price(market, PRICE, true);
        }
        rig.maker = rig.funded(PLENTY);
        rig.other = rig.funded(PLENTY);
        rig.trader = rig.funded(setup.collateral);
        rig.deposit(INSURANCE_SEAT, setup.insurance);
        rig.deposit(FEE_SEAT, setup.fees);
        if setup.cross != 0 {
            let side = if setup.cross > 0 {
                Side::Bid
            } else {
                Side::Ask
            };
            rig.take(CROSS, rig.trader, side, setup.cross.unsigned_abs());
        }
        rig.set_price(CROSS, setup.cross_mark, true);
        rig.mode(true).unwrap();
        let start = rig.account();
        rig.world0 = start.world;
        rig
    }

    fn with<T>(
        &mut self,
        call: impl FnOnce(&mut World, &mut OverflowStore<'_>) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        call(&mut self.w, &mut store)
    }

    fn deposit(&mut self, seat: u32, amount: u64) {
        if amount > 0 {
            let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
            deposit(&mut ledger, seat, Asset::Collateral, amount).unwrap();
            self.w.custody_collateral += i128::from(amount);
        }
    }

    fn funded(&mut self, amount: u64) -> u32 {
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let free = ledger.header.free_head as u8;
        let key = [100u8.wrapping_add(free); 32];
        let seat = take_seat(&mut ledger, &key).unwrap();
        self.w.keys[seat as usize] = key;
        self.deposit(seat, amount);
        seat
    }

    fn set_price(&mut self, market: usize, price: u64, fresh: bool) {
        let now = self.w.now;
        let age = self.w.markets[market].params.max_price_age;
        let publish_time = if fresh { now } else { now - age - 1 };
        self.w.markets[market].price = Price {
            price,
            publish_time,
            accepted_at: publish_time,
        };
    }

    fn mark(&self, market: usize) -> u64 {
        self.w.markets[market].price.price
    }

    fn mode(&mut self, isolated: bool) -> EngineResult<()> {
        let (seat, key) = (self.trader, self.w.key(self.trader));
        self.with(|w, store| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let trader = Trader { seat, owner: &key };
            set_margin_mode(&mut ledger, Some(store), trader, ISO as u8, isolated)
        })
    }

    fn move_isolated(&mut self, amount: i64, inflow_open: bool) -> EngineResult<i64> {
        let (seat, key) = (self.trader, self.w.key(self.trader));
        self.with(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let trader = Trader { seat, owner: &key };
            move_isolated(
                &mut ledger,
                Some(store),
                &env,
                trader,
                ISO as u8,
                amount,
                inflow_open,
            )
        })
    }

    fn cover(&mut self) -> EngineResult<u64> {
        let seat = self.trader;
        self.with(|w, store| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            cover_shortfall(&mut ledger, &mut w.markets[ISO].params, Some(store), seat)
        })
    }

    fn place(&mut self, market: usize, seat: u32, order: NewOrder) -> EngineResult<PlaceOutcome> {
        let key = self.w.key(seat);
        self.with(|w, store| {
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

    fn cancel_all(&mut self, market: usize, seat: u32) {
        let key = self.w.key(seat);
        for side in [Side::Bid, Side::Ask] {
            let resting = self.w.markets[market].resting(side);
            for order in resting.iter().filter(|order| order.seat == seat) {
                self.with(|w, store| {
                    let mut view = w.markets[market].as_mut();
                    let mut ledger = ledger(&mut w.header, &mut w.seats);
                    let trader = Trader { seat, owner: &key };
                    cancel_order(&mut ledger, &mut view, Some(store), trader, order.sequence)
                })
                .unwrap();
            }
        }
    }

    /// `taker` takes `lots` on `market` at the mark from a resting order of the maker, whose
    /// leftover is cancelled.
    fn take(&mut self, market: usize, taker: u32, side: Side, lots: u64) {
        let price = self.mark(market);
        let resting = match side {
            Side::Bid => Side::Ask,
            Side::Ask => Side::Bid,
        };
        if self
            .place(market, self.maker, limit(resting, price, lots))
            .is_ok()
        {
            let _ = self.place(market, taker, ioc(side, price, lots));
        }
        self.cancel_all(market, self.maker);
    }

    /// The maker liquidates the trader on `ISO`; whether it took a position.
    fn liquidate(&mut self) -> bool {
        let (target, seat) = (self.trader, self.maker);
        let key = self.w.key(seat);
        let short = self.wide(target).slot(ISO).is_ok_and(|slot| slot.base < 0);
        let request = LiquidationRequest {
            target,
            size: u64::MAX,
            worst_price: if short { 0 } else { u64::MAX },
        };
        let outcome = self.with(|w, store| {
            let risks = risks_of(w);
            let env = env_of(w.now, &risks);
            let mut view = w.markets[ISO].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            let liquidator = Trader { seat, owner: &key };
            liquidate(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(store),
                &env,
                liquidator,
                &request,
            )
        });
        outcome.is_ok_and(|outcome| outcome.status == LiquidationStatus::Liquidated)
    }

    fn wide(&self, seat: u32) -> Wide {
        let mut rows = self.rows.clone();
        let mut pages = self.pages.clone();
        let mut undo = self.undo.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let stored = self.w.seats[seat as usize];
        let overflow = store.load(seat, &stored).unwrap();
        Wide {
            overflow,
            ..Wide::inline(stored)
        }
    }

    /// Every open seat's collateral, bucket cash and quotes.
    fn money(&self) -> i128 {
        let open = (0..self.w.seats.len()).filter(|at| self.w.seats[*at].is_open());
        open.map(|at| {
            let wide = self.wide(u32::try_from(at).unwrap());
            let cash: i128 = wide
                .overflow
                .cash
                .iter()
                .map(|cash| i128::from(*cash))
                .sum();
            let quotes: i128 = wide
                .positions()
                .map(|(_, slot)| i128::from(slot.quote))
                .sum();
            i128::from(wide.seat.collateral) + cash + quotes
        })
        .sum()
    }

    /// The value and the initial requirement times 10,000 of `slot` on `market`.
    fn priced(&self, market: usize, slot: &PerpSlot) -> (i128, i128) {
        let mark = i128::from(self.mark(market));
        let im = i128::from(self.w.markets[market].params.im_bps);
        let base = i128::from(slot.base);
        let long = base + i128::from(slot.open_bid_lots);
        let short = i128::from(slot.open_ask_lots) - base;
        let worst = long.max(short).max(0);
        (base * mark + i128::from(slot.quote), worst * mark * im)
    }

    fn account(&self) -> Account {
        let wide = self.wide(self.trader);
        let slot = wide.isolated_slot(ISO).unwrap();
        let (in_use, (value, req)) = match slot {
            Some(at) => (
                !wide.seat.slot_is_empty(at),
                self.priced(ISO, &wide.seat.perp[at]),
            ),
            None => (false, (0, 0)),
        };
        let collateral = wide.seat.collateral;
        let cash = wide.bucket_cash(ISO).unwrap();
        let insurance = self.w.seats[INSURANCE_SEAT as usize].collateral;
        let fees = self.w.seats[FEE_SEAT as usize].collateral;
        let mine = i128::from(collateral) + i128::from(cash);
        let theirs = i128::from(insurance) + i128::from(fees);
        Account {
            collateral,
            cash,
            in_use,
            value,
            req,
            insurance,
            fees,
            world: self.money() - mine - theirs - self.world0,
            recorded: self.w.markets[ISO].params.uncovered_shortfall,
            isolated: slot.is_some(),
        }
    }

    fn acct_line(&self) -> String {
        let a = self.account();
        let wide = self.wide(self.trader);
        let (cross_value, cross_req) = match wide.seat.slot_index(CROSS) {
            Some(at) => self.priced(CROSS, &wide.seat.perp[at]),
            None => (0, 0),
        };
        format!(
            "acct {} {} {} {cross_value} {cross_req} {} {} {} {}",
            a.collateral,
            a.cash,
            a.slot_line(),
            a.insurance,
            a.fees,
            a.recorded,
            bit(a.isolated)
        )
    }
}

/// What a call on the markets moved, as the model's operations: the fee seat's gain as a
/// fee from the bucket, the rest of the bucket's change, what the insurance and fee seats
/// paid into it and what a close returned as one trade, then the shortfall of a
/// liquidation that took a position, and the close. A liquidation the engine refuses sends
/// no `shortfall`: the model's operation is the end of one that happened, and sent again on
/// a flat bucket in debt it would record the debt twice.
fn settled(before: &Account, after: &Account, liquidation: bool) -> Result<Vec<String>, String> {
    let paid_insurance = before.insurance - after.insurance;
    let gained = after.fees - before.fees;
    if paid_insurance < 0 || (!liquidation && (paid_insurance != 0 || gained < 0)) {
        return Err(format!(
            "the insurance or fee seat moved the wrong way: {before:?} {after:?}"
        ));
    }
    let (fee, paid_fees) = if gained >= 0 {
        (gained, 0)
    } else {
        (0, -gained)
    };
    let returned = after.collateral - before.collateral;
    let x = after.cash - before.cash + returned + fee - paid_insurance - paid_fees;
    let mut lines = Vec::new();
    if fee > 0 {
        lines.push(format!("fee {fee}"));
    }
    lines.push(format!("trade {x} {}", after.slot_line()));
    if liquidation {
        lines.push("shortfall".into());
    }
    if before.in_use && !after.in_use {
        lines.push("close".into());
    }
    Ok(lines)
}

/// Funds, holds and repayments; removals, stale and short; shortfalls paid and recorded;
/// covers; closes returning cash; joins and locks; a cross account short of margin.
static REACHED: ClassCounts<13> = ClassCounts::new();
const FUNDED: usize = 0;
const HELD: usize = 1;
const REPAID: usize = 2;
const REMOVED: usize = 3;
const STALE: usize = 4;
const SHORT: usize = 5;
const PAID: usize = 6;
const RECORDED: usize = 7;
const COVERED: usize = 8;
const CLOSED: usize = 9;
const JOINED: usize = 10;
const LOCKED: usize = 11;
const MARGIN: usize = 12;

fn classify(step: &Step, reply: &str, before: &Account, after: &Account) {
    let held = [
        "refused inflow_closed",
        "refused shortfall_outstanding",
        "refused oracle_incident",
    ];
    let classes = [
        (
            FUNDED,
            matches!(step, Step::Fund { .. } | Step::Repay) && reply == "ok",
        ),
        (HELD, held.contains(&reply)),
        (
            REPAID,
            reply == "ok" && before.cash < 0 && after.cash > before.cash,
        ),
        (
            REMOVED,
            matches!(step, Step::Remove { .. }) && reply == "ok" && before.in_use,
        ),
        (STALE, reply == "refused stale_price"),
        (SHORT, reply == "refused bucket_short" && before.in_use),
        (
            PAID,
            matches!(step, Step::Liquidate)
                && after.insurance + after.fees < before.insurance + before.fees,
        ),
        (RECORDED, after.recorded > before.recorded),
        (
            COVERED,
            matches!(step, Step::Cover) && after.recorded < before.recorded,
        ),
        (
            CLOSED,
            before.in_use && !after.in_use && after.collateral > before.collateral,
        ),
        (
            JOINED,
            matches!(step, Step::Join) && before.isolated && !after.isolated,
        ),
        (
            LOCKED,
            reply == "refused margin_mode_locked" || reply == "refused debt_outstanding",
        ),
        (MARGIN, reply == "refused insufficient_margin"),
    ];
    for (class, reached) in classes {
        if reached {
            REACHED.count(class);
        }
    }
}

/// Runs `step` on the engine: the model's lines, each with the answer the engine gave.
fn run_step(rig: &mut Rig, step: &Step, before: &Account) -> Result<Vec<(String, String)>, String> {
    let trader = rig.trader;
    let mark = rig.mark(ISO);
    let fund = |rig: &mut Rig, amount: i64, inflow: bool, shortfall: bool, incident: bool| {
        let flag = &mut rig.w.markets[FLAG].params;
        flag.uncovered_shortfall = u64::from(shortfall);
        flag.oracle_health = if incident {
            ORACLE_SETTLING
        } else {
            ORACLE_HEALTHY
        };
        let result = rig.move_isolated(amount, inflow);
        let flag = &mut rig.w.markets[FLAG].params;
        (flag.uncovered_shortfall, flag.oracle_health) = (0, ORACLE_HEALTHY);
        let held = shortfall || before.recorded > 0;
        let line = format!(
            "fund {amount} {} {} {}",
            bit(inflow),
            bit(held),
            bit(incident)
        );
        answer(result).map(|reply| vec![(line, reply)])
    };
    let on_markets = |rig: &mut Rig, liquidation: bool| {
        let lines = settled(before, &rig.account(), liquidation)?;
        Ok(lines
            .into_iter()
            .map(|line| (line, "ok".to_string()))
            .collect())
    };
    match *step {
        Step::Fund {
            amount,
            inflow,
            shortfall,
            incident,
        } => fund(rig, amount, inflow, shortfall, incident),
        Step::Repay => fund(rig, before.cash.saturating_neg().max(1), true, false, false),
        Step::Remove { amount, stale } => {
            rig.set_price(ISO, mark, !stale);
            let result = rig.move_isolated(-amount, true);
            rig.set_price(ISO, mark, true);
            answer(result).map(|reply| vec![(format!("remove {amount} {}", bit(!stale)), reply)])
        }
        Step::Cover => answer(rig.cover()).map(|reply| vec![("cover".into(), reply)]),
        Step::Join => answer(rig.mode(false)).map(|reply| vec![("join".into(), reply)]),
        Step::Take(side, lots) => {
            if before.isolated {
                rig.take(ISO, trader, side, lots);
            }
            on_markets(rig, false)
        }
        Step::Rest(side, lots, away) => {
            if before.isolated {
                let price = match side {
                    Side::Bid => mark.saturating_sub(away).max(1),
                    Side::Ask => mark + away,
                };
                let _ = rig.place(ISO, trader, limit(side, price, lots));
            }
            on_markets(rig, false)
        }
        Step::Cancel => {
            rig.cancel_all(ISO, trader);
            on_markets(rig, false)
        }
        Step::Mark(price) => {
            rig.set_price(ISO, price, true);
            on_markets(rig, false)
        }
        Step::Liquidate => {
            let liquidated = before.isolated && rig.liquidate();
            on_markets(rig, liquidated)
        }
        Step::OtherFee(lots) => {
            let other = rig.other;
            rig.take(CROSS, other, Side::Bid, lots);
            on_markets(rig, false)
        }
    }
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<(String, String), String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("the model did not read {line:?}"));
        }
        let state = self.read_line()?;
        Ok((reply, state))
    }
}

fn run_case(binary: &str, setup: &Setup, steps: &[Step]) -> Result<(), String> {
    let mut rig = Rig::new(setup);
    let mut model = LeanProcess::start(binary)?;
    let acct = rig.acct_line();
    let (_, state) = model.ask(&acct)?;
    let engine = rig.account().state_line();
    if engine != state {
        return Err(format!("{acct}: engine {engine:?}, model {state:?}"));
    }
    for (at, step) in steps.iter().enumerate() {
        let before = rig.account();
        let lines = run_step(&mut rig, step, &before)
            .map_err(|why| format!("step {at} {step:?}: {why}"))?;
        let after = rig.account();
        let mut last = String::new();
        for (line, ours) in &lines {
            let (theirs, state) = model.ask(line)?;
            if *ours != theirs {
                return Err(format!(
                    "step {at} {step:?}: {line}: engine {ours:?}, model {theirs:?}"
                ));
            }
            classify(step, ours, &before, &after);
            last = state;
        }
        let engine = after.state_line();
        if engine != last {
            return Err(format!(
                "step {at} {step:?} {lines:?}: engine {engine:?}, model {last:?}"
            ));
        }
    }
    Ok(())
}

fn setup() -> impl Strategy<Value = Setup> {
    (
        0..=3_000u64,
        -5..=5i64,
        80..=120u64,
        prop_oneof![2 => Just(0u64), 2 => 1..=60u64, 1 => Just(10_000)],
        prop_oneof![Just(0u64), 1..=60u64],
    )
        .prop_map(|(collateral, cross, cross_mark, insurance, fees)| Setup {
            collateral,
            cross,
            cross_mark,
            insurance,
            fees,
        })
}

fn any_step() -> impl Strategy<Value = Step> {
    let amount = || prop_oneof![1 => Just(0i64), 6 => 1..=300i64, 2 => 300..=3_000i64];
    let side = || prop_oneof![Just(Side::Bid), Just(Side::Ask)];
    let flag = |p| prop::bool::weighted(p);
    prop_oneof![
        4 => (amount(), flag(0.8), flag(0.2), flag(0.2)).prop_map(|(amount, inflow, shortfall, incident)| {
            Step::Fund { amount, inflow, shortfall, incident }
        }),
        2 => Just(Step::Repay),
        4 => (amount(), flag(0.25)).prop_map(|(amount, stale)| Step::Remove { amount, stale }),
        5 => (side(), 1..=6u64).prop_map(|(side, lots)| Step::Take(side, lots)),
        2 => (side(), 1..=6u64, 1..=10u64).prop_map(|(side, lots, away)| Step::Rest(side, lots, away)),
        2 => Just(Step::Cancel),
        4 => (40..=160u64).prop_map(Step::Mark),
        3 => Just(Step::Liquidate),
        2 => (1..=50u64).prop_map(Step::OtherFee),
        2 => Just(Step::Cover),
        1 => Just(Step::Join),
    ]
}

const PLAIN: Setup = Setup {
    collateral: 1_000,
    cross: 0,
    cross_mark: PRICE,
    insurance: 0,
    fees: 0,
};

fn fund(amount: i64) -> Step {
    Step::Fund {
        amount,
        inflow: true,
        shortfall: false,
        incident: false,
    }
}

fn remove(amount: i64) -> Step {
    Step::Remove {
        amount,
        stale: false,
    }
}

/// Five lots long on a bucket of 119, then a mark of 60: a loss past the bucket.
fn underwater() -> Vec<Step> {
    vec![
        fund(119),
        Step::Take(Side::Bid, 5),
        Step::Mark(60),
        Step::Liquidate,
    ]
}

fn then(mut first: Vec<Step>, rest: &[Step]) -> Vec<Step> {
    first.extend_from_slice(rest);
    first
}

/// Named sequences for the edges the model's theorems single out.
fn vectors() -> Vec<(&'static str, Setup, Vec<Step>)> {
    use Step::*;
    let held = |inflow, shortfall, incident| Fund {
        amount: 1,
        inflow,
        shortfall,
        incident,
    };
    let rich = Setup {
        insurance: 3,
        fees: 2,
        ..PLAIN
    };
    vec![
        (
            "nothing moves",
            PLAIN,
            vec![fund(0), remove(0), Cover, Repay],
        ),
        (
            "each hold on money in, and a repayment passing all of them",
            PLAIN,
            then(
                vec![
                    held(false, false, false),
                    held(true, true, false),
                    held(true, false, true),
                ],
                &then(
                    underwater(),
                    &[
                        held(false, true, true),
                        fund(10_000),
                        Repay,
                        held(false, false, false),
                    ],
                ),
            ),
        ),
        (
            "a removal down to initial margin exactly",
            PLAIN,
            vec![
                fund(119),
                Take(Side::Bid, 5),
                remove(19),
                remove(18),
                remove(1),
            ],
        ),
        (
            "a stale mark holds a removal from a bucket in use and not from an idle one",
            PLAIN,
            vec![
                fund(100),
                Remove {
                    amount: 1,
                    stale: true,
                },
                Take(Side::Bid, 1),
                Remove {
                    amount: 1,
                    stale: true,
                },
                remove(1),
            ],
        ),
        (
            "a loss past the bucket, insurance and fees all spent, then recorded",
            rich,
            underwater(),
        ),
        (
            "a cover pays no more than the record, and only from what came in",
            rich,
            then(
                underwater(),
                &[
                    Cover,
                    OtherFee(50),
                    Cover,
                    Cover,
                    OtherFee(10),
                    Cover,
                    Repay,
                    Cover,
                ],
            ),
        ),
        (
            "insurance covers the whole loss",
            Setup {
                insurance: 10_000,
                ..PLAIN
            },
            then(underwater(), &[Cover]),
        ),
        (
            "back to cross: locked in use, refused in debt, free once repaid",
            PLAIN,
            then(
                vec![fund(119), Take(Side::Bid, 5), Join],
                &[
                    Mark(60),
                    Liquidate,
                    Join,
                    Repay,
                    Join,
                    Join,
                    fund(1),
                    remove(1),
                    Cover,
                ],
            ),
        ),
        (
            "a cross account exactly at initial margin refuses any fund",
            Setup {
                collateral: 101,
                cross: 5,
                ..PLAIN
            },
            vec![fund(1), fund(0)],
        ),
        (
            "a cross account with room funds up to it",
            Setup {
                collateral: 201,
                cross: -5,
                cross_mark: 110,
                ..PLAIN
            },
            vec![fund(46), fund(45), fund(1)],
        ),
        (
            "a profitable close returns the bucket and the profit",
            PLAIN,
            vec![
                fund(300),
                Take(Side::Bid, 5),
                Mark(120),
                Take(Side::Ask, 5),
                Join,
            ],
        ),
        (
            "an order placed and cancelled returns a funded bucket, an idle bucket keeps its cash",
            PLAIN,
            vec![
                fund(50),
                Mark(90),
                Cancel,
                Rest(Side::Bid, 1, 5),
                Cancel,
                fund(20),
                Mark(100),
                Join,
            ],
        ),
        (
            "a short through a liquidation",
            rich,
            vec![
                fund(119),
                Take(Side::Ask, 5),
                Mark(140),
                Liquidate,
                Cover,
                Repay,
                Join,
            ],
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn isolated_margin_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "isolated");
    for (name, setup, steps) in vectors() {
        run_case(&binary, &setup, &steps).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn isolated_margin_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "isolated");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    let case = (setup(), prop::collection::vec(any_step(), 1..=40));
    TestRunner::new(config)
        .run(&case, |(setup, steps)| {
            run_case(&binary, &setup, &steps).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    let classes = [
        FUNDED, HELD, REPAID, REMOVED, STALE, SHORT, PAID, RECORDED, COVERED, CLOSED, JOINED,
        LOCKED, MARGIN,
    ];
    for class in classes {
        assert!(REACHED.counted(class) > 0, "no step of class {class}");
    }
}
