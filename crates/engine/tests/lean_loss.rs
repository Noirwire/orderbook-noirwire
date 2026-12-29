//! The principal and the profit wait against the Lean model of them. The model is an
//! executable that reads one operation per line from stdin and answers each with two
//! lines: the result, then the state (protocol at the top of `lean/LossMain.lean`). Each
//! random sequence of operations goes to the engine and to a fresh model process, and
//! every reply and every state line must be identical.
//!
//! The engine side is the engine's own functions, called as the program calls them: the
//! principal through `principal_after_deposit`, `principal_after_withdrawal`,
//! `principal_of` and `set_principal`; a collateral withdrawal through `withdraw_held`
//! under the profit wait, its `last_unsettled` read from the rows as `withdraw_loss`
//! reads them, each row unsettled at the moment (`RiskRow::is_unsettled_at`); a move
//! between balances through `withdraw` and `deposit`, refused while profit waits as
//! `require_transfer_free` refuses it; every row write through `RiskRow::stamped`, written
//! only when it changed, as `refresh_row` writes; an arming through `RiskRow::owed`; a seat
//! given back through `close_seat_pooled` and taken again through `take_seat`. A state line
//! reads the debt and owing marks, `MarketRisk::is_fresh`, `RiskRow::is_unsettled_at` and
//! `settled_at` of each row, and the principal and the largest collateral withdrawal
//! `withdraw_held` accepts of each seat.
//!
//! The group-scoped wait (bit 15) the same way: each market's group is its row's asset
//! class (`group_of`); a row write stamps its page's `wide_at` through `PageStamp::apply`,
//! the written row read before `stamped`, only while bit 15 is open; the waits are
//! `wait_scope` over every row with its page's `wide_at` (`RowWait`), read at the moment,
//! and a collateral withdrawal under bit 15 reads them through `ProfitWait::scope`. A seat's
//! wait bits are read and written through `wait_bits_of` and `set_wait_bits`: a trade result
//! or a settlement leaves the groups waiting before it, as `GroupWaits::known` writes them
//! into a seat whose position changed; a collateral withdrawal or a move to spot under bit
//! 15 keeps those of groups still waiting, and a vault claim sets every group, as the
//! program writes them (`rewrite_seat`, `bind_to_every_group`). The withdrawal that empties
//! a seat is `withdraw_held` then `close_seat_pooled`, both or neither. A group change and
//! the opening of bit 15 are refused as the program refuses them (`check_group_move`,
//! `require_group_wait_may_open`). The state line adds bit 15, `wait_scope`'s answer, each
//! market's group, each page's `wide_at`, and each seat's bits and whether its profit
//! waits.
//!
//! What the model takes as given is applied to the seat bytes directly, as the model
//! applies it: a trade result credited or debited to collateral, one position per seat in
//! slot 0, closed into collateral when it returns to flat, and a wound-down market's leg
//! settled at its mark. The markets a takeover, a settlement or an arming names are an
//! input of the operation: each of them that is not wound down and whose mark may not act
//! (`RiskRow::may_act`) takes the debt mark, and each of them that is not wound down takes
//! the owing mark. One operation asks the engine instead: `settlement_debt_marks` reads a
//! seat as it stands and returns the markets it marks or arms, and those are sent, so an
//! arming of a seat that is not below zero names no market.
//!
//! The loss bounds the state machine leaves out go to the model as one-line `bound`
//! queries, each answered with one line and no state. The engine side: the margin rule is
//! `margin_deficit` and `check_margin_change`; the group rule is `Exposure::loss` and
//! `check_group_change`, and the insurance room `group_room`. The rest are read off real
//! calls on a world: a takeover through `liquidate_with`, its penalty per lot from the
//! price against the mark (settling or not) and what reached the insurance seat beyond its
//! share, and, when the target ends flat, the shortfall payment read at the moment it was
//! made; the house's take from the same call's tally, with the target's equity and the
//! house's room above maintenance as they stood before it; a cover through
//! `cover_shortfall_with`, then the reconcile sweep; a wind-down's settlement through
//! `start_wind_down` and `settle_wound_down`, the seats named in any order and any number
//! of times, against what each held before.
//!
//! The tests are ignored so a plain `cargo test` needs no Lean; `make lean` builds the
//! model and runs them with `NOIRWIRE_LEAN_LOSS` set to the executable.

mod common;

use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::{buy_from, free_perp, funded, margins, perp_world, MARK};
use common::{ledger, sha, World, START};
use noirwire_orderbook_engine::{
    check_group_change, check_margin_change, cover_shortfall_with, group_room, liquidate_with,
    margin_deficit, settle_wound_down, start_wind_down, DeadFeed, EngineError, Exposure, Journal,
    LiquidationOutcome, LiquidationRequest, LiquidationStatus, LossTally, MarketParams,
    SizingSettings, Starter, WindDown, FEE_SEAT, INSURANCE_SEAT, MAX_KEEPER_STEPS,
};
use noirwire_orderbook_engine::{
    close_seat_pooled, deposit, group_of, init_risk_page, principal_after_deposit,
    principal_after_withdrawal, principal_of, risk_page_header, set_principal, set_wait_bits,
    settlement_debt_marks, take_seat, wait_bits_of, wait_scope, withdraw, withdraw_held, Asset,
    Env, Hold, LedgerHeader, LossRules, MarketRisk, PageStamp, PlannedGaps, ProfitWait, RiskRow,
    RowWait, Seat, Trader, WaitScope, GROUPS, MARKETS, MIN_GAP_BPS, ORACLE_DISLOCATED,
    ORACLE_HEALTHY, ORACLE_SETTLING, OWING_LAPSE, RESERVED_SEATS, RISK_PAGE_SIZE,
    RISK_ROWS_PER_PAGE, SESSION_CLOSED, SESSION_OPEN, SIDECAR_ROW_LEN, STATUS_ACTIVE,
    STATUS_PAUSED,
};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};

const VARIABLE: &str = "NOIRWIRE_LEAN_LOSS";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_loss.txt";
const CASES: u32 = 400;
const MOST_OPERATIONS: usize = 40;
/// The shortest wait that applies, as `profit_wait_of` floors the setting.
const MIN_PROFIT_WAIT: u32 = 3_600;
/// `OWING_LAPSE` as a tick.
const LAPSE: u64 = OWING_LAPSE.unsigned_abs();
const PERP: u8 = 2;
const SPOT_TOKEN: u8 = 0;
/// The bits of every group, as a vault claim binds a seat.
const EVERY_GROUP: u8 = (1 << GROUPS) - 1;

#[derive(Clone, Debug)]
struct Market {
    max_age: u32,
    im_bps: u16,
    mark: u64,
    group: u8,
}

/// An asset class of group `group` as `group_of` reads it: crypto, a stock, a metal.
fn class_of(group: u8) -> u8 {
    let class = [0, 1, 3][usize::from(group)];
    assert_eq!(group_of(class), Ok(usize::from(group)));
    class
}

/// The flags of the groups in `mask`, group 0 first.
fn group_flags(mask: u8) -> String {
    (0..GROUPS).map(|g| flag(mask >> g & 1 == 1)).collect()
}

#[derive(Clone, Debug)]
struct Settings {
    seats: usize,
    wait: u32,
    markets: Vec<Market>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Health {
    Healthy,
    Settling,
    Dislocated,
}

impl Health {
    fn word(self) -> &'static str {
        match self {
            Health::Healthy => "healthy",
            Health::Settling => "settling",
            Health::Dislocated => "dislocated",
        }
    }

