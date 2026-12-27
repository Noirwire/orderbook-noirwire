//! The vault account around its model (`docs/next-layout/04-vault.md`): the door ships
//! closed, requests close at the cutoff, the close prices everything at one price and
//! moves one net amount, and the share price is safe against the known attacks.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const VAULT_OWNER: [u8; 32] = [0xAA; 32];
const EPOCH: i64 = 86_400;
const BOOT: u64 = 1_000_000;

fn limits() -> VaultLimits {
    VaultLimits {
        cap_total: 1 << 40,
        cap_holder: 1 << 40,
        min_dep: 1,
        floor: 1,
        epoch_seconds: EPOCH,
        impair_grace: EPOCH,
        mark_age: 60,
    }
}

struct Rig {
    w: World,
    vault: Box<VaultState>,
    core: Box<Vault>,
    operator: u32,
}

fn env_of<'a>(w: &World, risks: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now: w.now,
        exchange_paused: w.paused,
        quote_ok: w.quote_ok,
        max_steps: w.max_steps,
        markets: risks,
        hash: sha,
    }
}

impl Rig {
    /// A vault on a world with one perp market, its operator funded with `operator_cash`,
    /// bootstrapped with `BOOT` atoms for `BOOT` locked shares.
    fn new(operator_cash: u64) -> Rig {
        let mut w = World::new(80, 8);
        w.add_market(perp_params(0));
        let operator = funded(&mut w, operator_cash);
        let seats = {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            open_vault_seats(&mut ledger, &VAULT_OWNER).unwrap()
        };
        w.keys[seats.0 as usize] = VAULT_OWNER;
        w.keys[seats.1 as usize] = VAULT_OWNER;
        let mut vault = Box::new(VaultState::zeroed());
        vault.init(seats, &limits(), w.now).unwrap();
        let core = Box::new(Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap());
        let mut rig = Rig {
            w,
            vault,
            core,
            operator,
        };
        rig.bootstrap(BOOT, BOOT).unwrap();
        rig
    }

    fn holder(&mut self, cash: u64) -> u32 {
        funded(&mut self.w, cash)
    }

    fn bootstrap(&mut self, equity: u64, locked: u64) -> EngineResult<()> {
        let seat = self.operator;
        let key = self.w.key(seat);
        self.checked(|vault, core, w| {
            let risks = w.risks();
            let env = env_of(w, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let funder = Trader { seat, owner: &key };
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
        })
    }

    fn deposit(&mut self, seat: u32, amount: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.checked(|vault, core, w| {
            let risks = w.risks();
            let env = env_of(w, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let requester = Trader { seat, owner: &key };
            vault.request_deposit(
                core,
                &mut ledger,
                None,
                &env,
                &VAULT_OWNER,
                requester,
                amount,
            )
        })
    }

    fn cancel(&mut self, seat: u32) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.checked(|vault, core, w| vault.cancel_deposit(core, &key, w.now))
    }

    fn withdraw(&mut self, seat: u32, shares: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.checked(|vault, core, w| vault.request_withdraw(core, &key, shares, w.now))
    }

    fn claim(&mut self, seat: u32) -> EngineResult<u64> {
        let key = self.w.key(seat);
        self.checked(|vault, core, w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.claim(
                core,
                &mut ledger,
                &VAULT_OWNER,
                Trader { seat, owner: &key },
            )
        })
    }

