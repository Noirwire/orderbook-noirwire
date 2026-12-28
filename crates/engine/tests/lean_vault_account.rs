//! The vault account against the Lean model of it. The model is an executable that reads one
//! operation per line from stdin and answers each with its result, then the state of the
//! account on a second line (protocol at the top of `lean/VaultAccountMain.lean`).
//!
//! The engine side is a `VaultState` on a ledger with one perp market: the vault seat, the
//! escrow seat, a funder seat for the bootstrap, a counterparty seat for trades, and one seat
//! for each of owners 1 to 8. Owner `n` is a key derived from `n`; owner 0 is the zero key.
//! Every case starts with an `init` of valid limits at a
//! drawn time, then runs any sequence of bootstraps, door and allow changes, limit changes,
//! deposit, cancel and withdrawal requests, claims, closes and trades, with the clock moving
//! between them.
//!
//! How the engine's calls are sent to the model:
//!
//! - `trade` moves collateral straight between the vault seat and the counterparty seat,
//!   never below zero on the vault seat: a seat with no position and negative collateral
//!   would break the ledger's own rule (RULES 13.9b), so the model's negative seat is not
//!   reached.
//! - The vault seat holds `lots` open bid lots on the market and no position, so its equity
//!   is its collateral and its room above initial margin is the collateral less the lots'
//!   initial margin rounded up, or nothing while the market records a shortfall. A close is
//!   sent with that equity and room when its mark is usable by the contract's rule (no lots,
//!   or a fresh mark published from the cutoff to `mark_age` after it and no older than
//!   `mark_age`), and without them otherwise. The engine computes both itself, so the close
//!   checks the engine's strike against that rule too.
//! - A bootstrap above `VAULT_BOOT_EQUITY_MAX` or priced above an atom a share is refused by
//!   the program only (R5): the model accepts it. Such a bootstrap is not sent; the engine
//!   must refuse it `VaultOutOfBounds` and change nothing, unless the model's own checks
//!   refuse it first, and then it is sent and both must refuse alike.
//! - Owner 0 is sent for allow, cancel and withdraw only: a deposit or claim needs a seat its
//!   owner signs for, and the zero key has none.
//!
//! Not covered: the pause, the requester's and the vault's seat checks, a seat that would
//! empty, the bot key, the overflow store, an open door (the program never sets one) and so a
//! full table on a deposit, and positions on the vault seat (funding and settlement).
//!
//! The world in the state line is every seat but the two vault seats, less what the test
//! funded them with. The test is ignored so a plain `cargo test` needs no Lean; `make lean`
//! builds the model and runs it with `NOIRWIRE_LEAN_VAULT_ACCOUNT` set to the executable.

mod common;

use bytemuck::Zeroable;
use common::lean::{lean_config, model_binary, ClassCounts, LeanProcess};
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::collections::HashMap;

const VARIABLE: &str = "NOIRWIRE_LEAN_VAULT_ACCOUNT";
const REGRESSIONS_FILE: &str = "proptest-regressions/lean_vault_account.txt";
const CASES: u32 = 600;
const MOST_STEPS: usize = 50;
const ENTRIES: usize = 64;
const MOST_OWNERS: u64 = 6;
/// Owners with a seat, opened before the vault seat's lots are written, which the world's
/// own checks of the book would refuse.
const SEATED_OWNERS: u64 = 8;
const VAULT_OWNER: [u8; 32] = [0xAA; 32];
const SEAT_CASH: u64 = 1 << 50;
const MARKET: usize = 0;

fn key(owner: u64) -> [u8; 32] {
    if owner == 0 {
        return [0; 32];
    }
    let mut key = [0xC0; 32];
    key[..8].copy_from_slice(&owner.to_le_bytes());
    key
}

fn owner_of(key: &[u8; 32]) -> u64 {
    let mut number = [0; 8];
    number.copy_from_slice(&key[..8]);
    u64::from_le_bytes(number)
}

#[derive(Clone, Copy, Debug)]
enum DoorMode {
    Closed,
    Allowlist,
    Open,
}