    fn code(self) -> u8 {
        match self {
            Health::Healthy => ORACLE_HEALTHY,
            Health::Settling => ORACLE_SETTLING,
            Health::Dislocated => ORACLE_DISLOCATED,
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Deposit(usize, u64),
    Spot(usize, u64),
    Withdraw(usize, u64),
    SpotOut(usize, u64),
    Out(usize, u64),
    In(usize, u64),
    Gain(usize, u64),
    Lose(usize, u64),
    Trade(usize, usize, i64, u64),
    GiveBack(usize),
    Retake,
    Tick(u64),
    Close(usize),
    Open(usize),
    Pause(usize),
    Resume(usize),
    Price(usize, u64),
    SetHealth(usize, Health),
    Record(usize, u64),
    Takeover(Vec<usize>),
    Owe(Vec<usize>),
    WindDown(usize),
    Settle(usize, Vec<usize>),
    /// A collateral withdrawal this far from the engine's largest allowed one.
    WithdrawNear(usize, i8),
    /// A move out of collateral this far from the engine's largest allowed withdrawal.
    OutNear(usize, i8),
    /// The seat's position closed at this price, or one lot opened on market 0 when flat.
    Flatten(usize, u64),
    /// The trade result that leaves the seat's collateral at zero.
    Empty(usize),
    /// A spot withdrawal of the whole spot balance.
    SpotOutAll(usize),
    /// The clock moved to this far from the end of the wait.
    TickToEnd(i8),
    /// The seat's position closed at a price of 1,000, or the clock moved by nothing when
    /// it is flat.
    CloseOut(usize),
    /// A settlement of the first open seat with a position on a wound-down market.
    SettleHeld(Vec<usize>),
    /// The seat emptied and given back: `CloseOut`, `Empty`, `SpotOutAll`, `GiveBack`.
    Vacate(usize),
    /// The markets `settlement_debt_marks` marks or arms for the seat as it stands: a
    /// `Takeover` of its debt marks, else an `Owe` of its owing marks.
    ArmHeld(usize),
    /// A vault claim credited to collateral.
    Claim(usize, u64),
    /// The collateral withdrawal that empties the seat, which is given back with it.
    Leave(usize, u64),
    /// `Leave` of the seat's whole collateral.
    LeaveAll(usize),
    /// The market moved to a group.
    Group(usize, u8),
    /// Bit 15 set or cleared.
    Gate(bool),
}

const CLASSES: usize = 38;

impl Op {
    fn class(&self) -> usize {
        match self {
            Op::Deposit(..) => 0,
            Op::Spot(..) => 1,
            Op::Withdraw(..) => 2,
            Op::SpotOut(..) => 3,
            Op::Out(..) => 4,
            Op::In(..) => 5,
            Op::Gain(..) => 6,
            Op::Lose(..) => 7,
            Op::Trade(..) => 8,
            Op::GiveBack(..) => 9,
            Op::Retake => 10,
            Op::Tick(..) => 11,
            Op::Close(..) => 12,
            Op::Open(..) => 13,
            Op::Price(..) => 14,
            Op::SetHealth(..) => 15,
            Op::Record(..) => 16,
            Op::Takeover(..) => 17,
            Op::WindDown(..) => 18,
            Op::Settle(..) => 19,
            Op::WithdrawNear(..) => 20,
            Op::OutNear(..) => 21,
            Op::Flatten(..) => 22,
            Op::Empty(..) => 23,
            Op::SpotOutAll(..) => 24,
            Op::TickToEnd(..) => 25,
            Op::CloseOut(..) => 26,
            Op::SettleHeld(..) => 27,
            Op::Vacate(..) => 28,
            Op::Pause(..) => 29,
            Op::Resume(..) => 30,
            Op::Owe(..) => 31,
            Op::ArmHeld(..) => 32,
            Op::Claim(..) => 33,
            Op::Leave(..) => 34,
            Op::LeaveAll(..) => 35,
            Op::Group(..) => 36,
            Op::Gate(..) => 37,
        }
    }

    /// The operations this one stands for, each resolved when its turn comes.
    fn expanded(&self) -> Vec<Op> {
        match self {
            Op::Vacate(s) => vec![
                Op::CloseOut(*s),
                Op::Empty(*s),
                Op::SpotOutAll(*s),
                Op::GiveBack(*s),
            ],
            other => vec![other.clone()],
        }
    }

    fn resolve(&self, engine: &Engine) -> Op {
        match self {
            Op::WithdrawNear(s, delta) => Op::Withdraw(*s, shifted(engine.limit(*s), *delta)),
            Op::OutNear(s, delta) => Op::Out(*s, shifted(engine.limit(*s), *delta)),
            Op::Flatten(s, price) => {
                let seat = engine.seat(*s);
                let base = seat.perp[0].base;
                if base == 0 {
                    Op::Trade(*s, 0, 1, *price)
                } else {
                    let market = usize::from(seat.slot_markets[0]).saturating_sub(1);
                    Op::Trade(*s, market, -base, *price)
                }
            }
            Op::Empty(s) => {
                let collateral = engine.seat(*s).collateral;
                if collateral >= 0 {
                    Op::Lose(*s, collateral.unsigned_abs())
                } else {
                    Op::Gain(*s, collateral.unsigned_abs())
                }
            }
            Op::SpotOutAll(s) => Op::SpotOut(*s, engine.seat(*s).spot[0].available),
            Op::TickToEnd(delta) => {
                let ends = engine.last_stamp().saturating_add(i64::from(engine.wait));
                let gap = ends.saturating_sub(engine.now).max(0);
                Op::Tick(shifted(u64::try_from(gap).unwrap_or(0), *delta))
            }
            Op::CloseOut(s) => {
                let seat = engine.seat(*s);
                let base = seat.perp[0].base;
                if base == 0 {
                    Op::Tick(0)
                } else {
                    let market = usize::from(seat.slot_markets[0]).saturating_sub(1);
                    Op::Trade(*s, market, -base, 1_000)
                }
            }
            Op::SettleHeld(ids) => {
                let held = (0..engine.index.len()).find(|s| {
                    let seat = engine.seat(*s);
                    let on = usize::from(seat.slot_markets[0]).checked_sub(1);
                    seat.is_open()
                        && seat.perp[0].base != 0
                        && on.is_some_and(|m| {
                            m < engine.rows.len() && engine.rows[m].wound_down != 0
                        })
                });
                Op::Settle(held.unwrap_or(0), ids.clone())
            }
            Op::ArmHeld(s) => engine.armed(*s),
            Op::LeaveAll(s) => {
                Op::Leave(*s, u64::try_from(engine.seat(*s).collateral).unwrap_or(0))
            }
            Op::Vacate(..) => panic!("an operation is expanded before it is resolved"),
            other => other.clone(),
        }
    }

    fn line(&self) -> String {
        match self {
            Op::Deposit(s, a) => format!("deposit {s} {a}"),
            Op::Spot(s, a) => format!("spot {s} {a}"),
            Op::Withdraw(s, a) => format!("withdraw {s} {a}"),
            Op::SpotOut(s, a) => format!("spotout {s} {a}"),
            Op::Out(s, a) => format!("out {s} {a}"),
            Op::In(s, a) => format!("in {s} {a}"),
            Op::Gain(s, a) => format!("gain {s} {a}"),
            Op::Lose(s, a) => format!("lose {s} {a}"),
            Op::Trade(s, m, q, p) => format!("trade {s} {m} {q} {p}"),
            Op::GiveBack(s) => format!("giveback {s}"),
            Op::Retake => "retake".to_string(),
            Op::Tick(d) => format!("tick {d}"),
            Op::Close(m) => format!("close {m}"),
            Op::Open(m) => format!("open {m}"),
            Op::Pause(m) => format!("pause {m}"),
            Op::Resume(m) => format!("resume {m}"),
            Op::Price(m, x) => format!("price {m} {x}"),
            Op::SetHealth(m, h) => format!("health {m} {}", h.word()),
            Op::Record(m, x) => format!("record {m} {x}"),
            Op::Takeover(ids) => format!("takeover {}", id_list(ids)),
            Op::Owe(ids) => format!("owe {}", id_list(ids)),
            Op::WindDown(m) => format!("winddown {m}"),
            Op::Settle(s, ids) => format!("settle {s} {}", id_list(ids)),
            Op::Claim(s, a) => format!("claim {s} {a}"),
            Op::Leave(s, a) => format!("leave {s} {a}"),
            Op::Group(m, g) => format!("group {m} {g}"),
            Op::Gate(on) => format!("gate {}", if *on { "on" } else { "off" }),
            Op::WithdrawNear(..)
            | Op::OutNear(..)
            | Op::Flatten(..)
            | Op::Empty(..)
            | Op::SpotOutAll(..)
            | Op::TickToEnd(..)
            | Op::CloseOut(..)
            | Op::SettleHeld(..)
            | Op::Vacate(..)
            | Op::ArmHeld(..)
            | Op::LeaveAll(..) => panic!("an operation is resolved before it is sent"),
        }
    }
}

fn shifted(base: u64, delta: i8) -> u64 {
    let moved = i128::from(base) + i128::from(delta);
    u64::try_from(moved.clamp(0, i128::from(u64::MAX))).unwrap_or(0)
}

fn id_list(ids: &[usize]) -> String {
    if ids.is_empty() {
        "-".to_string()
    } else {
        ids.iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn flag(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

/// The ledger, the sidecar rows and the perp markets' risk rows, as the program holds
/// them, with the key that owns each seat of the model.
#[derive(Clone)]
struct Engine {
    header: LedgerHeader,
    seats: Vec<Seat>,
    sidecar: Vec<u8>,
    /// The engine seat of each seat of the model.
    index: Vec<u32>,
    keys: Vec<[u8; 32]>,
    rows: Vec<RiskRow>,
    /// The bytes of each risk page that holds a market, read for its `wide_at`.
    pages: Vec<Vec<u8>>,
    /// Bit 15, the group-scoped wait.
    group_wait: bool,
    now: i64,
    wait: u32,
    next_key: u8,
}

impl Engine {
    fn new(settings: &Settings) -> Engine {
        let world = World::new(RESERVED_SEATS + settings.seats, 1);
        let rows = settings
            .markets
            .iter()
            .map(|m| RiskRow {
                mark: m.mark,
                publish_time: START,
                max_price_age: m.max_age,
                im_bps: m.im_bps,
                kind: PERP,
                status: STATUS_ACTIVE,
                session: SESSION_OPEN,
                oracle_health: ORACLE_HEALTHY,
                asset_class: class_of(m.group),
                ..RiskRow::default()
            })
            .collect();
        let pages = (0..settings.markets.len().div_ceil(RISK_ROWS_PER_PAGE))
            .map(|p| {
                let mut page = vec![0; RISK_PAGE_SIZE];
                let number = u8::try_from(p).expect("a page number fits a byte");
                init_risk_page(&mut page, number).expect("every market of the model has a page");
                page
            })
            .collect();
        let mut engine = Engine {
            header: world.header,
            seats: world.seats,
            sidecar: vec![0; SIDECAR_ROW_LEN * (RESERVED_SEATS + settings.seats)],
            index: Vec::new(),
            keys: Vec::new(),
            rows,
            pages,
            group_wait: false,
            now: START,
            wait: settings.wait.max(MIN_PROFIT_WAIT),
            next_key: 0x40,
        };
        for _ in 0..settings.seats {
            let key = engine.fresh_key();
            let seat = take_seat(&mut ledger(&mut engine.header, &mut engine.seats), &key)
                .expect("a fresh table has a seat for every seat of the model");
            engine.index.push(seat);
            engine.keys.push(key);
        }
        engine
    }

    fn fresh_key(&mut self) -> [u8; 32] {
        let key = [self.next_key; 32];
        self.next_key = self.next_key.wrapping_add(1);
        key
    }

    fn seat(&self, s: usize) -> &Seat {
        &self.seats[self.index[s] as usize]
    }

    fn seat_mut(&mut self, s: usize) -> &mut Seat {
        let at = self.index[s] as usize;
        &mut self.seats[at]
    }

    fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKETS];
        for (risk, row) in risks.iter_mut().zip(&self.rows) {
            *risk = row.market_risk();
        }
        risks
    }

    fn principal(&self, s: usize) -> u64 {
        principal_of(&self.sidecar, self.index[s]).expect("every seat has a sidecar row")
    }

    fn set_principal(&mut self, s: usize, principal: u64) {
        set_principal(&mut self.sidecar, self.index[s], principal)
            .expect("every seat has a sidecar row");
    }

    /// `withdraw_loss`: the latest `settled_at` of the perp rows, a row unsettled now seen
    /// unsettled to the end of time.
    fn last_unsettled(&self) -> i64 {
        self.rows
            .iter()
            .map(|row| {
                if row.is_unsettled_at(self.now) {
                    i64::MAX
                } else {
                    row.settled_at
                }
            })
            .fold(0, i64::max)
    }

    /// The latest moment a wait runs from: a row's `settled_at` or a page's `wide_at`.
    fn last_stamp(&self) -> i64 {
        let pages = (0..self.pages.len()).map(|p| i64::from(self.wide_at(p)));
        self.rows
            .iter()
            .map(|row| row.settled_at)
            .chain(pages)
            .fold(0, i64::max)
    }

    /// `require_transfer_free`: profit waits while a row is unsettled now or until the
    /// wait has passed since its `settled_at`.
    fn waiting(&self) -> bool {
        self.rows.iter().any(|row| {
            row.is_unsettled_at(self.now)
                || self.now < row.settled_at.saturating_add(i64::from(self.wait))
        })
    }

    fn wide_at(&self, page: usize) -> u32 {
        risk_page_header(&self.pages[page])
            .expect("every page of the model reads")
            .wide_at
    }

    /// `wait_scope` over every row with its page's `wide_at`, read at the moment: whether
    /// every seat waits, and the groups that wait.
    fn scope(&self) -> (bool, u8) {
        let rows = self.rows.iter().enumerate().map(|(m, row)| RowWait {
            row: *row,
            wide_at: self.wide_at(m / RISK_ROWS_PER_PAGE),
        });
        wait_scope(rows, self.now, self.wait).expect("every row of the model has a group")
    }

    fn bits(&self, s: usize) -> u8 {
        wait_bits_of(&self.sidecar, self.index[s]).expect("every seat has a sidecar row")
    }

    fn set_bits(&mut self, s: usize, bits: u8) {
        set_wait_bits(&mut self.sidecar, self.index[s], bits)
            .expect("every seat has a sidecar row");
    }

    /// Whether seat `s`'s profit waits: with bit 15 open, while every seat waits or a
    /// group it is bound to waits, as `withdraw_held` reads `WaitScope`; else `waiting`.
    fn waits(&self, s: usize) -> bool {
        if self.group_wait {
            let (wide, waiting) = self.scope();
            wide || self.bits(s) & waiting != 0
        } else {
            self.waiting()
        }
    }

    fn hold(&self, s: usize) -> ProfitWait {
        let scope = self.group_wait.then(|| {
            let (wide, waiting) = self.scope();
            WaitScope {
                wide,
                waiting,
                bits: self.bits(s),
            }
        });
        ProfitWait {
            principal: self.principal(s),
            wait: self.wait,
            last_unsettled: self.last_unsettled(),
            scope,
        }
    }

    /// `rewrite_seat`: with bit 15 open, a seat that took collateral out keeps the bits of
    /// the groups in `waiting`.
    fn keep_waiting(&mut self, s: usize, waiting: u8) {
        if self.group_wait {
            let bits = self.bits(s);
            self.set_bits(s, bits & waiting);
        }
    }

    /// A seat whose position or collateral a call `done` changed holds the bits of the
    /// groups `waiting` before the call, as `GroupWaits::known` writes them.
    fn bind(&mut self, s: usize, done: bool, waiting: u8) -> bool {
        if done {
            self.set_bits(s, waiting);
        }
        done
    }

    /// The collateral withdrawal of `amount` from seat `s`, on these bytes, as
    /// `withdraw_v4` makes it once the profit wait is on.
    fn try_withdraw(&mut self, s: usize, amount: u64) -> bool {
        let risks = self.risks();
        let env = env(self.now, &risks);
        let hold = Hold {
            scoped: true,
            profit_wait: Some(self.hold(s)),
            ..Hold::default()
        };
        let (seat, key) = (self.index[s], self.keys[s]);
        let before = self.seats.clone();
        let mut ledger = ledger(&mut self.header, &mut self.seats);
        let trader = Trader { seat, owner: &key };
        let done = withdraw_held(
            &mut ledger,
            None,
            &env,
            trader,
            Asset::Collateral,
            amount,
            &hold,
        );
        if done.is_err() {
            assert!(
                self.seats == before,
                "a refused withdrawal leaves every seat as it was"
            );
        }
        done.is_ok()
    }

    /// The largest collateral withdrawal `withdraw_held` accepts of seat `s`: found by
    /// bisection over the amounts its collateral covers, then checked at both edges.
    fn limit(&self, s: usize) -> u64 {
        let accepts = |amount: u64| self.clone().try_withdraw(s, amount);
        let most = u64::try_from(self.seat(s).collateral).unwrap_or(0);
        let (mut low, mut high) = (0u64, most);
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if accepts(middle) {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        assert!(
            low == 0 || accepts(low),
            "the engine accepts its own largest withdrawal {low} of seat {s}"
        );
        assert!(
            !accepts(low + 1),
            "the engine refuses one more than its largest withdrawal {low} of seat {s}"
        );
        low
    }

    fn withdraw(&mut self, s: usize, amount: u64) -> bool {
        let before = self.seat(s).collateral;
        let principal = self.principal(s);
        let (_, waiting) = self.scope();
        if !self.try_withdraw(s, amount) {
            return false;
        }
        self.set_principal(s, principal_after_withdrawal(principal, before, amount));
        self.keep_waiting(s, waiting);
        true
    }

    /// The collateral withdrawal of `amount` that empties seat `s`, then the seat given
    /// back (`close_seat_pooled`): both, or neither.
    fn leave(&mut self, s: usize, amount: u64) -> bool {
        let before = self.clone();
        if self.withdraw(s, amount) && self.give_back(s) {
            return true;
        }
        *self = before;
        false
    }

    /// A vault claim of `amount` credited to collateral, which binds the seat to every
    /// group (`bind_to_every_group`).
    fn claim(&mut self, s: usize, amount: u64) -> bool {
        let done = amount > 0 && self.credit(s, i64::try_from(amount).unwrap_or(i64::MAX));
        self.bind(s, done, EVERY_GROUP)
    }

    /// `check_group_move`: a move of market `m` to another group is refused while its row
    /// is unsettled, carries an owing mark or is inside the wait after its `settled_at`;
    /// then the row takes an asset class of group `group`.
    fn regroup(&mut self, m: usize, group: u8) -> bool {
        let Some(row) = self.rows.get(m).copied() else {
            return false;
        };
        let same = group_of(row.asset_class) == Ok(usize::from(group));
        let settled = !row.is_unsettled()
            && row.owing == 0
            && self.now >= row.settled_at.saturating_add(i64::from(self.wait));
        if !same && !settled {
            return false;
        }
        let class = class_of(group);
        self.write(m, |row| row.asset_class = class);
        true
    }

    /// `require_group_wait_may_open`: opening bit 15 is refused while profit waits across
    /// the exchange; any other change of it passes.
    fn gate(&mut self, on: bool) -> bool {
        let fits = !on || self.group_wait || !self.waiting();
        if fits {
            self.group_wait = on;
        }
        fits
    }

    fn deposit(&mut self, s: usize, asset: Asset, amount: u64) -> bool {
        let before = self.seat(s).collateral;
        let principal = self.principal(s);
        let seat = self.index[s];
        let done = deposit(
            &mut ledger(&mut self.header, &mut self.seats),
            seat,
            asset,
            amount,
        );
        if done.is_err() {
            return false;
        }
        if asset == Asset::Collateral {
            self.set_principal(s, principal_after_deposit(principal, before, amount));
        }
        true
    }

    /// A spot withdrawal: `withdraw_held` holds none, the seat's own checks remain.
    fn spot_out(&mut self, s: usize, amount: u64) -> bool {
        let risks = self.risks();
        let env = env(self.now, &risks);
        let hold = Hold {
            scoped: true,
            profit_wait: Some(self.hold(s)),
            ..Hold::default()
        };
        let (seat, key) = (self.index[s], self.keys[s]);
        let mut ledger = ledger(&mut self.header, &mut self.seats);
        let trader = Trader { seat, owner: &key };
        withdraw_held(
            &mut ledger,
            None,
            &env,
            trader,
            Asset::Spot(SPOT_TOKEN),
            amount,
            &hold,
        )
        .is_ok()
    }

    /// `transfer_next`: refused out of collateral while profit waits, then
    /// `move_between_balances`, then the principal moved with the money, and out of
    /// collateral under bit 15 the bits of the groups still waiting kept.
    fn transfer(&mut self, s: usize, amount: u64, to_collateral: bool) -> bool {
        if !to_collateral && self.waits(s) {
            return false;
        }
        let (_, waiting) = self.scope();
        let (from, to) = if to_collateral {
            (Asset::Spot(SPOT_TOKEN), Asset::Collateral)
        } else {
            (Asset::Collateral, Asset::Spot(SPOT_TOKEN))
        };
        let before = self.seat(s).collateral;
        let principal = self.principal(s);
        let risks = self.risks();
        let env = env(self.now, &risks);
        let (seat, key) = (self.index[s], self.keys[s]);
        let saved = self.seats.clone();
        {
            let mut ledger = ledger(&mut self.header, &mut self.seats);
            let trader = Trader { seat, owner: &key };
            let moved = withdraw(&mut ledger, None, &env, trader, from, amount)
                .and_then(|()| deposit(&mut ledger, seat, to, amount));
            if moved.is_err() {
                self.seats = saved;
                return false;
            }
        }
        let after = if to_collateral {
            principal_after_deposit(principal, before, amount)
        } else {
            self.keep_waiting(s, waiting);
            principal_after_withdrawal(principal, before, amount)
        };
        self.set_principal(s, after);
        true
    }

    fn credit(&mut self, s: usize, amount: i64) -> bool {
        if !self.seat(s).is_open() {
            return false;
        }
        self.seat_mut(s).collateral += amount;
        true
    }

    fn trade(&mut self, s: usize, m: usize, lots: i64, price: u64) -> bool {
        let seat = *self.seat(s);
        let base = seat.perp[0].base;
        let on = usize::from(seat.slot_markets[0]).checked_sub(1);
        let allowed = seat.is_open()
            && m < self.rows.len()
            && self.rows[m].status != STATUS_PAUSED
            && lots != 0
            && price > 0
            && (base == 0 || on == Some(m));
        if !allowed {
            return false;
        }
        let cost = lots * i64::try_from(price).unwrap_or(i64::MAX);
        let seat = self.seat_mut(s);
        seat.slot_markets[0] = u8::try_from(m + 1).unwrap_or(u8::MAX);
        if base + lots == 0 {
            seat.collateral += seat.perp[0].quote - cost;
            seat.perp[0].base = 0;
            seat.perp[0].quote = 0;
        } else {
            seat.perp[0].base = base + lots;
            seat.perp[0].quote -= cost;
        }
        true
    }

    fn give_back(&mut self, s: usize) -> bool {
        let (seat, key) = (self.index[s], self.keys[s]);
        let mut ledger = ledger(&mut self.header, &mut self.seats);
        let trader = Trader { seat, owner: &key };
        close_seat_pooled(&mut ledger, trader, &mut self.sidecar).is_ok()
    }

    fn retake(&mut self) -> Option<usize> {
        let key = self.fresh_key();
        let seat = take_seat(&mut ledger(&mut self.header, &mut self.seats), &key).ok()?;
        let s = self
            .index
            .iter()
            .position(|at| *at == seat)
            .expect("the engine gives back only seats of the model");
        self.keys[s] = key;
        Some(s)
    }

    /// `refresh_row`: `change` applied to market `m`'s row, the result stamped and
    /// written only when it differs from the row stored, and its page's `wide_at` stamped
    /// by `PageStamp::apply`, the result read before `stamped`, while bit 15 is open.
    fn write(&mut self, m: usize, change: impl FnOnce(&mut RiskRow)) {
        let stored = self.rows[m];
        let mut refreshed = stored;
        change(&mut refreshed);
        if refreshed != stored {
            let stamp = if self.group_wait {
                PageStamp::On
            } else {
                PageStamp::Off
            };
            stamp
                .apply(
                    &mut self.pages[m / RISK_ROWS_PER_PAGE],
                    &stored,
                    &refreshed,
                    self.now,
                )
                .expect("every page of the model takes a stamp");
            self.rows[m] = refreshed.stamped(&stored, self.now);
        }
    }

    /// Whether market `m` is a market of the book that is not wound down.
    fn unwound(&self, m: usize) -> bool {
        m < self.rows.len() && self.rows[m].wound_down == 0
    }

    /// `mark_debts` over the `debt_waits` that `debt_marks_on` returns: each market named
    /// that is a market of the book, not wound down and whose mark may not act.
    fn mark_debts(&mut self, ids: &[usize]) {
        for &m in ids {
            if self.unwound(m) && !self.rows[m].may_act(self.now) {
                self.write(m, |row| row.debt_waits = 1);
            }
        }
    }

    /// `mark_debts` over the `owing` that `debt_marks_on` returns: each market named that
    /// is a market of the book and not wound down is armed.
    fn owe(&mut self, ids: &[usize]) {
        let now = self.now;
        for &m in ids {
            if self.unwound(m) {
                self.write(m, |row| *row = row.owed(now));
            }
        }
    }

    /// What `settlement_debt_marks` marks or arms for seat `s` as it stands, every market
    /// of the book a seat may hold (the first `MARKETS`) in one group planned to gap
    /// `MIN_GAP_BPS`, the paused ones named: a takeover of its debt marks, else an arming of
    /// its owing marks, which is empty for a seat that is not below zero.
    fn armed(&self, s: usize) -> Op {
        let seat = self.seat(s);
        let market = usize::from(seat.slot_markets[0]).saturating_sub(1);
        let held = self.rows.len().min(MARKETS);
        let book = (0..held).fold(0u64, |mask, m| mask | (1 << m));
        let paused = (0..held)
            .filter(|m| self.rows[*m].status == STATUS_PAUSED)
            .fold(0u64, |mask, m| mask | (1 << m));
        let mut markets = [0u64; GROUPS];
        markets[0] = book;
        let rules = LossRules {
            paused,
            debt_marks: Some(PlannedGaps {
                gap_bps: [MIN_GAP_BPS; GROUPS],
                markets,
            }),
            ..LossRules::default()
        };
        let marks = settlement_debt_marks(
            &self.seats,
            None,
            &self.risks(),
            market,
            self.index[s],
            self.now,
            &rules,
        )
        .expect("the engine reads the marks of every seat of the model");
        let ids = |mask: u64| -> Vec<usize> {
            (0..self.rows.len())
                .filter(|m| mask & (1 << m) != 0)
                .collect()
        };
        if marks.debt_waits != 0 {
            Op::Takeover(ids(marks.debt_waits))
        } else {
            Op::Owe(ids(marks.owing))
        }
    }

    /// Whether an open seat holds a position on market `m`.
    fn held(&self, m: usize) -> bool {
        (0..self.index.len()).any(|s| {
            let seat = self.seat(s);
            seat.is_open() && seat.perp[0].base != 0 && usize::from(seat.slot_markets[0]) == m + 1
        })
    }

    fn health_while_settling(&self, m: usize) -> u8 {
        if self.held(m) {
            ORACLE_SETTLING
        } else {
            ORACLE_HEALTHY
        }
    }

    /// `start_wind_down`: the market paused with the health its open interest calls for
    /// (`mirror_market`), then wound down with its debt and owing marks cleared
    /// (`wound_down_row`), each a write of its own.
    fn wind_down(&mut self, m: usize) -> bool {
        if !self.unwound(m) || self.rows[m].session == SESSION_CLOSED {
            return false;
        }
        let health = self.health_while_settling(m);
        self.write(m, |row| {
            row.status = STATUS_PAUSED;
            row.oracle_health = health;
            row.incident_open = u8::from(health != ORACLE_HEALTHY);
        });
        self.write(m, |row| {
            row.wound_down = 1;
            row.debt_waits = 0;
            row.owing = 0;
        });
        true
    }

    fn settle(&mut self, s: usize, ids: &[usize]) -> bool {
        let seat = *self.seat(s);
        let base = seat.perp[0].base;
        let on = usize::from(seat.slot_markets[0]).checked_sub(1);
        let Some(m) = on.filter(|m| *m < self.rows.len()) else {
            return false;
        };
        if !seat.is_open() || base == 0 || self.rows[m].wound_down == 0 {
            return false;
        }
        let mark = i64::try_from(self.rows[m].mark).unwrap_or(i64::MAX);
        let value = base * mark + seat.perp[0].quote;
        let seat = self.seat_mut(s);
        seat.collateral += value;
        seat.perp[0].base = 0;
        seat.perp[0].quote = 0;
        let health = self.health_while_settling(m);
        self.write(m, |row| {
            row.oracle_health = health;
            row.incident_open = u8::from(health != ORACLE_HEALTHY);
        });
        self.mark_debts(ids);
        true
    }

    fn run(&mut self, op: &Op) -> String {
        let (_, waiting) = self.scope();
        let done = match op {
            Op::Deposit(s, a) => self.deposit(*s, Asset::Collateral, *a),
            Op::Spot(s, a) => self.deposit(*s, Asset::Spot(SPOT_TOKEN), *a),
            Op::Withdraw(s, a) => self.withdraw(*s, *a),
            Op::SpotOut(s, a) => self.spot_out(*s, *a),
            Op::Out(s, a) => self.transfer(*s, *a, false),
            Op::In(s, a) => self.transfer(*s, *a, true),
            Op::Gain(s, a) => {
                let done = self.credit(*s, i64::try_from(*a).unwrap_or(i64::MAX));
                self.bind(*s, done, waiting)
            }
            Op::Lose(s, a) => {
                let done = self.credit(*s, -i64::try_from(*a).unwrap_or(i64::MAX));
                self.bind(*s, done, waiting)
            }
            Op::Trade(s, m, q, p) => {
                let done = self.trade(*s, *m, *q, *p);
                self.bind(*s, done, waiting)
            }
            Op::GiveBack(s) => self.give_back(*s),
            Op::Retake => {
                return match self.retake() {
                    Some(s) => format!("ok {s}"),
                    None => "refused".to_string(),
                }
            }
            Op::Tick(d) => {
                self.now += i64::try_from(*d).unwrap_or(i64::MAX);
                true
            }
            Op::Close(m) => self.session(*m, SESSION_CLOSED),
            Op::Open(m) => self.session(*m, SESSION_OPEN),
            Op::Pause(m) => self.status(*m, STATUS_PAUSED),
            Op::Resume(m) => self.status(*m, STATUS_ACTIVE),
            Op::Price(m, x) => {
                let now = self.now;
                let fits = self.unwound(*m) && *x > 0;
                if fits {
                    self.write(*m, |row| {
                        row.mark = *x;
                        row.publish_time = now;
                    });
                }
                fits
            }
            Op::SetHealth(m, h) => {
                let fits = self.unwound(*m);
                if fits {
                    self.write(*m, |row| {
                        row.oracle_health = h.code();
                        row.incident_open = u8::from(*h != Health::Healthy);
                    });
                }
                fits
            }
            Op::Record(m, x) => {
                let fits = *m < self.rows.len();
                if fits {
                    self.write(*m, |row| row.uncovered_shortfall = *x);
                }
                fits
            }
            Op::Takeover(ids) => {
                self.mark_debts(ids);
                true
            }
            Op::Owe(ids) => {
                self.owe(ids);
                true
            }
            Op::WindDown(m) => self.wind_down(*m),
            Op::Settle(s, ids) => {
                let done = self.settle(*s, ids);
                self.bind(*s, done, waiting)
            }
            Op::Claim(s, a) => self.claim(*s, *a),
            Op::Leave(s, a) => self.leave(*s, *a),
            Op::Group(m, g) => self.regroup(*m, *g),
            Op::Gate(on) => self.gate(*on),
            Op::WithdrawNear(..)
            | Op::OutNear(..)
            | Op::Flatten(..)
            | Op::Empty(..)
            | Op::SpotOutAll(..)
            | Op::TickToEnd(..)
            | Op::CloseOut(..)
            | Op::SettleHeld(..)
            | Op::Vacate(..)
            | Op::ArmHeld(..)
            | Op::LeaveAll(..) => panic!("an operation is resolved before it runs"),
        };
        if done { "ok" } else { "refused" }.to_string()
    }

    fn session(&mut self, m: usize, session: u8) -> bool {
        let fits = self.unwound(m);
        if fits {
            self.write(m, |row| row.session = session);
        }
        fits
    }

    fn status(&mut self, m: usize, status: u8) -> bool {
        let fits = self.unwound(m);
        if fits {
            self.write(m, |row| row.status = status);
        }
        fits
    }

    fn state_line(&self) -> String {
        let (wide, waiting) = self.scope();
        let mut fields = vec![format!(
            "state {} {} {} {} {}",
            self.now,
            flag(self.waiting()),
            flag(self.group_wait),
            flag(wide),
            group_flags(waiting)
        )];
        for (m, row) in self.rows.iter().enumerate() {
            fields.push(format!(
                "{m}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
                flag(row.session == SESSION_CLOSED),
                flag(row.status == STATUS_PAUSED),
                flag(row.wound_down != 0),
                flag(row.debt_waits != 0),
                flag(row.owing != 0),
                flag(row.market_risk().is_fresh(self.now)),
                flag(row.is_unsettled_at(self.now)),
                row.settled_at,
                group_of(row.asset_class).expect("every row of the model has a group")
            ));
        }
        for p in 0..self.pages.len() {
            fields.push(format!("p{p}:{}", self.wide_at(p)));
        }
        for s in 0..self.index.len() {
            let seat = self.seat(s);
            fields.push(format!(
                "{s}:{}:{}:{}:{}:{}:{}:{}",
                flag(seat.is_open()),
                seat.collateral,
                seat.spot[usize::from(SPOT_TOKEN)].available,
                self.principal(s),
                self.limit(s),
                group_flags(self.bits(s)),
                flag(self.waits(s))
            ));
        }
        fields.join(" ")
    }
}

fn env(now: i64, markets: &[MarketRisk]) -> Env<'_> {
    Env {
        now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets,
        hash: sha,
    }
}

fn config_line(settings: &Settings) -> String {
    let markets: Vec<String> = settings
        .markets
        .iter()
        .map(|m| format!("{}:{}:{}:{}", m.max_age, m.im_bps, m.mark, m.group))
        .collect();
    format!(
        "config {} {} {} {START} {}",
        settings.seats,
        settings.markets.len(),
        settings.wait,
        markets.join(" ")
    )
}

fn settings() -> impl Strategy<Value = Settings> {
    let market = (
        prop::sample::select(vec![0u32, 1, 60, 600, 5_000]),
        prop::sample::select(vec![0u16, 500, 1_000, 10_000]),
        prop::sample::select(vec![1u64, 1_000, 1_500]),
        prop::sample::select(vec![0u8, 1, 2]),
    )
        .prop_map(|(max_age, im_bps, mark, group)| Market {
            max_age,
            im_bps,
            mark,
            group,
        });
    let markets = prop_oneof![
        9 => prop::collection::vec(market.clone(), 1..=3),
        1 => prop::collection::vec(market, RISK_ROWS_PER_PAGE + 1),
    ];
    (
        1..=3usize,
        prop::sample::select(vec![0u32, 1, 3_599, 3_600, 3_601, 7_200, 604_800]),
        markets,
    )
        .prop_map(|(seats, wait, markets)| Settings {
            seats,
            wait,
            markets,
        })
}

fn op(settings: &Settings) -> BoxedStrategy<Op> {
    let seats = settings.seats;
    let markets = settings.markets.len();
    let seat = move || 0..seats;
    let market = move || 0..markets;
    let held = move || 0..markets.min(MARKETS);
    let amount = || prop_oneof![Just(0u64), 1..=50u64, 1..=5_000u64, Just(1_000u64)];
    let ids = move || prop::collection::vec(0..=markets, 0..=3);
    let price = || prop::sample::select(vec![1u64, 500, 999, 1_000, 1_001, 1_500, 2_000]);
    let health = || {
        prop::sample::select(vec![
            Health::Healthy,
            Health::Healthy,
            Health::Settling,
            Health::Dislocated,
        ])
    };
    prop_oneof![
        4 => (seat(), amount()).prop_map(|(s, a)| Op::Deposit(s, a)),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::Spot(s, a)),
        3 => (seat(), amount()).prop_map(|(s, a)| Op::Withdraw(s, a)),
        1 => (seat(), amount()).prop_map(|(s, a)| Op::SpotOut(s, a)),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::Out(s, a)),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::In(s, a)),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::Gain(s, a)),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::Lose(s, a)),
        3 => (seat(), held(), prop_oneof![-5..=-1i64, 1..=5i64], price())
            .prop_map(|(s, m, q, p)| Op::Trade(s, m, q, p)),
        1 => seat().prop_map(Op::GiveBack),
        3 => Just(Op::Retake),
        3 => prop::sample::select(vec![
            0u64,
            1,
            59,
            60,
            61,
            300,
            600,
            LAPSE - 1,
            LAPSE,
            LAPSE + 1,
            3_599,
            3_600,
            3_601,
            7_200
        ])
        .prop_map(Op::Tick),
        2 => market().prop_map(Op::Close),
        2 => market().prop_map(Op::Open),
        2 => market().prop_map(Op::Pause),
        2 => market().prop_map(Op::Resume),
        3 => (market(), price()).prop_map(|(m, x)| Op::Price(m, x)),
        2 => (market(), health()).prop_map(|(m, h)| Op::SetHealth(m, h)),
        1 => (market(), prop::sample::select(vec![0u64, 0, 5, 100]))
            .prop_map(|(m, x)| Op::Record(m, x)),
        2 => ids().prop_map(Op::Takeover),
        2 => ids().prop_map(Op::Owe),
        3 => seat().prop_map(Op::ArmHeld),
        2 => market().prop_map(Op::WindDown),
        1 => (seat(), ids()).prop_map(|(s, ms)| Op::Settle(s, ms)),
        2 => ids().prop_map(Op::SettleHeld),
        2 => seat().prop_map(Op::CloseOut),
        2 => seat().prop_map(Op::Vacate),
        4 => (seat(), -2..=2i8).prop_map(|(s, d)| Op::WithdrawNear(s, d)),
        2 => (seat(), -2..=2i8).prop_map(|(s, d)| Op::OutNear(s, d)),
        2 => (seat(), price()).prop_map(|(s, p)| Op::Flatten(s, p)),
        1 => seat().prop_map(Op::Empty),
        1 => seat().prop_map(Op::SpotOutAll),
        2 => (-2..=2i8).prop_map(Op::TickToEnd),
        2 => (seat(), amount()).prop_map(|(s, a)| Op::Claim(s, a)),
        1 => (seat(), amount()).prop_map(|(s, a)| Op::Leave(s, a)),
        2 => seat().prop_map(Op::LeaveAll),
        2 => (market(), prop::sample::select(vec![0u8, 1, 2]))
            .prop_map(|(m, g)| Op::Group(m, g)),
        2 => prop::sample::select(vec![true, true, false]).prop_map(Op::Gate),
    ]
    .boxed()
}