    fn close(&mut self) -> EngineResult<VaultClose> {
        self.checked(|vault, core, w| {
            let risks = w.risks();
            let env = env_of(w, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.close_epoch(core, &mut ledger, None, &env, &VAULT_OWNER)
        })
    }

    /// Runs one vault call: a refusal must leave the vault and every seat as they were,
    /// and the invariants of section 9 hold after every call.
    fn checked<T>(
        &mut self,
        call: impl FnOnce(&mut VaultState, &mut Vault, &mut World) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let vault_before = *self.vault;
        let seats_before = self.w.seats.clone();
        let result = call(&mut self.vault, &mut self.core, &mut self.w);
        if result.is_err() {
            assert!(bytemuck::bytes_of(&*self.vault) == bytemuck::bytes_of(&vault_before));
            assert!(
                self.w.seats == seats_before,
                "a refused vault call moved cash"
            );
        }
        self.w.check_invariants();
        self.check_invariants();
        result
    }

    fn escrow(&self) -> i64 {
        self.w.seats[self.vault.escrow_seat as usize].collateral
    }

    fn vault_cash(&self) -> i64 {
        self.w.seats[self.vault.seat as usize].collateral
    }

    fn check_invariants(&self) {
        let v = &*self.vault;
        let entries: Vec<&VaultEntry> = v.holders.iter().filter(|e| !e.is_free()).collect();
        let shares: u128 = entries.iter().map(|e| u128::from(e.shares + e.pwd)).sum();
        assert_eq!(
            u128::from(v.total),
            u128::from(v.locked) + shares,
            "V1 shares"
        );
        let pdep: u64 = entries.iter().map(|e| e.pdep).sum();
        assert_eq!(v.pend_dep, pdep, "V2 pending");
        let claims: u128 = v.sum_claim();
        assert_eq!(
            i128::from(self.escrow()),
            i128::from(v.pend_dep) + claims as i128,
            "V3 escrow"
        );
        assert_eq!(
            claims + u128::from(v.collected),
            u128::from(v.cancelled) + u128::from(v.refunded) + u128::from(v.paid_out),
            "V3 claims"
        );
        assert_eq!(
            v.dep_in,
            v.cancelled + v.refunded + v.priced + v.pend_dep,
            "V3 deposits"
        );
        assert_eq!(usize::from(v.holder_count), entries.len(), "V4 count");
        for entry in &v.holders {
            if entry.is_free() {
                assert_eq!(*entry, VaultEntry::zeroed(), "V4 free entries are zero");
            } else {
                let empty = entry.shares + entry.pdep + entry.pwd + entry.claim == 0;
                assert!(!empty || entry.is_allowed(), "V4 no empty entry kept");
            }
        }
        for (at, a) in entries.iter().enumerate() {
            assert!(
                entries[at + 1..].iter().all(|b| b.owner != a.owner),
                "V4 owners"
            );
        }
    }

    fn after_cutoff(&mut self) {
        self.w.now = self.vault.next_cutoff;
        let now = self.w.now;
        for market in &mut self.w.markets {
            market.price.publish_time = now;
        }
    }

    fn entry(&self, seat: u32) -> VaultEntry {
        self.vault.entry(&self.w.key(seat))
    }

    /// A door open to every owner, written as its stored byte: the program never sets it,
    /// so this stands in for an admin who allows each holder before it asks.
    fn open_door(&mut self) {
        self.vault.mode = VAULT_MODE_OPEN;
    }

    /// The vault seat buys `lots` at the mark from a fresh seat, so a close must strike it.
    fn vault_holds(&mut self, lots: u64) {
        let counterparty = funded(&mut self.w, 1 << 30);
        let vault_seat = self.vault.seat;
        self.w.keys[vault_seat as usize] = VAULT_OWNER;
        self.w
            .place(0, counterparty, limit(Side::Ask, MARK, lots))
            .unwrap();
        let bought = self.w.place(0, vault_seat, ioc(Side::Bid, MARK, lots));
        assert_eq!(bought.map(|outcome| outcome.filled), Ok(lots));
    }
}

#[test]
fn a_close_strikes_only_at_a_mark_published_within_mark_age_of_the_cutoff() {
    let mark_age = limits().mark_age;
    for (late, strikes) in [(mark_age, true), (mark_age + 1, false)] {
        let mut rig = Rig::new(10 * BOOT);
        rig.open_door();
        rig.vault_holds(5);
        let holder = rig.holder(10 * BOOT);
        rig.deposit(holder, 1_000).unwrap();
        rig.w.now = rig.vault.next_cutoff + late;
        rig.w.set_price(0, MARK);
        let closed = rig.close();
        if strikes {
            assert!(closed.is_ok(), "{late} s after the cutoff: {closed:?}");
        } else {
            assert_eq!(closed, Err(EngineError::StalePrice), "{late} s after");
        }
    }
}

#[test]
fn the_impairment_grace_outlasts_every_moment_a_close_may_strike() {
    let mut short = limits();
    for grace in [0, 2 * short.mark_age - 1] {
        short.impair_grace = grace;
        assert_eq!(short.check(), Err(EngineError::VaultOutOfBounds), "{grace}");
    }
    let mut long = limits();
    long.impair_grace = 2 * long.mark_age;
    assert_eq!(long.check(), Ok(()));
}

#[test]
fn a_pause_refuses_the_bootstrap_and_every_deposit_request_and_no_way_out() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let holder = rig.holder(10 * BOOT);
    rig.w.paused = true;
    assert_eq!(rig.deposit(holder, 1_000), Err(EngineError::ExchangePaused));
    assert_eq!(rig.bootstrap(BOOT, BOOT), Err(EngineError::ExchangePaused));
    rig.w.paused = false;
    assert_eq!(
        rig.bootstrap(BOOT, BOOT),
        Err(EngineError::VaultAlreadyBootstrapped)
    );
    rig.deposit(holder, 2_000).unwrap();
    rig.w.paused = true;
    rig.cancel(holder).unwrap();
    assert_eq!(rig.claim(holder), Ok(2_000));
    rig.after_cutoff();
    rig.close().unwrap();
}