#[derive(Clone, Debug)]
enum Step {
    Boot(u64, u64),
    Door(DoorMode),
    Allow(u64, bool),
    Limits(VaultLimits),
    Deposit(u64, u64),
    Cancel(u64),
    /// Withdraws this many quarters of the owner's free shares, plus `extra`.
    Withdraw(u64, u8, u64),
    Claim(u64),
    /// A close at the cutoff plus the first number, with the mark published at the cutoff
    /// plus the second.
    Close(i64, i64),
    Trade(i64),
    Wait(i64),
    Hold(u64),
    /// Whether the market records a shortfall at the next closes. A shortfall refuses every
    /// withdrawal, the debit check the model leaves out, so it is set for closes only.
    Shortfall(bool),
}

#[derive(Clone, Debug)]
struct Case {
    limits: VaultLimits,
    start: i64,
    steps: Vec<Step>,
}

struct Rig {
    w: World,
    vault: Box<VaultState>,
    core: Box<Vault>,
    funder: u32,
    counterparty: u32,
    owners: HashMap<u64, u32>,
    funded: i128,
    lots: u64,
    shortfall: bool,
}

fn env_of<'a>(w: &World, risks: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    }
}

fn reply<T>(result: EngineResult<T>, ok: impl FnOnce(T) -> String) -> String {
    match result {
        Ok(value) => ok(value),
        Err(error) => format!("err {error:?}"),
    }
}

fn done(result: EngineResult<()>) -> String {
    reply(result, |()| "ok".to_string())
}

impl Rig {
    fn new(case: &Case) -> Rig {
        let mut w = World::new(8 + ENTRIES, 8);
        w.now = case.start;
        w.add_market(perp_params(0));
        let funder = funded(&mut w, SEAT_CASH);
        let counterparty = funded(&mut w, SEAT_CASH);
        let mut owners = HashMap::new();
        for owner in 1..=SEATED_OWNERS {
            let seat = w.open_with_key(key(owner)).unwrap();
            w.deposit(seat, Asset::Collateral, SEAT_CASH).unwrap();
            owners.insert(owner, seat);
        }
        let seats = {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            open_vault_seats(&mut ledger, &VAULT_OWNER).unwrap()
        };
        w.keys[seats.0 as usize] = VAULT_OWNER;
        w.keys[seats.1 as usize] = VAULT_OWNER;
        let tag = u8::try_from(MARKET + 1).unwrap();
        w.seats[seats.0 as usize].slot_markets[0] = tag;
        let mut vault = Box::new(VaultState::zeroed());
        vault.init(seats, &case.limits, case.start).unwrap();
        Rig {
            w,
            vault,
            core: Box::new(Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap()),
            funder,
            counterparty,
            owners,
            funded: i128::from(SEAT_CASH) * i128::from(SEATED_OWNERS + 2),
            lots: 0,
            shortfall: false,
        }
    }

    fn seat_of(&self, owner: u64) -> u32 {
        self.owners[&owner]
    }

    fn cash(&self, seat: u32) -> i64 {
        self.w.seats[seat as usize].collateral
    }

    fn state_line(&self) -> String {
        let v = &*self.vault;
        let own = [v.seat, v.escrow_seat];
        let others: i128 = (0..self.w.seats.len())
            .filter(|at| !own.contains(&u32::try_from(*at).unwrap()))
            .map(|at| i128::from(self.w.seats[at].collateral))
            .sum();
        let mut line = format!(
            "state {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            v.mode,
            v.total,
            v.locked,
            v.equity,
            v.pend_dep,
            v.epoch,
            v.dep_in,
            v.cancelled,
            v.refunded,
            v.priced,
            v.paid_out,
            v.collected,
            self.cash(v.seat),
            self.cash(v.escrow_seat),
            others - self.funded,
            v.next_cutoff
        );
        for (at, entry) in v.holders.iter().enumerate() {
            if entry.is_free() {
                continue;
            }
            line.push_str(&format!(
                " {at}:{}:{}:{}:{}:{}:{}",
                owner_of(&entry.owner),
                entry.shares,
                entry.pdep,
                entry.pwd,
                entry.claim,
                u8::from(entry.is_allowed())
            ));
        }
        line
    }

