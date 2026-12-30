//! Every refusal of the vault account reaches the caller as its own error and leaves the
//! vault and every seat exactly as they were.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;

const VAULT_OWNER: [u8; 32] = [0xAA; 32];
const OTHER_OWNER: [u8; 32] = [0xBB; 32];
const EPOCH: i64 = 86_400;
const BOOT: u64 = 1_000_000;

fn limits() -> VaultLimits {
    VaultLimits {
        cap_total: 1 << 40,
        cap_holder: 1 << 40,
        min_dep: 100,
        floor: 1_000,
        epoch_seconds: EPOCH,
        impair_grace: EPOCH,
        mark_age: 60,
    }
}

struct Rig {
    w: World,
    vault: Box<VaultState>,
    core: Box<Vault>,
    funder: u32,
}

impl Rig {
    fn unbooted() -> Rig {
        let mut w = World::new(16, 8);
        w.add_market(perp_params(0));
        let funder = funded(&mut w, 100 * BOOT);
        let seats = {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            open_vault_seats(&mut ledger, &VAULT_OWNER).unwrap()
        };
        w.keys[seats.0 as usize] = VAULT_OWNER;
        w.keys[seats.1 as usize] = VAULT_OWNER;
        let mut vault = Box::new(VaultState::zeroed());
        vault.init(seats, &limits(), w.now).unwrap();
        vault.mode = VAULT_MODE_OPEN;
        let core = Box::new(Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap());
        Rig {
            w,
            vault,
            core,
            funder,
        }
    }

    fn booted() -> Rig {
        let mut rig = Rig::unbooted();
        rig.bootstrap(BOOT, BOOT).unwrap();
        rig
    }

    fn unchanged_on_refusal<T>(
        &mut self,
        call: impl FnOnce(&mut VaultState, &mut Vault, &mut World) -> EngineResult<T>,
    ) -> EngineResult<T> {
        let vault_before = *self.vault;
        let seats_before = self.w.seats.clone();
        let result = call(&mut self.vault, &mut self.core, &mut self.w);
        if result.is_err() {
            assert!(bytemuck::bytes_of(&*self.vault) == bytemuck::bytes_of(&vault_before));
            assert!(self.w.seats == seats_before, "a refused call moved cash");
        }
        result
    }

    fn bootstrap(&mut self, equity: u64, locked: u64) -> EngineResult<()> {
        let seat = self.funder;
        let key = self.w.key(seat);
        self.unchanged_on_refusal(|vault, core, w| {
            let risks = w.risks();
            let env = w.env(&risks);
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
        self.unchanged_on_refusal(|vault, core, w| {
            let risks = w.risks();
            let env = w.env(&risks);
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
        self.unchanged_on_refusal(|vault, core, w| vault.cancel_deposit(core, &key, w.now))
    }

    fn withdraw(&mut self, seat: u32, shares: u64) -> EngineResult<()> {
        let key = self.w.key(seat);
        self.unchanged_on_refusal(|vault, core, w| {
            vault.request_withdraw(core, &key, shares, w.now)
        })
    }

    fn claim_under(&mut self, seat: u32, vault_owner: &[u8; 32]) -> EngineResult<u64> {
        let key = self.w.key(seat);
        self.unchanged_on_refusal(|vault, core, w| {
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.claim(core, &mut ledger, vault_owner, Trader { seat, owner: &key })
        })
    }

    fn claim(&mut self, seat: u32) -> EngineResult<u64> {
        self.claim_under(seat, &VAULT_OWNER)
    }

    fn close(&mut self) -> EngineResult<VaultClose> {
        self.unchanged_on_refusal(|vault, core, w| {
            let risks = w.risks();
            let env = w.env(&risks);
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            vault.close_epoch(core, &mut ledger, None, &env, &VAULT_OWNER)
        })
    }

    fn after_cutoff(&mut self) {
        self.w.now = self.vault.next_cutoff;
        let now = self.w.now;
        for market in &mut self.w.markets {
            market.price.publish_time = now;
        }
    }
}

#[test]
fn a_vault_that_was_never_bootstrapped_takes_no_deposit_and_closes_no_epoch() {
    let mut rig = Rig::unbooted();
    let holder = funded(&mut rig.w, BOOT);
    assert_eq!(
        rig.deposit(holder, 1_000),
        Err(EngineError::VaultNotBootstrapped)
    );
    rig.after_cutoff();
    assert_eq!(rig.close(), Err(EngineError::VaultNotBootstrapped));
}

#[test]
fn a_bootstrap_of_nothing_or_under_the_floor_is_refused() {
    let mut rig = Rig::unbooted();
    for (equity, locked) in [(0, BOOT), (BOOT, 0), (999, BOOT)] {
        assert_eq!(
            rig.bootstrap(equity, locked),
            Err(EngineError::VaultBadBootstrap),
            "{equity} {locked}"
        );
    }
}

#[test]
fn a_request_outside_the_limits_is_refused_with_the_limit_it_broke() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, 100 * BOOT);
    assert_eq!(rig.deposit(holder, 99), Err(EngineError::VaultBelowMin));
    let mut narrow = limits();
    narrow.cap_total = BOOT + 500;
    rig.vault.set_limits(&narrow).unwrap();
    assert_eq!(rig.deposit(holder, 501), Err(EngineError::VaultCapTotal));
    narrow.cap_total = 1 << 40;
    narrow.cap_holder = 500;
    rig.vault.set_limits(&narrow).unwrap();
    assert_eq!(rig.deposit(holder, 501), Err(EngineError::VaultCapHolder));
    assert_eq!(rig.withdraw(holder, 0), Err(EngineError::ZeroAmount));
    assert_eq!(
        rig.withdraw(holder, 1),
        Err(EngineError::VaultInsufficientShares)
    );
    assert_eq!(rig.cancel(holder), Err(EngineError::VaultNothingPending));
    assert_eq!(rig.claim(holder), Err(EngineError::VaultNothingPending));
}

#[test]
fn a_vault_whose_seats_are_not_the_address_it_is_given_moves_no_cash() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, BOOT);
    rig.deposit(holder, 1_000).unwrap();
    rig.cancel(holder).unwrap();
    assert_eq!(
        rig.claim_under(holder, &OTHER_OWNER),
        Err(EngineError::VaultSeat)
    );
    assert_eq!(rig.claim(holder), Ok(1_000));
}