#[test]
fn one_withdrawal_larger_than_the_seat_can_give_up_returns_every_withdrawal_of_its_epoch() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let (small, large) = (rig.holder(10 * BOOT), rig.holder(10 * BOOT));
    rig.deposit(small, 1_000_000).unwrap();
    rig.deposit(large, 1_000_000).unwrap();
    rig.after_cutoff();
    rig.close().unwrap();
    rig.vault_holds(25_000);
    rig.withdraw(small, 100_000).unwrap();
    rig.withdraw(large, 1_000_000).unwrap();
    rig.after_cutoff();
    let shut = rig.close().unwrap();
    assert_eq!((shut.seal.paid, shut.seal.burned), (0, 0));
    assert_eq!(rig.entry(small).shares, 1_000_000);
    assert_eq!(rig.entry(large).shares, 1_000_000);
    rig.withdraw(small, 100_000).unwrap();
    rig.after_cutoff();
    let open = rig.close().unwrap();
    assert_eq!(open.seal.burned, 100_000);
    assert!(open.seal.paid > 0);
}

#[test]
fn a_flat_vault_pays_every_withdrawal_however_large() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let (small, large) = (rig.holder(10 * BOOT), rig.holder(10 * BOOT));
    rig.deposit(small, 1_000_000).unwrap();
    rig.deposit(large, 3_000_000).unwrap();
    rig.after_cutoff();
    rig.close().unwrap();
    rig.withdraw(small, 1).unwrap();
    rig.withdraw(large, 3_000_000).unwrap();
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    assert_eq!(closed.seal.burned, 3_000_001);
    assert_eq!(closed.seal.paid, 3_000_001);
}

#[test]
fn a_new_vault_ships_closed_and_refuses_every_deposit_request() {
    let mut rig = Rig::new(10 * BOOT);
    assert_eq!(rig.vault.mode().unwrap(), VaultMode::Closed);
    assert_eq!(rig.vault.total, BOOT);
    assert_eq!(rig.vault_cash(), BOOT as i64);
    let operator = rig.operator;
    let stranger = rig.holder(10 * BOOT);
    for seat in [operator, stranger] {
        assert_eq!(rig.deposit(seat, 1_000), Err(EngineError::VaultClosed));
    }
    rig.vault.allow(&rig.w.key(stranger), true).unwrap();
    assert_eq!(rig.deposit(stranger, 1_000), Err(EngineError::VaultClosed));
    assert_eq!(rig.vault.pend_dep, 0);
}

#[test]
fn allowlist_takes_only_allowed_owners_and_open_takes_anyone() {
    let mut rig = Rig::new(10 * BOOT);
    let (a, b) = (rig.holder(10 * BOOT), rig.holder(10 * BOOT));
    rig.vault.set_door(VAULT_MODE_ALLOWLIST).unwrap();
    rig.vault.allow(&rig.w.key(a), true).unwrap();
    rig.deposit(a, 5_000).unwrap();
    assert_eq!(rig.deposit(b, 5_000), Err(EngineError::VaultNotAllowed));
    rig.open_door();
    rig.deposit(b, 5_000).unwrap();
    assert_eq!(rig.escrow(), 10_000);
    assert_eq!(
        rig.vault.allow(&[0; 32], true),
        Err(EngineError::VaultOwnerInvalid)
    );
}