    fn bootstrap(&mut self, equity: u64, locked: u64) -> EngineResult<()> {
        let seat = self.funder;
        let owner = self.w.key(seat);
        let risks = self.w.risks();
        let env = env_of(&self.w, &risks);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let funder = Trader {
            seat,
            owner: &owner,
        };
        let (vault, core) = (&mut self.vault, &mut self.core);
        vault.bootstrap(
            core,
            &mut ledger,
            None,
            &env,
            &VAULT_OWNER,
            funder,
            equity,
            locked,
        )
    }

    fn deposit(&mut self, owner: u64, amount: u64) -> EngineResult<()> {
        let seat = self.seat_of(owner);
        let signer = key(owner);
        let risks = self.w.risks();
        let env = env_of(&self.w, &risks);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let requester = Trader {
            seat,
            owner: &signer,
        };
        let (vault, core) = (&mut self.vault, &mut self.core);
        vault.request_deposit(
            core,
            &mut ledger,
            None,
            &env,
            &VAULT_OWNER,
            requester,
            amount,
        )
    }

    fn claim(&mut self, owner: u64) -> EngineResult<u64> {
        let seat = self.seat_of(owner);
        let signer = key(owner);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let claimant = Trader {
            seat,
            owner: &signer,
        };
        let (vault, core) = (&mut self.vault, &mut self.core);
        vault.claim(core, &mut ledger, &VAULT_OWNER, claimant)
    }

    fn close(&mut self) -> EngineResult<VaultClose> {
        let risks = self.w.risks();
        let env = env_of(&self.w, &risks);
        let mut ledger = ledger(&mut self.w.header, &mut self.w.seats);
        let (vault, core) = (&mut self.vault, &mut self.core);
        vault.close_epoch(core, &mut ledger, None, &env, &VAULT_OWNER)
    }