#[test]
fn a_claim_that_would_pass_the_balance_cap_waits_in_escrow() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, BOOT);
    rig.deposit(holder, 1_000).unwrap();
    rig.cancel(holder).unwrap();
    rig.w.seats[holder as usize].collateral = i64::try_from(BALANCE_CAP).unwrap() - 999;
    assert_eq!(rig.claim(holder), Err(EngineError::BalanceCapExceeded));
    rig.w.seats[holder as usize].collateral -= 1;
    assert_eq!(rig.claim(holder), Ok(1_000));
}

#[test]
fn a_close_pays_no_withdrawal_while_a_market_records_a_shortfall() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, 10 * BOOT);
    rig.deposit(holder, 1_000_000).unwrap();
    rig.after_cutoff();
    rig.close().unwrap();
    let counterparty = funded(&mut rig.w, 1 << 30);
    rig.w
        .place(0, counterparty, limit(Side::Ask, MARK, 10))
        .unwrap();
    let vault_seat = rig.vault.seat;
    rig.w
        .place(0, vault_seat, ioc(Side::Bid, MARK, 10))
        .unwrap();
    rig.withdraw(holder, 100_000).unwrap();
    rig.w.markets[0].params.uncovered_shortfall = 1;
    rig.after_cutoff();
    let closed = rig.close().unwrap();
    assert_eq!((closed.seal.paid, closed.seal.burned), (0, 0));
    assert_eq!(rig.vault.entry(&rig.w.key(holder)).shares, 1_000_000);
}

#[test]
fn a_damaged_vault_account_is_refused_before_anything_moves() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, BOOT);
    rig.vault.mode = 9;
    assert_eq!(
        rig.deposit(holder, 1_000),
        Err(EngineError::InvariantBroken)
    );
    rig.vault.mode = VAULT_MODE_OPEN;
    rig.vault.share_max = VAULT_SHARE_MAX + 1;
    assert_eq!(
        rig.deposit(holder, 1_000),
        Err(EngineError::VaultOutOfBounds)
    );
}

#[test]
fn a_new_holder_finds_no_entry_once_the_table_is_full() {
    let mut rig = Rig::booted();
    let holder = funded(&mut rig.w, BOOT);
    for n in 0..VAULT_HOLDERS {
        rig.vault.allow(&[100 + n as u8; 32], true).unwrap();
    }
    assert_eq!(rig.deposit(holder, 1_000), Err(EngineError::VaultTableFull));
}

#[test]
fn a_cutoff_cadence_of_no_length_is_refused() {
    for epoch in [0, -1] {
        assert_eq!(next_cutoff(0, epoch, 5), Err(EngineError::VaultOutOfBounds));
    }
}

#[test]
fn taking_the_allow_bit_from_an_owner_that_has_no_entry_changes_nothing() {
    let mut rig = Rig::booted();
    let before = *rig.vault;
    rig.vault.allow(&OTHER_OWNER, false).unwrap();
    assert!(bytemuck::bytes_of(&*rig.vault) == bytemuck::bytes_of(&before));
    rig.vault.allow(&OTHER_OWNER, true).unwrap();
    rig.vault.allow(&OTHER_OWNER, true).unwrap();
    assert_eq!(rig.vault.holder_count, 1);
    rig.vault.allow(&OTHER_OWNER, false).unwrap();
    assert_eq!(rig.vault.holder_count, 0);
}