#[test]
fn only_the_bot_key_trades_the_vault_seat_and_the_admin_may_also_cancel() {
    let mut rig = Rig::new(10 * BOOT);
    let (bot, admin, stranger) = ([0xB0; 32], [0xAD; 32], [0x5E; 32]);
    let none = [0; 32];
    for signer in [bot, admin, stranger, none] {
        assert_eq!(
            rig.vault.trading_seat(&signer),
            Err(EngineError::VaultBotKey)
        );
        let cancel = rig.vault.cancelling_seat(&signer, &admin);
        assert_eq!(cancel.is_ok(), signer == admin, "{signer:?}");
    }
    rig.vault.set_bot(&bot);
    assert_eq!(rig.vault.trading_seat(&bot), Ok(rig.vault.seat));
    assert_eq!(rig.vault.cancelling_seat(&bot, &admin), Ok(rig.vault.seat));
    assert_eq!(
        rig.vault.cancelling_seat(&admin, &admin),
        Ok(rig.vault.seat)
    );
    for signer in [admin, stranger, none] {
        assert_eq!(
            rig.vault.trading_seat(&signer),
            Err(EngineError::VaultBotKey)
        );
    }
    assert_eq!(
        rig.vault.cancelling_seat(&stranger, &admin),
        Err(EngineError::VaultBotKey)
    );
    rig.vault.set_bot(&none);
    assert_eq!(rig.vault.trading_seat(&bot), Err(EngineError::VaultBotKey));
    assert_eq!(
        rig.vault.cancelling_seat(&bot, &admin),
        Err(EngineError::VaultBotKey)
    );
}

#[test]
fn the_bot_trades_the_vault_seat_under_its_margin_and_cannot_move_its_cash() {
    let mut rig = Rig::new(10 * BOOT);
    let vault_seat = rig.vault.seat;
    rig.w.keys[vault_seat as usize] = VAULT_OWNER;
    let operator = rig.operator;
    assert_eq!(
        rig.w
            .withdraw_as(vault_seat, rig.w.key(operator), Asset::Collateral, 1),
        Err(EngineError::NotSeatOwner)
    );
    let too_big = BOOT * 11 / MARK;
    assert_eq!(
        rig.w
            .place(0, vault_seat, limit(Side::Bid, MARK, too_big))
            .map(|outcome| outcome.rested),
        Err(EngineError::InsufficientMargin)
    );
    rig.vault_holds(5);
    assert_eq!(rig.w.slot(vault_seat, 0).base, 5);
}

#[test]
fn the_door_is_closed_or_an_allowlist_and_never_opens_to_everyone() {
    let mut rig = Rig::new(10 * BOOT);
    for byte in [VAULT_MODE_OPEN, 3, u8::MAX] {
        assert_eq!(rig.vault.set_door(byte), Err(EngineError::VaultModeRefused));
        assert_eq!(rig.vault.mode, VAULT_MODE_CLOSED);
    }
    rig.vault.set_door(VAULT_MODE_ALLOWLIST).unwrap();
    assert_eq!(rig.vault.mode(), Ok(VaultMode::Allowlist));
    rig.vault.set_door(VAULT_MODE_CLOSED).unwrap();
    assert_eq!(rig.vault.mode(), Ok(VaultMode::Closed));
}

#[test]
fn a_vault_seat_is_never_a_requester_or_a_claimant() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let (seat, escrow) = (rig.vault.seat, rig.vault.escrow_seat);
    for vault_seat in [seat, escrow] {
        assert_eq!(rig.deposit(vault_seat, 10), Err(EngineError::VaultSeat));
        assert_eq!(rig.claim(vault_seat), Err(EngineError::VaultSeat));
    }
    let holder = rig.holder(10 * BOOT);
    let other = rig.holder(10 * BOOT);
    let key = rig.w.key(holder);
    let stolen = rig.checked(|vault, core, w| {
        let risks = w.risks();
        let env = env_of(w, &risks);
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let requester = Trader {
            seat: other,
            owner: &key,
        };
        vault.request_deposit(core, &mut ledger, None, &env, &VAULT_OWNER, requester, 10)
    });
    assert_eq!(stolen, Err(EngineError::NotSeatOwner));
}