#[derive(Clone, Debug)]
struct Case {
    settings: Settings,
    operations: Vec<Op>,
}

fn case() -> impl Strategy<Value = Case> {
    settings().prop_flat_map(|settings| {
        let seats = settings.seats;
        let start = prop::collection::vec(1_000..=5_000u64, seats).prop_map(|amounts| {
            amounts
                .into_iter()
                .enumerate()
                .map(|(s, a)| Op::Deposit(s, a))
                .collect::<Vec<_>>()
        });
        let rest = prop::collection::vec(op(&settings), 0..=MOST_OPERATIONS - seats - 1);
        (Just(settings), prop::bool::ANY, start, rest).prop_map(
            |(settings, open, mut operations, rest)| {
                if open {
                    operations.insert(0, Op::Gate(true));
                }
                operations.extend(rest);
                Case {
                    settings,
                    operations,
                }
            },
        )
    })
}

impl LeanProcess {
    fn ask(&mut self, line: &str) -> Result<(String, String), String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("{line}: the model did not read it: {reply}"));
        }
        let state = self.read_line()?;
        Ok((reply, state))
    }
}

fn compare(binary: &str, case: &Case) -> Result<(), String> {
    let mut engine = Engine::new(&case.settings);
    let mut model = LeanProcess::start(binary)?;
    let config = config_line(&case.settings);
    let (reply, state) = model.ask(&config)?;
    let ours = engine.state_line();
    if reply != "ok" || state != ours {
        return Err(format!(
            "{config}: model said {reply:?} {state:?}, engine {ours:?}"
        ));
    }
    let planned = case.operations.iter().flat_map(Op::expanded);
    for (step, planned) in planned.enumerate() {
        let op = planned.resolve(&engine);
        let line = op.line();
        let (reply, state) = model.ask(&line)?;
        let answer = engine.run(&op);
        let ours = engine.state_line();
        if answer != reply {
            return Err(format!(
                "step {step} {line}: reply: engine {answer:?}, model {reply:?}"
            ));
        }
        if ours != state {
            return Err(format!(
                "step {step} {line}: state:\n  engine {ours}\n  model  {state}"
            ));
        }
    }
    Ok(())
}