    /// The close line: with the vault seat's equity and room when the contract's rule finds
    /// its mark usable at `now`.
    fn close_line(&self, now: i64) -> String {
        let v = &*self.vault;
        let price = self.w.markets[MARKET].price;
        let age = now - price.publish_time;
        let usable = self.lots == 0
            || ((v.next_cutoff..=v.next_cutoff + v.mark_age).contains(&price.publish_time)
                && (0..=v.mark_age).contains(&age)
                && age <= self.w.markets[MARKET].params.max_price_age);
        if !usable {
            return format!("close {now}");
        }
        let params = &self.w.markets[MARKET].params;
        let equity = i128::from(self.cash(v.seat));
        let required = i128::from(self.lots) * i128::from(price.price) * i128::from(params.im_bps);
        let room = if self.shortfall {
            0
        } else {
            equity - (required + 9_999) / 10_000
        };
        format!("close {now} {equity} {room}")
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

fn limits_line(l: &VaultLimits) -> String {
    format!(
        "{} {} {} {} {} {} {}",
        l.cap_total, l.cap_holder, l.min_dep, l.floor, l.epoch_seconds, l.impair_grace, l.mark_age
    )
}

/// Accepted deposits, withdrawals and claims; closes that minted, that paid, that were
/// refused for a stale mark and that struck zero after the grace; bootstraps refused by the
/// program's bounds only.
static REACHED: ClassCounts<8> = ClassCounts::new();
const DEPOSITED: usize = 0;
const WITHDRAWN: usize = 1;
const CLAIMED: usize = 2;
const MINTED: usize = 3;
const PAID: usize = 4;
const STALE: usize = 5;
const IMPAIRED: usize = 6;
const PROGRAM_BOUND: usize = 7;

/// Runs `step` on the engine. Returns the line for the model and the engine's answer, or
/// nothing when the step is not sent.
fn run_engine(rig: &mut Rig, step: &Step) -> Result<Option<(String, String)>, String> {
    let now = rig.w.now;
    let sent = match step {
        Step::Boot(equity, locked) => {
            let result = rig.bootstrap(*equity, *locked);
            let program_only = *equity > VAULT_BOOT_EQUITY_MAX || locked < equity;
            if program_only {
                match result {
                    Ok(()) => return Err("the engine took a bootstrap outside R5".into()),
                    Err(EngineError::VaultOutOfBounds) => {
                        REACHED.count(PROGRAM_BOUND);
                        return Ok(None);
                    }
                    Err(_) => {}
                }
            }
            (format!("boot {equity} {locked}"), done(result))
        }
        Step::Door(door) => {
            let (word, byte) = match door {
                DoorMode::Closed => ("closed", VAULT_MODE_CLOSED),
                DoorMode::Allowlist => ("allowlist", VAULT_MODE_ALLOWLIST),
                DoorMode::Open => ("open", VAULT_MODE_OPEN),
            };
            (format!("door {word}"), done(rig.vault.set_door(byte)))
        }
        Step::Allow(owner, on) => {
            let result = rig.vault.allow(&key(*owner), *on);
            (format!("allow {owner} {}", u8::from(*on)), done(result))
        }
        Step::Limits(limits) => {
            let result = rig.vault.set_limits(limits);
            (format!("limits {}", limits_line(limits)), done(result))
        }
        Step::Deposit(owner, amount) => {
            let result = rig.deposit(*owner, *amount);
            if result.is_ok() {
                REACHED.count(DEPOSITED);
            }
            (format!("deposit {now} {owner} {amount}"), done(result))
        }
        Step::Cancel(owner) => {
            let result = rig.vault.cancel_deposit(&mut rig.core, &key(*owner), now);
            (format!("cancel {now} {owner}"), done(result))
        }
        Step::Withdraw(owner, quarters, extra) => {
            let held = rig.vault.entry(&key(*owner)).shares;
            let shares = held / 4 * u64::from(*quarters) + extra;
            let result = rig
                .vault
                .request_withdraw(&mut rig.core, &key(*owner), shares, now);
            if result.is_ok() {
                REACHED.count(WITHDRAWN);
            }
            (format!("withdraw {now} {owner} {shares}"), done(result))
        }
        Step::Claim(owner) => {
            let result = rig.claim(*owner);
            if result.is_ok() {
                REACHED.count(CLAIMED);
            }
            (
                format!("claim {owner}"),
                reply(result, |n| format!("ok {n}")),
            )
        }
        Step::Close(late, published) => {
            let at = rig.vault.next_cutoff + late;
            let publish_time = rig.vault.next_cutoff + published;
            rig.w.markets[MARKET].price = Price {
                price: MARK,
                publish_time,
                accepted_at: publish_time,
            };
            let line = rig.close_line(at.max(0));
            let pending = rig.vault.pend_dep > 0 || rig.vault.sum_pwd() > 0;
            let before = rig.w.now;
            rig.w.now = at.max(0);
            rig.w.markets[MARKET].params.uncovered_shortfall = u64::from(rig.shortfall);
            let result = rig.close();
            rig.w.markets[MARKET].params.uncovered_shortfall = 0;
            rig.w.now = if result.is_ok() {
                before.max(rig.w.now)
            } else {
                before
            };
            match &result {
                Ok(close) if close.seal.minted > 0 => REACHED.count(MINTED),
                Err(EngineError::StalePrice) => REACHED.count(STALE),
                _ => {}
            }
            if matches!(&result, Ok(close) if close.seal.paid > 0) {
                REACHED.count(PAID);
            }
            if result.is_ok() && pending && line.split(' ').count() == 2 {
                REACHED.count(IMPAIRED);
            }
            let answer = reply(result, |c| {
                let s = c.seal;
                let flows = [s.minted, s.burned, s.refunded, s.priced, s.paid, c.struck];
                let words: Vec<String> = flows.iter().map(u64::to_string).collect();
                format!("ok {}", words.join(" "))
            });
            (line, answer)
        }
        Step::Trade(atoms) => {
            let vault_seat = rig.vault.seat as usize;
            let atoms = (*atoms).max(-rig.w.seats[vault_seat].collateral);
            rig.w.seats[vault_seat].collateral += atoms;
            rig.w.seats[rig.counterparty as usize].collateral -= atoms;
            (format!("trade {atoms}"), "ok".to_string())
        }
        Step::Wait(seconds) => {
            rig.w.now += seconds;
            return Ok(None);
        }
        Step::Hold(lots) => {
            rig.lots = *lots;
            rig.w.seats[rig.vault.seat as usize].perp[0].open_bid_lots = *lots;
            return Ok(None);
        }
        Step::Shortfall(on) => {
            rig.shortfall = *on;
            return Ok(None);
        }
    };
    Ok(Some(sent))
}

fn start(binary: &str, case: &Case) -> Result<(LeanProcess, Rig, String), String> {
    let mut model = LeanProcess::start(binary)?;
    let rig = Rig::new(case);
    let line = format!(
        "init {ENTRIES} {} {}",
        limits_line(&case.limits),
        case.start
    );
    let (reply, state) = model.ask(&line)?;
    if reply != "ok" {
        return Err(format!("{line}: model {reply:?}"));
    }
    Ok((model, rig, state))
}

/// Runs the case and returns the engine's vault at the end.
fn run(binary: &str, case: &Case) -> Result<Rig, String> {
    let (mut model, mut rig, mut state) = start(binary, case)?;
    for (at, step) in case.steps.iter().enumerate() {
        let context = |why: String| format!("step {at} {step:?}: {why}");
        if let Some((line, ours)) = run_engine(&mut rig, step).map_err(context)? {
            let (theirs, next) = model.ask(&line)?;
            if ours != theirs {
                return Err(context(format!(
                    "{line}: engine {ours:?}, model {theirs:?}"
                )));
            }
            state = next;
        }
        let engine = rig.state_line();
        if engine != state {
            return Err(context(format!(
                "state: engine {engine:?}, model {state:?}"
            )));
        }
    }
    Ok(rig)
}

fn run_case(binary: &str, case: &Case) -> Result<(), String> {
    run(binary, case).map(|_| ())
}

fn default_limits() -> VaultLimits {
    VaultLimits {
        cap_total: 1_000_000_000,
        cap_holder: 400_000_000,
        min_dep: 1,
        floor: 1,
        epoch_seconds: 3_600,
        impair_grace: 240,
        mark_age: 120,
    }
}

fn valid_limits() -> impl Strategy<Value = VaultLimits> {
    let cap = || {
        prop_oneof![
            Just(1_000u64),
            Just(1_000_000_000),
            Just(VAULT_CAP_MAX),
            0..=1u64 << 34
        ]
    };
    (
        (cap(), cap()),
        (
            prop_oneof![Just(1u64), 1..=100_000u64],
            prop_oneof![Just(1u64), 1..=1_000_000u64],
        ),
        prop_oneof![
            Just(VAULT_EPOCH_MIN),
            Just(VAULT_WINDOW_MAX),
            VAULT_EPOCH_MIN..=86_400
        ],
        1..=VAULT_MARK_AGE_MAX,
        prop_oneof![Just(0i64), 0..=3_600i64, Just(VAULT_WINDOW_MAX)],
    )
        .prop_map(
            |((cap_total, cap_holder), (min_dep, floor), epoch, mark_age, extra)| VaultLimits {
                cap_total,
                cap_holder,
                min_dep,
                floor,
                epoch_seconds: epoch,
                impair_grace: (2 * mark_age + extra).min(VAULT_WINDOW_MAX),
                mark_age,
            },
        )
}

/// Valid limits with at most one field moved to just past its bound.
fn any_limits() -> impl Strategy<Value = VaultLimits> {
    (valid_limits(), 0..=9u8).prop_map(|(mut l, broken)| {
        match broken {
            0 => l.min_dep = 0,
            1 => l.floor = 0,
            2 => l.cap_total = VAULT_CAP_MAX + 1,
            3 => l.cap_holder = VAULT_CAP_MAX + 1,
            4 => l.epoch_seconds = VAULT_EPOCH_MIN - 1,
            5 => l.mark_age = VAULT_MARK_AGE_MAX + 1,
            6 => l.impair_grace = 2 * l.mark_age - 1,
            _ => {}
        }
        l
    })
}

fn amount() -> impl Strategy<Value = u64> {
    prop_oneof![
        4 => 1..=2_000_000u64,
        2 => 1..=1_000_000_000u64,
        1 => Just(0u64),
        1 => 1..=VAULT_CAP_MAX + 1,
    ]
}

fn boot() -> impl Strategy<Value = (u64, u64)> {
    prop_oneof![
        3 => (1..=VAULT_BOOT_EQUITY_MAX, 1..=1_000u64).prop_map(|(e, k)| (e, e * k)),
        1 => (0..=VAULT_BOOT_EQUITY_MAX + 2, 0..=VAULT_BOOT_EQUITY_MAX + 2),
        1 => Just((VAULT_BOOT_EQUITY_MAX, VAULT_SHARE_MAX)),
        1 => Just((1, VAULT_SHARE_MAX + 1)),
    ]
}

fn owner() -> impl Strategy<Value = u64> {
    1..=MOST_OWNERS
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        1 => boot().prop_map(|(e, l)| Step::Boot(e, l)),
        1 => prop_oneof![
            Just(DoorMode::Closed),
            Just(DoorMode::Allowlist),
            Just(DoorMode::Open)
        ]
            .prop_map(Step::Door),
        3 => (0..=MOST_OWNERS, prop::bool::weighted(0.8)).prop_map(|(o, on)| Step::Allow(o, on)),
        1 => any_limits().prop_map(Step::Limits),
        10 => (owner(), amount()).prop_map(|(o, x)| Step::Deposit(o, x)),
        2 => (0..=MOST_OWNERS).prop_map(Step::Cancel),
        5 => (0..=MOST_OWNERS, 0..=5u8, prop_oneof![3 => Just(0u64), 1 => 0..=3u64])
            .prop_map(|(o, q, extra)| Step::Withdraw(o, q, extra)),
        4 => owner().prop_map(Step::Claim),
        8 => (
            prop_oneof![3 => 0..=130i64, 1 => Just(-1i64), 1 => 0..=VAULT_WINDOW_MAX + 10],
            prop_oneof![3 => -2..=130i64, 1 => Just(0i64)],
        )
            .prop_map(|(late, published)| Step::Close(late, published)),
        3 => prop_oneof![-2_000_000..=2_000_000i64, -1_000_000_000..=1_000_000_000i64]
            .prop_map(Step::Trade),
        3 => prop_oneof![0..=600i64, 0..=VAULT_WINDOW_MAX].prop_map(Step::Wait),
        2 => prop_oneof![Just(0u64), 0..=50_000u64].prop_map(Step::Hold),
        1 => any::<bool>().prop_map(Step::Shortfall),
    ]
}

fn any_case() -> impl Strategy<Value = Case> {
    (
        valid_limits(),
        0..=1i64 << 40,
        prop::option::weighted(0.8, boot()),
        prop::collection::vec(step(), 0..=MOST_STEPS),
    )
        .prop_map(|(limits, start, opening, steps)| {
            let mut all = Vec::new();
            if let Some((e, l)) = opening {
                all.push(Step::Boot(e.max(limits.floor), l.max(e.max(limits.floor))));
                all.push(Step::Door(DoorMode::Allowlist));
                all.extend((1..=MOST_OWNERS - 2).map(|o| Step::Allow(o, true)));
            }
            all.extend(steps);
            Case {
                limits,
                start,
                steps: all,
            }
        })
}

fn demo_limits() -> VaultLimits {
    VaultLimits {
        cap_total: 1_000,
        cap_holder: 1_000,
        min_dep: 1,
        floor: 1,
        epoch_seconds: 3_600,
        impair_grace: 240,
        mark_age: 120,
    }
}

/// `twoOfThree` of the model's promises: owner 7 holds 2 of 3 shares at equity 3.
fn two_of_three() -> Vec<Step> {
    vec![
        Step::Boot(1, 1),
        Step::Door(DoorMode::Allowlist),
        Step::Allow(7, true),
        Step::Allow(8, true),
        Step::Deposit(7, 2),
        Step::Close(0, 0),
    ]
}

fn demo(steps: Vec<Step>) -> Case {
    Case {
        limits: demo_limits(),
        start: 0,
        steps,
    }
}

fn then(mut first: Vec<Step>, rest: Vec<Step>) -> Vec<Step> {
    first.extend(rest);
    first
}

/// Named sequences for the edges the model's theorems single out.
fn vectors() -> Vec<(&'static str, Case)> {
    use Step::*;
    let max = VAULT_BOOT_EQUITY_MAX;
    let boot_then = |e: u64, l: u64| {
        demo(vec![
            Boot(e, l),
            Boot(1, 1),
            Door(DoorMode::Allowlist),
            Allow(7, true),
            Deposit(7, 1),
            Close(0, 0),
        ])
    };
    let held = |lots: u64, rest: Vec<Step>| {
        demo(then(
            vec![
                Boot(5, 5),
                Door(DoorMode::Allowlist),
                Allow(7, true),
                Deposit(7, 5),
                Hold(lots),
            ],
            rest,
        ))
    };
    vec![
        (
            "the largest bootstrap, an atom a share",
            boot_then(max, max),
        ),
        ("a bootstrap an atom too large", boot_then(max + 1, max + 1)),
        ("a bootstrap above an atom a share", boot_then(2, 1)),
        (
            "a bootstrap at the share ceiling",
            boot_then(1, VAULT_SHARE_MAX),
        ),
        (
            "a bootstrap past the share ceiling",
            boot_then(1, VAULT_SHARE_MAX + 1),
        ),
        ("a bootstrap of nothing", boot_then(0, 1)),
        ("no locked shares", boot_then(1, 0)),
        (
            "a bootstrap below the floor",
            Case {
                limits: VaultLimits {
                    floor: 2,
                    ..demo_limits()
                },
                start: 0,
                steps: vec![Boot(1, 1), Boot(2, 2)],
            },
        ),
        (
            "the door never opens",
            demo(vec![Door(DoorMode::Open), Door(DoorMode::Allowlist)]),
        ),
        (
            "owner zero",
            demo(vec![Allow(0, true), Cancel(0), Withdraw(0, 0, 1)]),
        ),
        (
            "a full table",
            Case {
                limits: demo_limits(),
                start: 0,
                steps: (1..=65)
                    .map(|o| Allow(o, true))
                    .chain([Allow(3, false), Allow(65, true)])
                    .collect(),
            },
        ),
        (
            "requests close at the cutoff",
            demo(then(
                two_of_three(),
                vec![
                    Wait(3_599),
                    Deposit(8, 1),
                    Cancel(8),
                    Wait(1),
                    Deposit(8, 1),
                    Cancel(8),
                    Withdraw(7, 4, 0),
                ],
            )),
        ),
        (
            "a close a second before the cutoff",
            demo(then(
                two_of_three(),
                vec![Withdraw(7, 2, 0), Close(-1, 0), Close(0, 0)],
            )),
        ),
        (
            "an empty close reads no mark",
            demo(then(two_of_three(), vec![Hold(10), Close(0, -1_000)])),
        ),
        ("a mark at the cutoff", held(1, vec![Close(0, 0)])),
        (
            "a mark a second before the cutoff",
            held(1, vec![Close(0, -1)]),
        ),
        (
            "a mark at mark age after the cutoff",
            held(1, vec![Close(120, 120)]),
        ),
        (
            "a mark past mark age after the cutoff",
            held(1, vec![Close(121, 121)]),
        ),
        (
            "a mark older than the feed allows",
            held(1, vec![Close(61, 0)]),
        ),
        (
            "stale until the grace",
            held(1, vec![Close(239, -1), Close(240, -1)]),
        ),
        (
            "a withdrawal larger than the room",
            held(
                0,
                vec![Close(0, 0), Hold(1), Withdraw(7, 4, 0), Close(3_600, 3_600)],
            ),
        ),
        (
            "a shortfall pays nothing",
            held(
                0,
                vec![
                    Close(0, 0),
                    Shortfall(true),
                    Withdraw(7, 4, 0),
                    Close(3_600, 3_600),
                ],
            ),
        ),
        (
            "an oversized withdrawal",
            demo(then(
                two_of_three(),
                vec![Withdraw(7, 4, 1), Withdraw(8, 0, 1), Withdraw(7, 0, 0)],
            )),
        ),
        (
            "a cancel becomes a claim",
            demo(then(
                two_of_three(),
                vec![Deposit(8, 3), Cancel(8), Claim(8), Claim(8), Cancel(8)],
            )),
        ),
        (
            "a losing vault refunds",
            demo(then(
                two_of_three(),
                vec![
                    Trade(-1_000),
                    Deposit(8, 3),
                    Withdraw(7, 4, 0),
                    Close(3_600, 3_600),
                    Claim(7),
                    Claim(8),
                ],
            )),
        ),
        (
            "the next cutoff without catch-up",
            demo(then(
                two_of_three(),
                vec![Withdraw(7, 2, 0), Close(3 * 3_600 + 5, 0)],
            )),
        ),
        (
            "limits refused and kept",
            demo(vec![
                Limits(VaultLimits {
                    impair_grace: 239,
                    ..demo_limits()
                }),
                Limits(VaultLimits {
                    epoch_seconds: 3_599,
                    ..demo_limits()
                }),
                Limits(VaultLimits {
                    cap_total: VAULT_CAP_MAX + 1,
                    ..demo_limits()
                }),
                Limits(default_limits()),
            ]),
        ),
    ]
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_vault_account_agrees_with_the_lean_model_on_its_vectors() {
    let binary = model_binary(VARIABLE, "vault account");
    for (name, case) in vectors() {
        run_case(&binary, &case).unwrap_or_else(|why| panic!("{name}: {why}"));
    }
    let entry = |rig: &Rig, owner: u64| rig.vault.entry(&key(owner));
    let a = then(
        two_of_three(),
        vec![Step::Trade(-1), Step::Wait(1), Step::Deposit(8, 1)],
    );
    let b = run(&binary, &demo(then(a, vec![Step::Close(0, 0)]))).unwrap();
    let v = &*b.vault;
    assert_eq!(
        (entry(&b, 7).shares, v.total, v.equity),
        (2, 4, 3),
        "rounding_gain_counterexample"
    );
    let a = then(
        two_of_three(),
        vec![Step::Trade(1), Step::Wait(1), Step::Deposit(8, 3)],
    );
    let b0 = run(&binary, &demo(then(a.clone(), vec![Step::Close(0, 0)]))).unwrap();
    let b1 = run(
        &binary,
        &demo(then(a, vec![Step::Trade(1), Step::Close(0, 0)])),
    )
    .unwrap();
    assert_eq!(
        (
            b0.vault.total,
            b0.vault.equity,
            b1.vault.total,
            b1.vault.equity
        ),
        (5, 7, 4, 8),
        "donation_counterexample"
    );
    assert_eq!((entry(&b0, 7).shares, entry(&b1, 7).shares), (2, 2));
    let broken = VaultLimits {
        min_dep: 0,
        ..demo_limits()
    };
    let refused = VaultState::zeroed().init((2, 3), &broken, 0);
    let mut model = LeanProcess::start(&binary).unwrap();
    let (reply, _) = model
        .ask(&format!("init {ENTRIES} {} 0", limits_line(&broken)))
        .unwrap();
    assert_eq!(
        (done(refused), reply),
        (
            "err VaultOutOfBounds".to_string(),
            "err VaultOutOfBounds".to_string()
        ),
        "init with limits outside R18"
    );
}

#[test]
#[ignore = "needs the Lean model; run `make lean`"]
fn the_vault_account_agrees_with_the_lean_model() {
    let binary = model_binary(VARIABLE, "vault account");
    let config = Config {
        cases: CASES,
        ..lean_config(REGRESSIONS_FILE)
    };
    TestRunner::new(config)
        .run(&any_case(), |case| {
            run_case(&binary, &case).map_err(TestCaseError::fail)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    for class in [
        DEPOSITED,
        WITHDRAWN,
        CLAIMED,
        MINTED,
        PAID,
        STALE,
        IMPAIRED,
        PROGRAM_BOUND,
    ] {
        assert!(REACHED.counted(class) > 0, "no step of class {class}");
    }
}