#[test]
fn a_deposit_request_must_leave_one_atom_on_its_seat() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let holder = rig.holder(5_000);
    assert_eq!(
        rig.deposit(holder, 5_000),
        Err(EngineError::VaultSeatWouldEmpty)
    );
    rig.deposit(holder, 4_999).unwrap();
    assert_eq!(rig.w.seats[holder as usize].collateral, 1);
}

#[test]
fn requests_close_at_the_cutoff_claims_never_do_and_the_close_waits_for_it() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let holder = rig.holder(10 * BOOT);
    rig.deposit(holder, 2_000).unwrap();
    rig.cancel(holder).unwrap();
    assert_eq!(rig.close(), Err(EngineError::VaultCutoff));
    rig.after_cutoff();
    assert_eq!(rig.deposit(holder, 2_000), Err(EngineError::VaultCutoff));
    assert_eq!(rig.withdraw(holder, 1), Err(EngineError::VaultCutoff));
    assert_eq!(rig.cancel(holder), Err(EngineError::VaultCutoff));
    assert_eq!(rig.claim(holder), Ok(2_000));
    assert_eq!(rig.claim(holder), Err(EngineError::VaultNothingPending));
    let cutoff = rig.vault.next_cutoff;
    let closed = rig.close().unwrap();
    assert_eq!(closed.struck, BOOT);
    assert_eq!(rig.vault.next_cutoff, cutoff + EPOCH);
    assert_eq!(rig.vault.epoch, 1);
    assert_eq!(rig.vault.holder_count, 0);
}

/// Anyone may close, and a close strikes at the marks of the moment it is sent, from the
/// cutoff to `mark_age` after it, so the closer chooses among the marks of that window: by
/// design, and worth at most the price move within `mark_age`, never more than
/// `VAULT_MARK_AGE_MAX`, 120 s. Requests end at the cutoff and none is cancelled after it,
/// so the choice is the window's and no older.
#[test]
fn the_closer_chooses_among_the_marks_of_the_window_after_the_cutoff_and_no_other() {
    let struck_at = |late: i64, mark: u64| {
        let mut rig = Rig::new(10 * BOOT);
        rig.open_door();
        rig.vault_holds(5);
        let holder = rig.holder(10 * BOOT);
        rig.deposit(holder, 1_000).unwrap();
        rig.w.now = rig.vault.next_cutoff + late;
        rig.w.set_price(0, mark);
        rig.close().map(|closed| closed.struck)
    };
    let mark_age = limits().mark_age;
    let at_the_cutoff = struck_at(0, MARK).unwrap();
    let at_the_end = struck_at(mark_age, MARK + 100).unwrap();
    assert!(
        at_the_end > at_the_cutoff,
        "{at_the_end} against {at_the_cutoff}"
    );
    assert_eq!(
        struck_at(mark_age + 1, MARK + 100),
        Err(EngineError::StalePrice)
    );
    let mut longest = limits();
    longest.mark_age = VAULT_MARK_AGE_MAX + 1;
    assert_eq!(longest.check(), Err(EngineError::VaultOutOfBounds));
}

#[test]
fn a_close_prices_every_request_at_one_price_and_moves_one_net_amount() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let (a, b) = (rig.holder(10 * BOOT), rig.holder(10 * BOOT));
    rig.deposit(a, 3_000_000).unwrap();
    rig.deposit(b, 1_000_000).unwrap();
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    assert_eq!(closed.seal.minted, 4_000_000);
    assert_eq!(rig.vault_cash(), 5_000_000);
    assert_eq!(rig.escrow(), 0);
    let vault_seat = rig.vault.seat;
    rig.w
        .deposit(vault_seat, Asset::Collateral, 5_000_000)
        .unwrap();
    rig.withdraw(a, 3_000_000).unwrap();
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    assert_eq!(closed.struck, 10_000_000);
    assert_eq!(closed.seal.paid, 6_000_000);
    assert_eq!(rig.claim(a), Ok(6_000_000));
    assert_eq!(rig.vault_cash(), 4_000_000);
    assert_eq!(rig.entry(b).shares, 1_000_000);
}