fn named(seats: usize, wait: u32, markets: &[(u32, u16, u64, u8)], operations: Vec<Op>) -> Case {
    Case {
        settings: Settings {
            seats,
            wait,
            markets: markets
                .iter()
                .map(|&(max_age, im_bps, mark, group)| Market {
                    max_age,
                    im_bps,
                    mark,
                    group,
                })
                .collect(),
        },
        operations,
    }
}

const STOPPED_FEED: &str =
    "a stock feed that stops with no write holds a crypto seat bound to no group";
const OWING_WRITE: &str =
    "a price written on a row that owes after the second of its arming does not stamp its page";
const SAME_SECOND: &str =
    "a price written in the second of the arming stamps the page with that second";
const LAPSE_WRITE: &str =
    "the write at which an owing mark lapses leaves the page stamped at the arming";
const PAUSE_PAST_LAPSE: &str =
    "a pause past the lapse holds a record only before the stamp and does not stamp its page";

/// The edges the promises turn on, each as the shortest run that reaches it.
fn named_cases() -> Vec<(&'static str, Case)> {
    use Op::*;
    vec![
        (
            "profit waits until exactly the end of the wait, and no longer",
            named(
                1,
                3_600,
                &[(600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 500),
                    SetHealth(0, Health::Dislocated),
                    WithdrawNear(0, 1),
                    SetHealth(0, Health::Healthy),
                    TickToEnd(-1),
                    WithdrawNear(0, 0),
                    WithdrawNear(0, 1),
                    Tick(1),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a debt mark stays through a stale open and clears at a fresh price",
            named(
                2,
                0,
                &[(60, 1_000, 1_000, 0), (60, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 2_000),
                    Deposit(1, 2_000),
                    Trade(0, 1, 2, 1_000),
                    Close(1),
                    Takeover(vec![0, 1, 2]),
                    Tick(61),
                    Open(1),
                    WithdrawNear(1, 0),
                    Out(1, 1),
                    Price(1, 900),
                    WithdrawNear(1, 1),
                    TickToEnd(0),
                    Out(1, 1),
                ],
            ),
        ),
        (
            "a seat given back takes no principal to its next owner",
            named(
                2,
                7_200,
                &[(600, 500, 1_500, 0)],
                vec![
                    Deposit(0, 3_000),
                    Deposit(1, 1_000),
                    Spot(0, 200),
                    Trade(0, 0, 1, 1_500),
                    Vacate(0),
                    Retake,
                    Gain(0, 800),
                    WithdrawNear(0, 0),
                    Deposit(0, 100),
                    WithdrawNear(0, 1),
                ],
            ),
        ),
        (
            "a paused market is marked, and its mark stays until it resumes at a fresh mark",
            named(
                1,
                3_600,
                &[(600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 500),
                    Pause(0),
                    Takeover(vec![0]),
                    Price(0, 1_000),
                    WithdrawNear(0, 1),
                    Resume(0),
                    TickToEnd(-1),
                    WithdrawNear(0, 1),
                    Tick(1),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a stale or dislocated mark is marked, never refused, and a fresh one clears it",
            named(
                1,
                0,
                &[(60, 1_000, 1_000, 0), (600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 100),
                    Tick(61),
                    SetHealth(1, Health::Dislocated),
                    Takeover(vec![0, 1]),
                    WithdrawNear(0, 1),
                    Price(0, 1_000),
                    SetHealth(1, Health::Healthy),
                    TickToEnd(0),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a wound-down market's settlement marks the named markets whose mark may not act",
            named(
                2,
                3_601,
                &[
                    (600, 1_000, 1_000, 0),
                    (600, 1_000, 1_000, 0),
                    (600, 0, 1, 0),
                ],
                vec![
                    Deposit(0, 5_000),
                    Deposit(1, 5_000),
                    Trade(0, 0, 3, 1_000),
                    Trade(1, 0, -3, 1_000),
                    Close(2),
                    WindDown(0),
                    Settle(0, vec![1, 2, 3]),
                    Settle(1, vec![]),
                    Open(2),
                    Price(2, 2),
                    TickToEnd(0),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "an owing mark holds profit at a stale moment with no write, and lapses after a stretch of acting",
            named(
                1,
                0,
                &[(600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 500),
                    Owe(vec![0]),
                    WithdrawNear(0, 1),
                    TickToEnd(0),
                    WithdrawNear(0, 1),
                    Price(0, 1_000),
                    Tick(600),
                    Price(0, 1_001),
                    Tick(LAPSE - 601),
                    Price(0, 1_000),
                    Tick(1),
                    Price(0, 1_001),
                    TickToEnd(0),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a debt mark opened into an owing mark holds profit again when the feed goes stale",
            named(
                1,
                0,
                &[(600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 500),
                    Close(0),
                    Takeover(vec![0]),
                    Tick(3_600),
                    Open(0),
                    Price(0, 1_000),
                    WithdrawNear(0, 1),
                    Tick(601),
                    TickToEnd(0),
                    WithdrawNear(0, 1),
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a close before the lapse keeps the owing mark, and one after it clears it",
            named(
                1,
                0,
                &[(600, 1_000, 1_000, 0), (600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 1_000),
                    Gain(0, 500),
                    Owe(vec![0, 1]),
                    Tick(600),
                    Price(0, 1_000),
                    Price(1, 1_000),
                    Close(0),
                    Tick(LAPSE - 600),
                    Close(1),
                    TickToEnd(0),
                    WithdrawNear(0, 1),
                    Open(1),
                    Open(0),
                    WithdrawNear(0, 1),
                ],
            ),
        ),
        (
            "a trade result binds the seat to every group then waiting, not only its market's",
            named(
                1,
                0,
                &[(100, 1_000, 10, 0), (100, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    SetHealth(1, Health::Dislocated),
                    Trade(0, 0, 1, 10),
                    Trade(0, 0, -1, 20),
                    SetHealth(1, Health::Healthy),
                    Withdraw(0, 1_010),
                    Withdraw(0, 1_000),
                ],
            ),
        ),
        (
            "an incident older than the wait still binds the seat that trades during it",
            named(
                1,
                0,
                &[(100, 1_000, 10, 0), (100, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    SetHealth(1, Health::Dislocated),
                    Tick(4_000),
                    Trade(0, 0, 1, 10),
                    Trade(0, 0, -1, 20),
                    SetHealth(1, Health::Healthy),
                    Withdraw(0, 1_010),
                    Withdraw(0, 1_000),
                ],
            ),
        ),
        (
            "bit 15 opens only once the wait after a cleared record has passed",
            named(
                2,
                0,
                &[(100, 1_000, 10, 0), (100, 1_000, 10, 1)],
                vec![
                    Deposit(1, 1_000),
                    Gain(1, 10),
                    Record(1, 5),
                    Record(1, 0),
                    Gate(true),
                    TickToEnd(-1),
                    Gate(true),
                    Tick(1),
                    Gate(true),
                    Record(1, 5),
                    Gate(true),
                    Record(1, 0),
                    Withdraw(1, 1_010),
                    TickToEnd(0),
                    Withdraw(1, 1_010),
                ],
            ),
        ),
        (
            STOPPED_FEED,
            named(
                1,
                0,
                &[(100_000, 1_000, 10, 0), (5_000, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Trade(0, 0, 1, 10),
                    Trade(0, 0, -1, 20),
                    Owe(vec![1]),
                    Tick(3_600),
                    Tick(1_400),
                    Tick(1),
                    Withdraw(0, 1_010),
                    Withdraw(0, 1_000),
                ],
            ),
        ),
        (
            OWING_WRITE,
            named(
                1,
                0,
                &[(100_000, 1_000, 10, 0), (5_000, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Gain(0, 10),
                    Owe(vec![1]),
                    Tick(600),
                    Price(1, 10),
                    Tick(2_999),
                    Withdraw(0, 1_010),
                    Tick(1),
                    Withdraw(0, 1_010),
                ],
            ),
        ),
        (
            SAME_SECOND,
            named(
                1,
                0,
                &[(100_000, 1_000, 10, 0), (5_000, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Gain(0, 10),
                    Owe(vec![1]),
                    Price(1, 11),
                    TickToEnd(-1),
                    Withdraw(0, 1_010),
                    Tick(1),
                    Withdraw(0, 1_010),
                ],
            ),
        ),
        (
            LAPSE_WRITE,
            named(
                1,
                0,
                &[(100_000, 1_000, 10, 0), (5_000, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Gain(0, 10),
                    Owe(vec![1]),
                    Tick(LAPSE),
                    Price(1, 11),
                    Tick(3_599 - LAPSE),
                    Withdraw(0, 1_010),
                    Tick(1),
                    Withdraw(0, 1_010),
                ],
            ),
        ),
        (
            PAUSE_PAST_LAPSE,
            named(
                1,
                0,
                &[(100_000, 1_000, 10, 0), (5_000, 1_000, 10, 1)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Gain(0, 10),
                    Owe(vec![1]),
                    Tick(3_599),
                    Withdraw(0, 1_010),
                    Tick(1),
                    Pause(1),
                    Withdraw(0, 1_010),
                ],
            ),
        ),
        (
            "a claim binds every group, and the withdrawal that empties a seat gives it back bare",
            named(
                2,
                0,
                &[(600, 1_000, 1_000, 0), (600, 1_000, 1_000, 2)],
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Deposit(1, 500),
                    SetHealth(0, Health::Dislocated),
                    Claim(0, 50),
                    Gain(1, 10),
                    SetHealth(0, Health::Healthy),
                    Leave(1, 510),
                    Leave(1, 500),
                    Withdraw(0, 1_050),
                    TickToEnd(0),
                    LeaveAll(1),
                    Retake,
                    WithdrawNear(0, 0),
                ],
            ),
        ),
        (
            "a market changes group only once settled and out of its wait, or to its own group",
            named(
                1,
                0,
                &[(600, 1_000, 1_000, 0), (600, 1_000, 1_000, 1)],
                vec![
                    Deposit(0, 1_000),
                    Record(0, 5),
                    Group(0, 1),
                    Group(0, 0),
                    Record(0, 0),
                    Group(0, 2),
                    TickToEnd(0),
                    Group(0, 2),
                    Owe(vec![0]),
                    TickToEnd(0),
                    Group(0, 1),
                    Group(0, 2),
                ],
            ),
        ),
        (
            "a record on the second page stamps that page and holds every seat",
            named(
                1,
                0,
                &[
                    [(600, 1_000, 1_000, 0); RISK_ROWS_PER_PAGE].as_slice(),
                    &[(600, 1_000, 1_000, 2)],
                ]
                .concat(),
                vec![
                    Gate(true),
                    Deposit(0, 1_000),
                    Gain(0, 10),
                    Record(8, 5),
                    Record(8, 0),
                    Withdraw(0, 1_010),
                    TickToEnd(0),
                    Withdraw(0, 1_010),
                ],
            ),
        ),
        (
            "a seat not below zero arms nothing, and one below zero arms its leg that may act",
            named(
                1,
                0,
                &[(600, 1_000, 1_000, 0)],
                vec![
                    Deposit(0, 2_000),
                    Trade(0, 0, 1, 1_000),
                    ArmHeld(0),
                    Price(0, 1),
                    Lose(0, 1_500),
                    ArmHeld(0),
                    WithdrawNear(0, 1),
                    Close(0),
                    Tick(601),
                    ArmHeld(0),
                    TickToEnd(1),
                ],
            ),
        ),
    ]
}

/// The arming the engine decides for the seat of the last named case, read without the
/// model: a seat whose equity is not below zero arms nothing, and one below zero arms the
/// market of its leg that may act.
#[test]
fn a_seat_arms_its_leg_that_may_act_only_once_it_is_below_zero() {
    let (_, case) = named_cases()
        .into_iter()
        .last()
        .expect("the named cases end with the arming one");
    let mut engine = Engine::new(&case.settings);
    let mut armed = Vec::new();
    for planned in case.operations.iter().flat_map(Op::expanded) {
        let op = planned.resolve(&engine);
        if matches!(planned, Op::ArmHeld(..)) {
            armed.push(op.line());
        }
        engine.run(&op);
    }
    assert_eq!(armed, ["owe -", "owe 0", "takeover 0"]);
}

/// The engine's replies to the named case `name`, read without the model, and after each
/// whether seat 0's profit waits.
fn replies(name: &str) -> (Vec<String>, Vec<bool>) {
    let (_, case) = named_cases()
        .into_iter()
        .find(|(named, _)| *named == name)
        .expect("the case is named");
    let mut engine = Engine::new(&case.settings);
    case.operations
        .iter()
        .flat_map(Op::expanded)
        .map(|planned| {
            let op = planned.resolve(&engine);
            let reply = engine.run(&op);
            (reply, engine.waits(0))
        })
        .unzip()
}

/// With bit 15 open: a stock feed that stops after an arming holds a seat bound to no
/// group from the second its mark goes stale, with no row written; a write of a row that
/// owes stamps its page only when it leaves `settled_at` at its moment, so a price written
/// in the second of the arming leaves the stamp at that second, and neither a later price,
/// nor the write at which the mark lapses, nor a pause past the lapse, which holds a record
/// only before `stamped` ends the mark, holds a seat past the exchange-wide wait.
#[test]
fn an_owing_mark_holds_every_seat_through_its_page_and_at_the_moment() {
    let ok = |n: usize| vec!["ok".to_string(); n];
    let refused = || vec!["refused".to_string()];
    let (answers, waits) = replies(STOPPED_FEED);
    assert_eq!(answers, [ok(8), refused(), ok(1)].concat());
    assert_eq!(
        waits,
        [false, false, false, false, true, false, false, true, true, true],
        "the seat waits after the arming, not after the wait, and again once the mark is stale"
    );
    assert_eq!(replies(OWING_WRITE).0, [ok(7), refused(), ok(2)].concat());
    assert_eq!(replies(SAME_SECOND).0, [ok(6), refused(), ok(2)].concat());
    assert_eq!(replies(LAPSE_WRITE).0, [ok(7), refused(), ok(2)].concat());
    assert_eq!(
        replies(PAUSE_PAST_LAPSE).0,
        [ok(5), refused(), ok(3)].concat()
    );
}

#[test]
fn every_kind_of_operation_is_generated() {
    let counts = ClassCounts::<CLASSES>::new();
    let mut runner = TestRunner::deterministic();
    for _ in 0..CASES {
        let case = case().new_tree(&mut runner).unwrap().current();
        assert!(case.operations.len() <= MOST_OPERATIONS);
        for op in &case.operations {
            counts.count(op.class());
        }
    }
    for class in 0..CLASSES {
        assert!(
            counts.counted(class) > 0,
            "operation class {class} is never generated"
        );
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_principal_and_profit_wait_agree_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "loss");
    for (name, case) in named_cases() {
        compare(&binary, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&case(), |case| {
            compare(&binary, &case).map_err(|why| {
                TestCaseError::fail(format!(
                    "{why}\nconfig {}\nops {:?}",
                    config_line(&case.settings),
                    case.operations
                ))
            })
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}

const BOUND_REGRESSIONS_FILE: &str = "proptest-regressions/lean_loss_bounds.txt";
const BOUND_CASES: u32 = 300;
/// What every seat but a target holds, so it never runs short of margin.
const DEEP: u64 = 1_000_000;
/// The silence a wind-down's start reads.
const DEAD_AFTER: u32 = 3_600;

/// One `bound` line and the engine's answer to it.
type Asked = (String, String);

/// What the margin rule reads of a perp market.
#[derive(Clone, Copy, Debug)]
struct MarginFields {
    max_move: u16,
    funding_cap: u16,
    interval: i64,
    publish_gap: u16,
    mm: u16,
    penalty: u16,
}

impl MarginFields {
    fn params(&self) -> MarketParams {
        MarketParams {
            max_move_bps: self.max_move,
            funding_cap_bps: self.funding_cap,
            funding_interval: self.interval,
            min_publish_gap: self.publish_gap,
            mm_bps: self.mm,
            liq_penalty_bps: self.penalty,
            ..free_perp()
        }
    }

    fn word(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}",
            self.max_move, self.funding_cap, self.interval, self.publish_gap, self.mm, self.penalty
        )
    }
}

/// A target with one position of `lots` taken over after the mark moves `crash_bps`
/// against it, under `room` and on a settling mark or not.
#[derive(Clone, Copy, Debug)]
struct Takeover {
    long: bool,
    lots: u64,
    spare: u64,
    crash_bps: u64,
    penalty: u16,
    share: u16,
    insurance: u64,
    fee: u64,
    room: Option<u64>,
    settling: bool,
}

/// A target with one position and the house against it, holding `extra` lots more
/// against a third seat.
#[derive(Clone, Copy, Debug)]
struct HouseCase {
    long: bool,
    lots: u64,
    extra: u64,
    spare: u64,
    house_spare: u64,
    crash_bps: u64,
}

/// A long target left in debt by a takeover, then repaying `repaid_percent` of it before a
/// cover under `room` and a reconcile sweep.
#[derive(Clone, Copy, Debug)]
struct CoverCase {
    lots: u64,
    spare: u64,
    crash_bps: u64,
    insurance: u64,
    fee: u64,
    repaid_percent: u64,
    room: Option<u64>,
}

/// Seats that trade, then a wind-down at `MARK` moved by `offset`, then the settlement of
/// the seats in `order`, named any number of times.
#[derive(Clone, Debug)]
struct SettleCase {
    traders: usize,
    trades: Vec<(usize, usize, u64, u64)>,
    offset: u64,
    above: bool,
    order: Vec<usize>,
}

#[derive(Clone, Debug)]
enum BoundCase {
    Margin(u8, Option<MarginFields>, MarginFields),
    Group(
        [u16; GROUPS],
        [u16; GROUPS],
        u64,
        Vec<Exposure>,
        Exposure,
        Exposure,
    ),
    Room([u16; GROUPS], i64, [u64; GROUPS], usize),
    Takeover(Takeover),
    House(HouseCase),
    Cover(CoverCase),
    Settle(SettleCase),
}

impl BoundCase {
    fn asked(&self) -> Vec<Asked> {
        match self {
            BoundCase::Margin(keeper, before, after) => margin_asked(*keeper, *before, *after),
            BoundCase::Group(gaps, shares, insurance, others, before, after) => {
                group_asked(*gaps, *shares, *insurance, others, *before, *after)
            }
            BoundCase::Room(shares, insurance, spent, group) => {
                room_asked(*shares, *insurance, *spent, *group)
            }
            BoundCase::Takeover(case) => takeover_asked(case),
            BoundCase::House(case) => house_asked(case),
            BoundCase::Cover(case) => cover_asked(case),
            BoundCase::Settle(case) => settle_asked(case),
        }
    }
}

fn joined<T: ToString>(values: &[T], separator: &str) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(separator)
}

fn room_word(room: Option<u64>) -> String {
    room.map_or("-".to_string(), |room| room.to_string())
}

fn exposure_word(exposure: &Exposure) -> String {
    format!(
        "{}:{}:{}:{}",
        exposure.group, exposure.mark, exposure.open_interest_cap, exposure.liq_penalty_bps
    )
}

fn signed(amount: u64) -> i64 {
    i64::try_from(amount).unwrap()
}

/// `margin_deficit` and `check_margin_change`.
fn margin_asked(keeper: u8, before: Option<MarginFields>, after: MarginFields) -> Vec<Asked> {
    let deficit = match margin_deficit(&after.params(), keeper) {
        Ok(deficit) => format!("deficit {deficit}"),
        Err(EngineError::InvalidMarketParams) => "deficit none".to_string(),
        Err(error) => panic!("margin_deficit: {error:?}"),
    };
    let before_params = before.map(|fields| fields.params());
    let change = match check_margin_change(before_params.as_ref(), &after.params(), keeper) {
        Ok(()) => "ok",
        Err(EngineError::SizingMarginUnfit) => "unfit",
        Err(EngineError::InvalidMarketParams) => "none",
        Err(error) => panic!("check_margin_change: {error:?}"),
    };
    let before_word = before.map_or("-".to_string(), |fields| fields.word());
    vec![
        (format!("bound margin {keeper} {}", after.word()), deficit),
        (
            format!("bound marginchange {keeper} {before_word} {}", after.word()),
            change.to_string(),
        ),
    ]
}

/// `check_group_change` of `before` into `after` beside `others`, and `Exposure::loss` of
/// each market at its group's gap.
fn group_asked(
    gaps: [u16; GROUPS],
    shares: [u16; GROUPS],
    insurance: u64,
    others: &[Exposure],
    before: Exposure,
    after: Exposure,
) -> Vec<Asked> {
    let settings = SizingSettings {
        keeper_steps: 1,
        gap_bps: gaps,
        share_bps: shares,
    };
    let verdict = match check_group_change(&settings, others, before, after, insurance) {
        Ok(()) => "ok",
        Err(EngineError::SizingCapUnplaced) => "unplaced",
        Err(EngineError::SizingGroupUnfit) => "unfit",
        Err(error) => panic!("check_group_change: {error:?}"),
    };
    let listed = if others.is_empty() {
        "-".to_string()
    } else {
        joined(&others.iter().map(exposure_word).collect::<Vec<_>>(), ",")
    };
    let mut asked = vec![(
        format!(
            "bound group {} {} {insurance} {} {} {listed}",
            joined(&gaps, ":"),
            joined(&shares, ":"),
            exposure_word(&before),
            exposure_word(&after)
        ),
        verdict.to_string(),
    )];
    for exposure in others.iter().chain([&before, &after]) {
        let gap = gaps[exposure.group];
        let loss = exposure.loss(gap).unwrap();
        asked.push((
            format!("bound loss {} {gap}", exposure_word(exposure)),
            format!("loss {loss}"),
        ));
    }
    asked
}

/// `group_room`.
fn room_asked(
    shares: [u16; GROUPS],
    insurance: i64,
    spent: [u64; GROUPS],
    group: usize,
) -> Vec<Asked> {
    let settings = SizingSettings {
        keeper_steps: 1,
        gap_bps: [MIN_GAP_BPS; GROUPS],
        share_bps: shares,
    };
    let room = group_room(&settings, group, insurance, &spent).unwrap();
    vec![(
        format!(
            "bound room {} {insurance} {} {group}",
            joined(&shares, ":"),
            joined(&spent, ":")
        ),
        format!("room {room}"),
    )]
}

fn deposit_if(w: &mut World, seat: u32, amount: u64) {
    if amount > 0 {
        w.deposit(seat, Asset::Collateral, amount).unwrap();
    }
}

/// `MARK` moved `crash_bps` against a long, or for a short.
fn crashed(crash_bps: u64, long: bool) -> u64 {
    let moved = MARK * crash_bps / 10_000;
    if long {
        MARK - moved
    } else {
        MARK + moved
    }
}

/// The engine's `liquidate_with`, the keeper taking all it may of `target` on `m`.
fn liquidate_by(
    w: &mut World,
    m: usize,
    keeper: u32,
    target: u32,
    rules: &LossRules,
) -> (LiquidationOutcome, LossTally) {
    let risks = w.risks();
    let env = env(w.now, &risks);
    let key = w.key(keeper);
    let long = w.slot(target, m).base > 0;
    let request = LiquidationRequest {
        target,
        size: u64::MAX,
        worst_price: if long { u64::MAX } else { 0 },
    };
    let state = &mut w.markets[m];
    let mut view = state.as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let trader = Trader {
        seat: keeper,
        owner: &key,
    };
    liquidate_with(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        trader,
        &request,
        rules,
    )
    .unwrap()
}

fn rules(room: Option<u64>, house: Option<u32>, settling: bool) -> LossRules {
    LossRules {
        insurance_room: room,
        house,
        settling,
        paused: 0,
        debt_marks: None,
    }
}

/// The penalty a takeover charges, read from its price and what the insurance seat got,
/// and, when it leaves the target flat, the payment of its debt, read at the moment of the
/// payment: the target's collateral then, and the payers' before they paid.
fn takeover_asked(case: &Takeover) -> Vec<Asked> {
    let params = MarketParams {
        liq_penalty_bps: case.penalty,
        liq_insurance_share_bps: case.share,
        ..free_perp()
    };
    let (mut w, m) = perp_world(params);
    let target = funded(&mut w, case.lots * 100 + case.spare);
    let other = funded(&mut w, DEEP);
    let keeper = funded(&mut w, DEEP);
    if case.long {
        buy_from(&mut w, m, target, other, MARK, case.lots);
    } else {
        buy_from(&mut w, m, other, target, MARK, case.lots);
    }
    deposit_if(&mut w, INSURANCE_SEAT, case.insurance);
    deposit_if(&mut w, FEE_SEAT, case.fee);
    let mark = crashed(case.crash_bps, case.long);
    w.set_price(m, mark);
    if case.settling {
        w.markets[m].params.oracle_health = ORACLE_SETTLING;
    }
    let equity = margins(w.seat(target), &w.risks()).0;
    let before = w.seat(target).collateral;
    let rules = rules(case.room, None, case.settling);
    let (outcome, _) = liquidate_by(&mut w, m, keeper, target, &rules);
    if outcome.status != LiquidationStatus::Liquidated {
        return Vec::new();
    }
    let per_lot = mark.abs_diff(outcome.price);
    let penalty = u128::from(per_lot) * u128::from(outcome.liquidated);
    let share = u64::try_from((penalty * u128::from(case.share)).div_ceil(10_000)).unwrap();
    let left_over = outcome.penalty_to_insurance.checked_sub(share).unwrap();
    let mut asked = vec![(
        format!(
            "bound penalty {mark} {} {equity} {}",
            case.penalty, case.lots
        ),
        format!("penalty {per_lot} {left_over}"),
    )];
    if w.slot(target, m).base == 0 {
        let paid = signed(outcome.insurance_paid) + signed(outcome.fee_seat_paid);
        let at_payment = w.seat(target).collateral - paid;
        let insurance = w.seat(INSURANCE_SEAT).collateral + signed(outcome.insurance_paid);
        let fee = w.seat(FEE_SEAT).collateral + signed(outcome.fee_seat_paid);
        asked.push((
            format!(
                "bound shortfall {before} {at_payment} {} {insurance} {fee}",
                room_word(case.room)
            ),
            format!(
                "paid {} {} {}",
                outcome.insurance_paid, outcome.fee_seat_paid, outcome.uncovered
            ),
        ));
    }
    asked
}

/// What the house takes of a target, and at what price, beside the target's equity and the
/// house's equity less its maintenance as they stand before the call.
fn house_asked(case: &HouseCase) -> Vec<Asked> {
    let (mut w, m) = perp_world(free_perp());
    let target = funded(&mut w, case.lots * 100 + case.spare);
    let house = funded(&mut w, (case.lots + case.extra) * 100 + case.house_spare);
    let other = funded(&mut w, DEEP);
    let keeper = funded(&mut w, DEEP);
    if case.long {
        buy_from(&mut w, m, target, house, MARK, case.lots);
        if case.extra > 0 {
            buy_from(&mut w, m, other, house, MARK, case.extra);
        }
    } else {
        buy_from(&mut w, m, house, target, MARK, case.lots);
        if case.extra > 0 {
            buy_from(&mut w, m, house, other, MARK, case.extra);
        }
    }
    let mark = crashed(case.crash_bps, case.long);
    w.set_price(m, mark);
    let risks = w.risks();
    let equity = margins(w.seat(target), &risks).0;
    let (house_equity, _, house_maintenance) = margins(w.seat(house), &risks);
    let room = house_equity * 10_000 - house_maintenance;
    let house_lots = w.slot(house, m).base.unsigned_abs();
    let mm = w.markets[m].params.mm_bps;
    let (_, tally) = liquidate_by(&mut w, m, keeper, target, &rules(None, Some(house), false));
    let taken = if tally.house_lots == 0 {
        "take 0 0".to_string()
    } else {
        format!("take {} {}", tally.house_lots, tally.house_price)
    };
    vec![(
        format!(
            "bound house {mark} {mm} {equity} {} {} {house_lots} {room}",
            case.lots,
            flag(case.long)
        ),
        taken,
    )]
}

/// A cover of a flat seat's debt, then a sweep of the whole table.
fn cover_asked(case: &CoverCase) -> Vec<Asked> {
    let (mut w, m) = perp_world(free_perp());
    let target = funded(&mut w, case.lots * 100 + case.spare);
    let other = funded(&mut w, DEEP);
    let keeper = funded(&mut w, DEEP);
    buy_from(&mut w, m, target, other, MARK, case.lots);
    w.set_price(m, crashed(case.crash_bps, true));
    liquidate_by(&mut w, m, keeper, target, &rules(None, None, false));
    let record = w.markets[m].params.uncovered_shortfall;
    let collateral = w.seat(target).collateral;
    if collateral >= 0 || record == 0 || w.slot(target, m).base != 0 {
        return Vec::new();
    }
    deposit_if(
        &mut w,
        target,
        collateral.unsigned_abs() * case.repaid_percent / 100,
    );
    deposit_if(&mut w, INSURANCE_SEAT, case.insurance);
    deposit_if(&mut w, FEE_SEAT, case.fee);
    let debt = w.seat(target).collateral.unsigned_abs();
    let insurance = w.seat(INSURANCE_SEAT).collateral;
    let fee = w.seat(FEE_SEAT).collateral;
    let tally = {
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let params = &mut w.markets[m].params;
        cover_shortfall_with(&mut ledger, params, None, target, case.room).unwrap()
    };
    let mut asked = vec![(
        format!(
            "bound cover {debt} {record} {} {insurance} {fee}",
            room_word(case.room)
        ),
        format!(
            "paid {} {}",
            tally.insurance_spent,
            tally.paid - tally.insurance_spent
        ),
    )];
    let owed = w.flat_debt();
    let recorded = w.markets[m].params.uncovered_shortfall;
    w.reconcile();
    asked.push((
        format!("bound reconcile {owed} {recorded}"),
        format!("records {}", w.markets[m].params.uncovered_shortfall),
    ));
    asked
}

/// A wind-down's settlement of the seats named, in order, against what each seat held.
fn settle_asked(case: &SettleCase) -> Vec<Asked> {
    let (mut w, m) = perp_world(free_perp());
    let traders: Vec<u32> = (0..case.traders).map(|_| funded(&mut w, DEEP)).collect();
    let pick = |index: usize| traders[index % traders.len()];
    for &(buyer, seller, step, size) in &case.trades {
        let (buyer, seller) = (pick(buyer), pick(seller));
        if buyer != seller {
            buy_from(&mut w, m, buyer, seller, 960 + 10 * step, size);
        }
    }
    let published = w.markets[m].price.publish_time;
    let feed = DeadFeed {
        now: published + i64::from(DEAD_AFTER),
        dead_after: DEAD_AFTER,
        source_publish_time: published,
        observed_publish_time: Some(published),
        incident_since: 0,
        session: SESSION_OPEN,
        session_changed_at: 0,
    };
    let price = if case.above {
        MARK + case.offset
    } else {
        MARK - case.offset
    };
    let mut wind_down = WindDown::default();
    let mut view = w.markets[m].as_mut();
    start_wind_down(&mut view, &mut wind_down, &feed, price, Starter::Admin).unwrap();
    let holdings: Vec<String> = traders
        .iter()
        .map(|&seat| {
            let slot = w.slot(seat, m);
            format!("1:{}:{}:{}", w.seat(seat).collateral, slot.base, slot.quote)
        })
        .collect();
    let order: Vec<usize> = case
        .order
        .iter()
        .map(|index| index % traders.len())
        .collect();
    for &index in &order {
        let mut view = w.markets[m].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        settle_wound_down(
            &mut ledger,
            &mut view,
            &mut journal,
            None,
            &mut wind_down,
            traders[index],
            None,
        )
        .unwrap()
        .unwrap();
    }
    let settled: Vec<String> = traders
        .iter()
        .map(|&seat| format!("{}:{}", w.seat(seat).collateral, w.slot(seat, m).base))
        .collect();
    let named = if order.is_empty() {
        "-".to_string()
    } else {
        joined(&order, ",")
    };
    vec![(
        format!("bound settle {price} {named} {}", holdings.join(" ")),
        format!("settled {}", settled.join(" ")),
    )]
}

fn margin_fields() -> impl Strategy<Value = MarginFields> {
    (
        0u16..=2_000,
        0u16..=500,
        prop_oneof![Just(0i64), 1i64..=28_800],
        0u16..=600,
        1u16..=10_000,
        0u16..=1_000,
    )
        .prop_map(
            |(max_move, funding_cap, interval, publish_gap, mm, penalty)| MarginFields {
                max_move,
                funding_cap,
                interval,
                publish_gap,
                mm,
                penalty,
            },
        )
}

fn exposure() -> impl Strategy<Value = Exposure> {
    (0..GROUPS, 0u64..=3_000, 0u64..=60, 0u16..=800).prop_map(
        |(group, mark, open_interest_cap, liq_penalty_bps)| Exposure {
            group,
            mark,
            open_interest_cap,
            liq_penalty_bps,
        },
    )
}

fn group_case() -> impl Strategy<Value = BoundCase> {
    (
        proptest::array::uniform3(MIN_GAP_BPS..=10_000u16),
        proptest::array::uniform3(0u16..=5_000),
        0u64..=300_000,
        proptest::collection::vec(exposure(), 0..4),
        exposure(),
        0u8..3,
        0u64..=60,
        0u64..=3_000,
    )
        .prop_map(
            |(gaps, shares, insurance, others, before, change, cap, mark)| {
                let after = match change {
                    0 => Exposure {
                        open_interest_cap: cap,
                        ..before
                    },
                    1 => Exposure {
                        open_interest_cap: cap,
                        mark,
                        ..before
                    },
                    _ => Exposure {
                        group: (before.group + 1) % GROUPS,
                        open_interest_cap: cap,
                        ..before
                    },
                };
                BoundCase::Group(gaps, shares, insurance, others, before, after)
            },
        )
}

fn takeover_case() -> impl Strategy<Value = BoundCase> {
    (
        any::<bool>(),
        1u64..=60,
        0u64..=6_000,
        0u64..=3_000,
        1u16..=150,
        0u16..=10_000,
        0u64..=5_000,
        0u64..=5_000,
        proptest::option::of(0u64..=5_000),
        any::<bool>(),
    )
        .prop_map(
            |(long, lots, spare, crash_bps, penalty, share, insurance, fee, room, settling)| {
                BoundCase::Takeover(Takeover {
                    long,
                    lots,
                    spare,
                    crash_bps,
                    penalty,
                    share,
                    insurance,
                    fee,
                    room,
                    settling,
                })
            },
        )
}

fn house_case() -> impl Strategy<Value = BoundCase> {
    (
        any::<bool>(),
        1u64..=60,
        0u64..=60,
        0u64..=6_000,
        0u64..=6_000,
        0u64..=4_000,
    )
        .prop_map(|(long, lots, extra, spare, house_spare, crash_bps)| {
            BoundCase::House(HouseCase {
                long,
                lots,
                extra,
                spare,
                house_spare,
                crash_bps,
            })
        })
}

fn cover_case() -> impl Strategy<Value = BoundCase> {
    (
        1u64..=60,
        0u64..=3_000,
        1_600u64..=3_000,
        0u64..=5_000,
        0u64..=5_000,
        0u64..=99,
        proptest::option::of(0u64..=5_000),
    )
        .prop_map(
            |(lots, spare, crash_bps, insurance, fee, repaid_percent, room)| {
                BoundCase::Cover(CoverCase {
                    lots,
                    spare,
                    crash_bps,
                    insurance,
                    fee,
                    repaid_percent,
                    room,
                })
            },
        )
}

fn settle_case() -> impl Strategy<Value = BoundCase> {
    (
        2usize..=4,
        proptest::collection::vec((0usize..4, 0usize..4, 0u64..=8, 1u64..=20), 0..8),
        0u64..=30,
        any::<bool>(),
        proptest::collection::vec(0usize..4, 0..10),
    )
        .prop_map(|(traders, trades, offset, above, order)| {
            BoundCase::Settle(SettleCase {
                traders,
                trades,
                offset,
                above,
                order,
            })
        })
}

fn bound_case() -> impl Strategy<Value = BoundCase> {
    prop_oneof![
        (
            1u8..=MAX_KEEPER_STEPS,
            proptest::option::of(margin_fields()),
            margin_fields()
        )
            .prop_map(|(keeper, before, after)| BoundCase::Margin(keeper, before, after)),
        group_case(),
        (
            proptest::array::uniform3(0u16..=10_000),
            -1_000_000i64..=1_000_000_000,
            proptest::array::uniform3(0u64..=1_000_000_000),
            0..GROUPS,
        )
            .prop_map(|(shares, insurance, spent, group)| {
                BoundCase::Room(shares, insurance, spent, group)
            }),
        takeover_case(),
        house_case(),
        cover_case(),
        settle_case(),
    ]
}

fn compare_bounds(binary: &str, case: &BoundCase) -> Result<(), String> {
    let mut model = LeanProcess::start(binary)?;
    for (line, ours) in case.asked() {
        model.send_line(&line)?;
        let theirs = model.read_line()?;
        if theirs != ours {
            return Err(format!("{line}: engine {ours:?}, model {theirs:?}"));
        }
    }
    Ok(())
}

/// The generated bound cases reach every query, and the answers that make a comparison
/// worth having: a margin rule that fits and one that misses, each verdict of the group
/// rule, a takeover that leaves a debt, a house that takes, a cover that pays.
#[test]
fn every_kind_of_bound_is_asked() {
    let mut runner = TestRunner::deterministic();
    let mut answers: Vec<String> = Vec::new();
    let mut settling_takeovers = 0;
    for _ in 0..BOUND_CASES {
        let case = bound_case().new_tree(&mut runner).unwrap().current();
        let asked = case.asked();
        if matches!(&case, BoundCase::Takeover(takeover) if takeover.settling) && !asked.is_empty()
        {
            settling_takeovers += 1;
        }
        for (line, answer) in asked {
            let kind = line.split(' ').nth(1).unwrap().to_string();
            answers.push(format!("{kind} {answer}"));
        }
    }
    assert!(
        settling_takeovers > 0,
        "no takeover acts on a settling mark"
    );
    let seen = |prefix: &str| answers.iter().any(|answer| answer.starts_with(prefix));
    let reached = [
        "margin deficit 0",
        "marginchange ok",
        "marginchange unfit",
        "loss ",
        "group ok",
        "group unplaced",
        "group unfit",
        "room ",
        "penalty ",
        "shortfall paid",
        "house take 0",
        "cover paid",
        "reconcile records",
        "settle settled",
    ];
    for prefix in reached {
        assert!(seen(prefix), "no case answers {prefix:?}");
    }
    let numbers = |answer: &str| -> Vec<u64> {
        answer
            .split(' ')
            .filter_map(|word| word.parse().ok())
            .collect()
    };
    let positive_at = |prefix: &str, position: usize| {
        answers.iter().any(|answer| {
            answer.starts_with(prefix)
                && numbers(answer)
                    .get(position)
                    .is_some_and(|&value| value > 0)
        })
    };
    let positive = [
        ("margin deficit", 0),
        ("house take", 0),
        ("penalty", 1),
        ("shortfall paid", 0),
        ("shortfall paid", 1),
        ("shortfall paid", 2),
        ("cover paid", 0),
        ("cover paid", 1),
    ];
    for (prefix, position) in positive {
        assert!(
            positive_at(prefix, position),
            "no {prefix:?} answer has number {position} above zero"
        );
    }
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_loss_bounds_agree_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "loss");
    let config = Config {
        cases: BOUND_CASES,
        ..lean_config(BOUND_REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&bound_case(), |case| {
            compare_bounds(&binary, &case)
                .map_err(|why| TestCaseError::fail(format!("{why}\n{case:?}")))
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
}
