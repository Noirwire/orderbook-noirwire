//! A round trip through the vault with no trading: deposit, close, ask for everything
//! back, close, claim. One depositor never gets back more than it put in, however the
//! share price was rounded before; beside a second depositor whose rounding stays in the
//! price, it gains less than one share is worth.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const VAULT_OWNER: [u8; 32] = [0xAA; 32];
const EPOCH: i64 = 86_400;
const FUNDS: u64 = 1 << 30;

struct Rig {
    w: World,
    vault: Box<VaultState>,
    core: Box<Vault>,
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
    /// A vault bootstrapped with `equity` atoms for `locked` shares, then given
    /// `donation` atoms, so that a share is worth any ratio of the three.
    fn new(equity: u64, locked: u64, donation: u64) -> Rig {
        let mut w = World::new(16, 8);
        w.add_market(perp_params(0));
        let operator = funded(&mut w, FUNDS);
        let seats = {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            open_vault_seats(&mut ledger, &VAULT_OWNER).unwrap()
        };
        w.keys[seats.0 as usize] = VAULT_OWNER;
        w.keys[seats.1 as usize] = VAULT_OWNER;
        let limits = VaultLimits {
            cap_total: 1 << 40,
            cap_holder: 1 << 40,
            min_dep: 1,
            floor: 1,
            epoch_seconds: EPOCH,
            impair_grace: EPOCH,
            mark_age: 60,
        };
        let mut vault = Box::new(VaultState::zeroed());
        vault.init(seats, &limits, w.now).unwrap();
        let core = Box::new(Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap());
        let mut rig = Rig { w, vault, core };
        let key = rig.w.key(operator);
        rig.call(|vault, core, w| {
            let risks = w.risks();
            let env = env_of(w, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let funder = Trader {
                seat: operator,
                owner: &key,
            };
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
        .unwrap();
        if donation > 0 {
            let seat = rig.vault.seat;
            rig.w.deposit(seat, Asset::Collateral, donation).unwrap();
            rig.vault.equity += donation;
        }
        rig
    }

    fn call<T>(&mut self, call: impl FnOnce(&mut VaultState, &mut Vault, &mut World) -> T) -> T {
        call(&mut self.vault, &mut self.core, &mut self.w)
    }

    /// A funded seat whose owner the admin has allowed to deposit.
    fn holder(&mut self) -> u32 {
        let seat = funded(&mut self.w, FUNDS);
        let key = self.w.key(seat);
        self.vault.set_door(VAULT_MODE_ALLOWLIST).unwrap();
        self.vault.allow(&key, true).unwrap();
        seat
    }

    fn deposit(&mut self, seat: u32, amount: u64) {
        let key = self.w.key(seat);
        self.call(|vault, core, w| {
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
        .unwrap();
    }

    /// Asks for every share the seat's owner holds, if it holds any.
    fn withdraw_all(&mut self, seat: u32) {
        let key = self.w.key(seat);
        let shares = self.vault.entry(&key).shares;
        if shares > 0 {
            self.call(|vault, core, w| vault.request_withdraw(core, &key, shares, w.now))
                .unwrap();
        }
    }

    fn close(&mut self) {
        self.w.now = self.vault.next_cutoff;
        self.call(|vault, core, w| {
            let risks = w.risks();
            let env = env_of(w, &risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.close_epoch(core, &mut ledger, None, &env, &VAULT_OWNER)
        })
        .unwrap();
    }

    fn claim(&mut self, seat: u32) {
        let key = self.w.key(seat);
        if self.vault.entry(&key).claim == 0 {
            return;
        }
        self.call(|vault, core, w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.claim(
                core,
                &mut ledger,
                &VAULT_OWNER,
                Trader { seat, owner: &key },
            )
        })
        .unwrap();
    }

    fn cash(&self, seat: u32) -> i64 {
        self.w.seats[seat as usize].collateral
    }
}

/// The bootstrap's equity, its shares (never fewer than the equity) and the atoms the
/// vault was given afterwards: a share worth anything from a fraction of an atom to many.
fn share_prices() -> impl Strategy<Value = (u64, u64, u64)> {
    (
        1u64..2_000,
        0u64..6_000,
        prop_oneof![Just(0u64), 0u64..20_000],
    )
        .prop_map(|(equity, extra, donation)| (equity, equity + extra, donation))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn one_depositor_who_leaves_with_nothing_traded_is_paid_at_most_its_deposit(
        (equity, locked, donation) in share_prices(),
        amount in 1u64..50_000,
    ) {
        let mut rig = Rig::new(equity, locked, donation);
        let holder = rig.holder();
        rig.deposit(holder, amount);
        rig.close();
        rig.claim(holder);
        rig.withdraw_all(holder);
        rig.close();
        rig.claim(holder);
        // A withdrawal that would pay nothing returns its shares.
        let kept = u128::from(rig.vault.entry(&rig.w.key(holder)).shares);
        prop_assert!(kept * u128::from(rig.vault.equity) < u128::from(rig.vault.total));
        prop_assert!(rig.cash(holder) <= FUNDS as i64);
    }

    #[test]
    fn a_second_depositors_round_trip_gains_less_than_one_share(
        (equity, locked, donation) in share_prices(),
        first in 1u64..50_000,
        second in 1u64..50_000,
        first_leaves_beside_it in any::<bool>(),
    ) {
        let mut rig = Rig::new(equity, locked, donation);
        let (one, two) = (rig.holder(), rig.holder());
        if first_leaves_beside_it {
            rig.deposit(one, first);
            rig.close();
            rig.claim(one);
            rig.withdraw_all(one);
        } else {
            rig.deposit(one, first);
        }
        rig.deposit(two, second);
        rig.close();
        rig.claim(two);
        rig.withdraw_all(two);
        rig.close();
        let (struck, supply) = (rig.vault.equity, rig.vault.total);
        rig.claim(two);
        let gain = i128::from(rig.cash(two)) - i128::from(FUNDS);
        // `struck / supply` atoms is one share after the close.
        prop_assert!(
            gain <= 0 || gain * i128::from(supply) < i128::from(struck),
            "gained {} with a share worth {}/{}",
            gain,
            struck,
            supply
        );
    }
}