#[test]
fn a_donation_before_the_first_deposit_cannot_inflate_away_a_later_one() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let (attacker, victim) = (rig.holder(1 << 40), rig.holder(10 * BOOT));
    rig.deposit(attacker, 1).unwrap();
    let vault_seat = rig.vault.seat;
    rig.w
        .deposit(vault_seat, Asset::Collateral, 100 * BOOT)
        .unwrap();
    rig.deposit(victim, 1_000_000).unwrap();
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    let attacker_entry = rig.entry(attacker);
    assert_eq!(
        attacker_entry.shares, 0,
        "a mint of zero shares is refunded"
    );
    assert_eq!(attacker_entry.claim, 1);
    let victim_entry = rig.entry(victim);
    let total = u128::from(rig.vault.total);
    let value = u128::from(victim_entry.shares) * u128::from(rig.vault.equity) / total;
    assert!(value <= 1_000_000);
    let one_share = u128::from(closed.struck).div_ceil(u128::from(BOOT));
    assert!(
        1_000_000 - value <= one_share,
        "the victim loses less than one share"
    );
}

#[test]
fn a_withdrawal_larger_than_the_seat_can_give_up_is_returned_whole() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let holder = rig.holder(10 * BOOT);
    rig.deposit(holder, 1_000_000).unwrap();
    rig.after_cutoff();
    rig.close().unwrap();
    let counterparty = funded(&mut rig.w, 1 << 30);
    let vault_seat = rig.vault.seat;
    rig.w.keys[vault_seat as usize] = VAULT_OWNER;
    rig.w
        .place(0, counterparty, limit(Side::Ask, MARK, 15_000))
        .unwrap();
    let bought = rig
        .w
        .place(0, vault_seat, ioc(Side::Bid, MARK, 15_000))
        .unwrap();
    assert_eq!(bought.filled, 15_000);
    rig.withdraw(holder, 1_000_000).unwrap();
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    assert_eq!(closed.seal.paid, 0);
    assert_eq!(closed.seal.burned, 0);
    assert_eq!(rig.entry(holder).shares, 1_000_000);
    assert_eq!(rig.entry(holder).pwd, 0);
}

#[test]
fn an_unusable_mark_waits_out_the_grace_then_the_close_strikes_zero() {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let counterparty = funded(&mut rig.w, 1 << 30);
    let vault_seat = rig.vault.seat;
    rig.w.keys[vault_seat as usize] = VAULT_OWNER;
    rig.w
        .place(0, counterparty, limit(Side::Ask, MARK, 5))
        .unwrap();
    rig.w.place(0, vault_seat, ioc(Side::Bid, MARK, 5)).unwrap();
    let holder = rig.holder(10 * BOOT);
    rig.deposit(holder, 1_000).unwrap();
    rig.w.now = rig.vault.next_cutoff;
    assert_eq!(rig.close(), Err(EngineError::StalePrice));
    rig.w.now = rig.vault.next_cutoff + EPOCH;
    let closed = rig.close().unwrap();
    assert_eq!(closed.struck, 0);
    assert_eq!(closed.seal.refunded, 1_000);
    assert_eq!(rig.vault.equity, 0);
    assert_eq!(rig.claim(holder), Ok(1_000));
}

#[test]
fn a_close_with_nothing_pending_reads_no_mark() {
    let mut rig = Rig::new(10 * BOOT);
    let counterparty = funded(&mut rig.w, 1 << 30);
    let vault_seat = rig.vault.seat;
    rig.w.keys[vault_seat as usize] = VAULT_OWNER;
    rig.w
        .place(0, counterparty, limit(Side::Ask, MARK, 5))
        .unwrap();
    rig.w.place(0, vault_seat, ioc(Side::Bid, MARK, 5)).unwrap();
    rig.w.now = rig.vault.next_cutoff + 10 * EPOCH;
    let closed = rig.close().unwrap();
    assert_eq!(closed.struck, BOOT);
    assert!(rig.vault.next_cutoff > rig.w.now);
}

#[test]
fn the_limits_are_bounded_and_the_cadence_never_catches_up() {
    let mut bad = limits();
    bad.mark_age = 121;
    assert_eq!(bad.check(), Err(EngineError::VaultOutOfBounds));
    bad = limits();
    bad.cap_total = (1 << 40) + 1;
    assert_eq!(bad.check(), Err(EngineError::VaultOutOfBounds));
    bad = limits();
    bad.epoch_seconds = 3_599;
    assert_eq!(bad.check(), Err(EngineError::VaultOutOfBounds));
    bad = limits();
    bad.min_dep = 0;
    assert_eq!(bad.check(), Err(EngineError::VaultOutOfBounds));
    assert_eq!(next_cutoff(100, 10, 100), Ok(110));
    assert_eq!(next_cutoff(100, 10, 109), Ok(110));
    assert_eq!(next_cutoff(100, 10, 135), Ok(140));
    assert_eq!(
        next_cutoff(i64::MAX - 5, 604_800, i64::MAX),
        Err(EngineError::MathOverflow)
    );
}

#[test]
fn a_bootstrap_runs_once_and_only_through_the_debit_check() {
    let mut rig = Rig::new(10 * BOOT);
    assert_eq!(
        rig.bootstrap(BOOT, BOOT),
        Err(EngineError::VaultAlreadyBootstrapped)
    );
    let mut fresh = Rig::new(10 * BOOT);
    fresh.vault.total = 0;
    fresh.vault.locked = 0;
    let cash = fresh.w.seats[fresh.operator as usize].collateral as u64;
    assert_eq!(
        fresh.bootstrap(cash + 1, cash + 1),
        Err(EngineError::InsufficientCollateral)
    );
}

/// The bootstrap's shares are locked for ever and no holder owns them, so it is a token
/// amount and never working capital: at most ten units of collateral, priced at no more
/// than an atom a share. A refused bootstrap moves nothing and leaves the vault unfunded.
#[test]
fn a_bootstrap_is_a_token_amount_at_no_more_than_an_atom_a_share() {
    const USDC: u64 = 1_000_000;
    let mut fresh = Rig::new(2_000 * USDC);
    fresh.vault.total = 0;
    fresh.vault.locked = 0;
    let cash = |rig: &Rig| rig.w.seats[rig.operator as usize].collateral;
    let before = cash(&fresh);
    for (equity, locked) in [
        (1_000 * USDC, 1_000 * USDC),
        (VAULT_BOOT_EQUITY_MAX + 1, VAULT_BOOT_EQUITY_MAX + 1),
        (1_000 * USDC, 1),
        (VAULT_BOOT_EQUITY_MAX, VAULT_BOOT_EQUITY_MAX - 1),
    ] {
        assert_eq!(
            fresh.bootstrap(equity, locked),
            Err(EngineError::VaultOutOfBounds),
            "{equity} atoms for {locked} shares"
        );
        assert_eq!(cash(&fresh), before);
        assert_eq!(fresh.vault.total, 0);
    }
    assert_eq!(VAULT_BOOT_EQUITY_MAX, 10 * USDC);
    fresh
        .bootstrap(VAULT_BOOT_EQUITY_MAX, VAULT_BOOT_EQUITY_MAX)
        .unwrap();
    assert_eq!(
        before - cash(&fresh),
        i64::try_from(VAULT_BOOT_EQUITY_MAX).unwrap()
    );
}

#[derive(Clone, Debug)]
enum Request {
    Deposit(usize, u64),
    Withdraw(usize, u64),
    Cancel(usize),
}

fn request() -> impl Strategy<Value = Request> {
    prop_oneof![
        4 => (0usize..5, 1u64..3_000_000).prop_map(|(h, a)| Request::Deposit(h, a)),
        3 => (0usize..5, 1u64..3_000_000).prop_map(|(h, s)| Request::Withdraw(h, s)),
        1 => (0usize..5).prop_map(Request::Cancel),
    ]
}

fn holder_of(request: &Request) -> usize {
    match request {
        Request::Deposit(h, _) | Request::Withdraw(h, _) | Request::Cancel(h) => *h,
    }
}

/// `requests` in another order: a random interleaving of each holder's own requests, kept
/// in that holder's order, so only the order across holders changes.
fn interleave(requests: &[Request], seed: u64) -> Vec<Request> {
    let mut queues: Vec<Vec<Request>> = vec![Vec::new(); 5];
    for request in requests.iter().rev() {
        queues[holder_of(request)].push(request.clone());
    }
    let mut state = seed | 1;
    let mut out = Vec::new();
    while queues.iter().any(|queue| !queue.is_empty()) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let open: Vec<usize> = (0..5).filter(|h| !queues[*h].is_empty()).collect();
        let pick = open[(state % open.len() as u64) as usize];
        out.push(queues[pick].pop().unwrap());
    }
    out
}

/// One epoch of `requests` from five holders who each start with shares from a first
/// close, the vault's equity then moved by `pnl`, then a close. Returns each holder's
/// entry, the struck equity and the supply before the close.
fn epoch_of(requests: &[Request], pnl: i64) -> (Vec<VaultEntry>, Rig, u64, u64) {
    let mut rig = Rig::new(10 * BOOT);
    rig.open_door();
    let holders: Vec<u32> = (0..5).map(|_| rig.holder(1 << 30)).collect();
    for (at, seat) in holders.iter().enumerate() {
        rig.deposit(*seat, 1_000_000 * (at as u64 + 1)).unwrap();
    }
    rig.after_cutoff();
    rig.close().unwrap();
    for request in requests {
        let _ = match request {
            Request::Deposit(h, amount) => rig.deposit(holders[*h], *amount),
            Request::Withdraw(h, shares) => rig.withdraw(holders[*h], *shares),
            Request::Cancel(h) => rig.cancel(holders[*h]),
        };
    }
    let vault_seat = rig.vault.seat;
    if pnl > 0 {
        rig.w
            .deposit(vault_seat, Asset::Collateral, pnl as u64)
            .unwrap();
    } else if pnl < 0 {
        rig.w
            .withdraw_as(
                vault_seat,
                VAULT_OWNER,
                Asset::Collateral,
                pnl.unsigned_abs(),
            )
            .unwrap();
    }
    let total = rig.vault.total;
    rig.after_cutoff();
    let struck = rig.close().unwrap().struck;
    let entries = holders.iter().map(|seat| rig.entry(*seat)).collect();
    (entries, rig, struck, total)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// R10b: the order in which holders make their requests never changes what any of them
    /// ends with, so no holder's share value rises at another's cost through ordering.
    #[test]
    fn the_order_of_requests_changes_no_holder_s_result(
        requests in prop::collection::vec(request(), 0..14),
        pnl in -2_000_000i64..4_000_000,
        seed in any::<u64>(),
    ) {
        let interleaved = interleave(&requests, seed);
        let (first, ..) = epoch_of(&requests, pnl);
        let (second, ..) = epoch_of(&interleaved, pnl);
        prop_assert_eq!(first, second);
    }

    /// V5 and section 8: at a close every mint is worth at most what was paid for it and
    /// every payout at most the shares burned, at the struck price; rounding always goes
    /// to the vault; the price per share never falls at a close; and the vault's cash
    /// moves only between its two seats and its holders' seats.
    #[test]
    fn rounding_goes_against_the_caller_and_the_price_never_falls_at_a_close(
        requests in prop::collection::vec(request(), 0..14),
        pnl in -2_000_000i64..4_000_000,
    ) {
        let (entries, rig, struck, total_before) = epoch_of(&requests, pnl);
        let v = &*rig.vault;
        if v.total > 0 && total_before > 0 && struck > 0 {
            let before = u128::from(struck) * u128::from(v.total);
            let after = u128::from(v.equity) * u128::from(total_before);
            prop_assert!(after >= before, "the price per share fell at a close");
        }
        let held: u128 = entries.iter().map(|e| u128::from(e.shares)).sum();
        prop_assert!(held + u128::from(v.locked) == u128::from(v.total));
        let all_cash: i128 = rig.w.seats.iter().map(|s| i128::from(s.collateral)).sum();
        prop_assert_eq!(all_cash, rig.w.custody_collateral);
    }
}
