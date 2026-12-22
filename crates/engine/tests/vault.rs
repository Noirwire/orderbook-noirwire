//! The vault share accounting: every operation, every refusal, the worked examples of
//! the Lean model, and the boundary values. The comparison against the model itself is
//! `lean_vault.rs`.

use noirwire_orderbook_engine::*;

const PLENTY: u64 = u64::MAX;

fn fresh(cap_total: u64, cap_holder: u64, min_dep: u64, floor: u64) -> Vault {
    Vault::new(cap_total, cap_holder, min_dep, floor, VAULT_SHARE_MAX).unwrap()
}

fn open_at(
    cap_total: u64,
    cap_holder: u64,
    min_dep: u64,
    floor: u64,
    equity: u64,
    locked: u64,
) -> Vault {
    let mut vault = fresh(cap_total, cap_holder, min_dep, floor);
    assert_eq!(vault.bootstrap(equity, locked), VaultOutcome::Done);
    vault.set_mode(VaultMode::Open);
    vault
}

fn done() -> EngineResult<VaultOutcome> {
    Ok(VaultOutcome::Done)
}

fn refused(why: VaultRefusal) -> EngineResult<VaultOutcome> {
    Ok(VaultOutcome::Refused(why))
}

fn sealed(minted: u64, burned: u64, refunded: u64, priced: u64, paid: u64) -> VaultOutcome {
    VaultOutcome::Sealed(VaultSeal {
        minted,
        burned,
        refunded,
        priced,
        paid,
    })
}

#[test]
fn a_new_vault_is_closed_and_empty() {
    let vault = fresh(1_000, 400, 10, 1);
    assert_eq!(vault.mode, VaultMode::Closed);
    assert_eq!((vault.total, vault.locked, vault.equity), (0, 0, 0));
    assert!(vault.holders().is_empty());
    assert_eq!(
        vault.holder(7),
        VaultHolder {
            id: 7,
            ..VaultHolder::default()
        }
    );
}

#[test]
fn the_share_ceiling_may_not_pass_two_to_the_sixty_two() {
    assert!(Vault::new(1, 1, 1, 1, VAULT_SHARE_MAX).is_ok());
    assert_eq!(
        Vault::new(1, 1, 1, 1, VAULT_SHARE_MAX + 1).unwrap_err(),
        EngineError::VaultOutOfBounds
    );
    assert_eq!(
        Vault::new(1, 1, 1, 1, u64::MAX).unwrap_err(),
        EngineError::VaultOutOfBounds
    );
}

#[test]
fn bootstrap_sets_the_supply_once() {
    let mut vault = fresh(1_000, 400, 1, 5);
    assert_eq!(vault.bootstrap(100, 10), VaultOutcome::Done);
    assert_eq!((vault.total, vault.locked, vault.equity), (10, 10, 100));
    let before = vault.clone();
    assert_eq!(
        vault.bootstrap(100, 10),
        VaultOutcome::Refused(VaultRefusal::AlreadyBootstrapped)
    );
    assert_eq!(vault, before);
}

#[test]
fn bootstrap_refuses_what_the_model_refuses() {
    let bad = VaultOutcome::Refused(VaultRefusal::BadBootstrap);
    let mut vault = Vault::new(1_000, 400, 1, 5, 1_000).unwrap();
    assert_eq!(vault.bootstrap(100, 0), bad);
    assert_eq!(vault.bootstrap(0, 10), bad);
    assert_eq!(vault.bootstrap(4, 10), bad);
    assert_eq!(vault.bootstrap(100, 1_001), bad);
    assert_eq!(vault.total, 0);
    assert_eq!(vault.bootstrap(5, 1_000), VaultOutcome::Done);
    assert_eq!((vault.total, vault.equity), (1_000, 5));
}

#[test]
fn bootstrap_accepts_the_largest_supply_and_equity() {
    let mut vault = fresh(u64::MAX, u64::MAX, 1, 1);
    assert_eq!(
        vault.bootstrap(u64::MAX, VAULT_SHARE_MAX),
        VaultOutcome::Done
    );
    assert_eq!(vault.total, VAULT_SHARE_MAX);
    let mut vault = fresh(u64::MAX, u64::MAX, 1, 1);
    assert_eq!(
        vault.bootstrap(1, VAULT_SHARE_MAX + 1),
        VaultOutcome::Refused(VaultRefusal::BadBootstrap)
    );
}

#[test]
fn every_request_needs_a_bootstrapped_vault() {
    let mut vault = fresh(1_000, 400, 1, 1);
    vault.set_mode(VaultMode::Open);
    assert_eq!(
        vault.request_deposit(1, 10),
        refused(VaultRefusal::NotBootstrapped)
    );
    assert_eq!(
        vault.seal(100, PLENTY),
        refused(VaultRefusal::NotBootstrapped)
    );
    assert_eq!(vault.epoch, 0);
}

#[test]
fn a_closed_vault_takes_no_deposit_but_lets_shares_leave() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.set_mode(VaultMode::Closed);
    assert_eq!(vault.request_deposit(1, 10), refused(VaultRefusal::Closed));
    assert_eq!(vault.request_withdraw(1, 10), done());
    assert_eq!(vault.holder(1).pwd, 10);
}

#[test]
fn an_allowlist_vault_takes_deposits_from_allowed_ids_only() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.set_mode(VaultMode::Allowlist);
    assert_eq!(
        vault.request_deposit(1, 10),
        refused(VaultRefusal::NotAllowed)
    );
    assert_eq!(vault.allow(1), done());
    assert_eq!(vault.allow(1), done());
    assert_eq!(vault.request_deposit(1, 10), done());
    assert_eq!(
        vault.request_deposit(2, 10),
        refused(VaultRefusal::NotAllowed)
    );
    vault.set_mode(VaultMode::Open);
    assert_eq!(vault.request_deposit(2, 10), done());
}

#[test]
fn a_deposit_below_the_minimum_or_of_zero_is_refused() {
    let mut vault = open_at(1_000_000, 1_000_000, 10, 1, 1_000, 100);
    assert_eq!(vault.request_deposit(1, 0), refused(VaultRefusal::BelowMin));
    assert_eq!(vault.request_deposit(1, 9), refused(VaultRefusal::BelowMin));
    assert_eq!(vault.request_deposit(1, 10), done());
    let mut loose = open_at(1_000_000, 1_000_000, 0, 1, 1_000, 100);
    assert_eq!(loose.request_deposit(1, 0), refused(VaultRefusal::BelowMin));
    assert_eq!(loose.request_deposit(1, 1), done());
}

#[test]
fn a_refused_deposit_takes_no_table_entry() {
    let mut vault = open_at(100, 100, 10, 1, 10, 10);
    assert_eq!(vault.request_deposit(1, 5), refused(VaultRefusal::BelowMin));
    assert_eq!(
        vault.request_deposit(1, 91),
        refused(VaultRefusal::CapTotal)
    );
    assert!(vault.holders().is_empty());
}

#[test]
fn the_total_cap_counts_equity_and_every_pending_deposit() {
    let mut vault = open_at(100, 1_000, 1, 1, 10, 10);
    assert_eq!(vault.request_deposit(1, 60), done());
    assert_eq!(
        vault.request_deposit(2, 60),
        refused(VaultRefusal::CapTotal)
    );
    assert_eq!(
        vault.request_deposit(2, 31),
        refused(VaultRefusal::CapTotal)
    );
    assert_eq!(vault.request_deposit(2, 30), done());
    assert_eq!((vault.pend_dep, vault.dep_in), (90, 90));
}

#[test]
fn two_deposits_of_sixty_under_a_cap_of_one_hundred_take_the_first_only() {
    let mut forward = open_at(100, 1_000, 1, 1, 10, 10);
    assert_eq!(forward.request_deposit(1, 60), done());
    assert_eq!(
        forward.request_deposit(2, 60),
        refused(VaultRefusal::CapTotal)
    );
    assert_eq!((forward.holder(1).pdep, forward.holder(2).pdep), (60, 0));
    let mut backward = open_at(100, 1_000, 1, 1, 10, 10);
    assert_eq!(backward.request_deposit(2, 60), done());
    assert_eq!(
        backward.request_deposit(1, 60),
        refused(VaultRefusal::CapTotal)
    );
    assert_eq!((backward.holder(1).pdep, backward.holder(2).pdep), (0, 60));
}

#[test]
fn the_holder_cap_counts_value_at_the_last_price_and_the_pending_deposit() {
    let mut vault = open_at(1_000_000, 400, 1, 1, 1_000, 1_000);
    assert_eq!(vault.request_deposit(1, 400), done());
    assert_eq!(
        vault.request_deposit(1, 1),
        refused(VaultRefusal::CapHolder)
    );
    assert_eq!(
        vault.request_deposit(2, 401),
        refused(VaultRefusal::CapHolder)
    );
    vault.seal(1_000, PLENTY).unwrap();
    assert_eq!(vault.holder(1).shares, 400);
    assert_eq!(vault.equity, 1_400);
    assert_eq!(
        vault.request_deposit(1, 1),
        refused(VaultRefusal::CapHolder)
    );
    assert_eq!(vault.request_withdraw(1, 100), done());
    assert_eq!(
        vault.request_deposit(1, 1),
        refused(VaultRefusal::CapHolder)
    );
}

#[test]
fn a_cancelled_deposit_becomes_a_claim() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    assert_eq!(
        vault.cancel_deposit(1),
        refused(VaultRefusal::NothingPending)
    );
    vault.request_deposit(1, 70).unwrap();
    assert_eq!(vault.cancel_deposit(1), done());
    assert_eq!(vault.holder(1).pdep, 0);
    assert_eq!(vault.holder(1).claim, 70);
    assert_eq!((vault.pend_dep, vault.cancelled, vault.dep_in), (0, 70, 70));
    assert_eq!(
        vault.cancel_deposit(1),
        refused(VaultRefusal::NothingPending)
    );
}

#[test]
fn a_withdrawal_request_escrows_shares() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    assert_eq!(vault.holder(1).shares, 50);
    assert_eq!(
        vault.request_withdraw(1, 0),
        refused(VaultRefusal::ZeroAmount)
    );
    assert_eq!(
        vault.request_withdraw(1, 51),
        refused(VaultRefusal::InsufficientShares)
    );
    assert_eq!(
        vault.request_withdraw(9, 1),
        refused(VaultRefusal::InsufficientShares)
    );
    assert_eq!(vault.request_withdraw(1, 50), done());
    assert_eq!((vault.holder(1).shares, vault.holder(1).pwd), (0, 50));
    assert_eq!(
        vault.request_withdraw(1, 1),
        refused(VaultRefusal::InsufficientShares)
    );
}

#[test]
fn claiming_pays_the_whole_claim_once() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    assert_eq!(vault.claim(1), refused(VaultRefusal::NothingToClaim));
    vault.request_deposit(1, 70).unwrap();
    vault.cancel_deposit(1).unwrap();
    assert_eq!(vault.claim(1), Ok(VaultOutcome::Claimed(70)));
    assert_eq!((vault.holder(1).claim, vault.collected), (0, 70));
    assert_eq!(vault.claim(1), refused(VaultRefusal::NothingToClaim));
}

#[test]
fn a_deposit_of_1999_atoms_at_1000_atoms_a_share_mints_one_share() {
    let mut vault = Vault::new(100_000_000_000, 100_000_000_000, 1, 1, VAULT_SHARE_MAX).unwrap();
    vault.bootstrap(1_000_000, 1_000);
    vault.set_mode(VaultMode::Open);
    vault.request_deposit(1, 1_999).unwrap();
    assert_eq!(vault.seal(1_000_000, PLENTY), Ok(sealed(1, 0, 0, 1_999, 0)));
    assert_eq!(vault.holder(1).shares, 1);
    assert_eq!(vault.equity, 1_001_999);
    assert_eq!(vault.total, 1_001);
}

#[test]
fn a_deposit_that_mints_nothing_is_refunded_in_full() {
    let mut vault = open_at(10_000_000, 10_000_000, 1, 1, 1_000_000, 1_000);
    vault.request_deposit(1, 999).unwrap();
    assert_eq!(vault.seal(1_000_000, PLENTY), Ok(sealed(0, 0, 999, 0, 0)));
    assert_eq!(vault.holder(1).claim, 999);
    assert_eq!(vault.holder(1).shares, 0);
    assert_eq!((vault.equity, vault.refunded), (1_000_000, 999));
}

#[test]
fn a_seal_at_or_below_the_floor_or_at_zero_refunds_every_deposit() {
    for equity in [0, 1, 99] {
        let mut vault = open_at(1_000_000, 1_000_000, 1, 100, 1_000, 100);
        vault.request_deposit(1, 500).unwrap();
        assert_eq!(vault.seal(equity, PLENTY), Ok(sealed(0, 0, 500, 0, 0)));
        assert_eq!(vault.equity, equity);
        assert_eq!(vault.holder(1).claim, 500);
    }
    let mut vault = open_at(1_000_000, 1_000_000, 1, 100, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    assert_eq!(vault.seal(100, PLENTY), Ok(sealed(500, 0, 0, 500, 0)));
}

#[test]
fn the_deposit_gate_opens_exactly_at_the_total_cap() {
    let mut open = open_at(100, 100, 1, 1, 10, 10);
    open.request_deposit(1, 90).unwrap();
    assert_eq!(open.seal(10, PLENTY), Ok(sealed(90, 0, 0, 90, 0)));
    assert_eq!(open.equity, 100);
    let mut shut = open_at(100, 100, 1, 1, 10, 10);
    shut.request_deposit(1, 90).unwrap();
    assert_eq!(shut.seal(11, PLENTY), Ok(sealed(0, 0, 90, 0, 0)));
    assert_eq!(shut.equity, 11);
}

#[test]
fn a_mint_past_the_holder_cap_is_refunded_at_the_seal() {
    let mut vault = open_at(1_000_000, 500, 1, 1, 1_000, 1_000);
    vault.request_deposit(1, 500).unwrap();
    assert_eq!(vault.seal(1_000, PLENTY), Ok(sealed(500, 0, 0, 500, 0)));
    vault.request_deposit(2, 500).unwrap();
    vault.set_limits(1_000_000, 400, 1, 1);
    assert_eq!(vault.seal(1_500, PLENTY), Ok(sealed(0, 0, 500, 0, 0)));
    assert_eq!(vault.holder(2).claim, 500);
}

#[test]
fn a_withdrawal_pays_rounding_down_and_burns_its_shares() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.request_withdraw(1, 7).unwrap();
    assert_eq!(vault.seal(1_501, PLENTY), Ok(sealed(0, 7, 0, 0, 70)));
    assert_eq!((vault.holder(1).shares, vault.holder(1).claim), (43, 70));
    assert_eq!(vault.total, 143);
    assert_eq!(vault.equity, 1_431);
    assert_eq!(vault.paid_out, 70);
}

#[test]
fn a_withdrawal_that_would_pay_nothing_gets_its_shares_back() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.request_withdraw(1, 1).unwrap();
    assert_eq!(vault.seal(0, PLENTY), Ok(sealed(0, 0, 0, 0, 0)));
    assert_eq!((vault.holder(1).shares, vault.holder(1).pwd), (50, 0));
}

#[test]
fn a_seal_short_of_cash_returns_every_withdrawal_and_still_prices_deposits() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.request_withdraw(1, 30).unwrap();
    vault.request_deposit(2, 150).unwrap();
    assert_eq!(vault.seal(1_500, 299), Ok(sealed(15, 0, 0, 150, 0)));
    assert_eq!(vault.holder(1).shares, 50);
    assert_eq!(vault.holder(1).pwd, 0);
    assert_eq!(vault.holder(2).shares, 15);
    assert_eq!(vault.paid_out, 0);
    assert_eq!(vault.total, 165);
    assert_eq!(vault.equity, 1_650);
}

#[test]
fn a_seal_with_exactly_the_cash_pays() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.request_withdraw(1, 30).unwrap();
    assert_eq!(vault.seal(1_500, 300), Ok(sealed(0, 30, 0, 0, 300)));
    assert_eq!(vault.holder(1).claim, 300);
    assert_eq!(vault.holder(1).shares, 20);
}

#[test]
fn a_deposit_that_would_pass_the_share_ceiling_is_refused_at_the_seal() {
    let mut vault = Vault::new(1_000_000_000, 1_000_000_000, 1, 1, 1_100_000).unwrap();
    vault.bootstrap(1_000_000, 1_000_000);
    vault.set_mode(VaultMode::Open);
    vault.request_deposit(1, 100_000).unwrap();
    assert_eq!(
        vault.seal(1_000_000, PLENTY),
        Ok(sealed(100_000, 0, 0, 100_000, 0))
    );
    assert_eq!(vault.total, 1_100_000);

    let mut vault = Vault::new(1_000_000_000, 1_000_000_000, 1, 1, 1_100_000).unwrap();
    vault.bootstrap(1_000_000, 1_000_000);
    vault.set_mode(VaultMode::Open);
    vault.request_deposit(1, 100_001).unwrap();
    assert_eq!(
        vault.seal(1_000_000, PLENTY),
        Ok(sealed(0, 0, 100_001, 0, 0))
    );
    assert_eq!(vault.total, 1_000_000);
    assert_eq!(vault.holder(1).claim, 100_001);
}

#[test]
fn a_seal_resets_every_request_and_counts_the_epoch() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.request_deposit(2, 100).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    assert_eq!(vault.pend_dep, 0);
    assert_eq!(vault.epoch, 1);
    assert_eq!(vault.holder(1).pdep, 0);
    assert_eq!(vault.holder(2).pdep, 0);
    assert_eq!((vault.priced, vault.refunded, vault.paid_out), (600, 0, 0));
    vault.seal(1_600, PLENTY).unwrap();
    assert_eq!(vault.epoch, 2);
}

#[test]
fn limits_change_the_caps_and_nothing_else() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.seal(1_000, PLENTY).unwrap();
    vault.request_deposit(2, 100).unwrap();
    vault.request_withdraw(1, 5).unwrap();
    let before = vault.clone();
    assert_eq!(vault.set_limits(2_000, 300, 20, 50), VaultOutcome::Done);
    assert_eq!(
        (
            vault.cap_total,
            vault.cap_holder,
            vault.min_dep,
            vault.floor
        ),
        (2_000, 300, 20, 50)
    );
    assert_eq!(vault.holders(), before.holders());
    assert_eq!(
        (
            vault.total,
            vault.equity,
            vault.pend_dep,
            vault.share_max,
            vault.epoch
        ),
        (
            before.total,
            before.equity,
            before.pend_dep,
            before.share_max,
            before.epoch
        )
    );
    assert_eq!(
        vault.request_deposit(3, 19),
        refused(VaultRefusal::BelowMin)
    );
    assert_eq!(
        vault.request_deposit(3, 301),
        refused(VaultRefusal::CapHolder)
    );
    assert_eq!(vault.request_deposit(3, 300), done());
    assert_eq!(
        vault.request_deposit(4, 101),
        refused(VaultRefusal::CapTotal)
    );
}

#[test]
fn a_new_floor_moves_the_gate_of_the_next_seal() {
    let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
    vault.request_deposit(1, 500).unwrap();
    vault.set_limits(1_000_000, 1_000_000, 1, 2_000);
    assert_eq!(vault.seal(1_000, PLENTY), Ok(sealed(0, 0, 500, 0, 0)));
}

#[test]
fn the_table_holds_sixty_four_ids_and_refuses_a_sixty_fifth() {
    let mut vault = open_at(u64::MAX / 2, u64::MAX / 2, 1, 1, 1_000, 1_000);
    for id in 0..VAULT_HOLDERS as u64 {
        assert_eq!(vault.request_deposit(id, 1), done());
    }
    assert_eq!(vault.holders().len(), VAULT_HOLDERS);
    let before = vault.clone();
    assert_eq!(
        vault.request_deposit(64, 1),
        Err(EngineError::VaultTableFull)
    );
    assert_eq!(vault.allow(64), Err(EngineError::VaultTableFull));
    assert_eq!(vault, before);
    assert_eq!(vault.request_deposit(63, 1), done());
    assert_eq!(vault.allow(0), done());
    assert_eq!(vault.holder(63).pdep, 2);
}

#[test]
fn a_counter_that_would_pass_u64_is_refused_and_changes_nothing() {
    let mut vault = open_at(u64::MAX, u64::MAX, 1, 1, 1, 1);
    let step = 1u64 << 62;
    for _ in 0..3 {
        assert_eq!(vault.request_deposit(1, step), done());
        assert_eq!(vault.cancel_deposit(1), done());
    }
    let before = vault.clone();
    assert_eq!(
        vault.request_deposit(1, step),
        Err(EngineError::MathOverflow)
    );
    assert_eq!(vault, before);
}

#[test]
fn the_largest_equity_and_supply_seal_without_overflow() {
    let mut vault = fresh(u64::MAX, u64::MAX, 1, 1);
    vault.bootstrap(1, VAULT_SHARE_MAX);
    vault.set_mode(VaultMode::Open);
    vault.request_deposit(1, 1).unwrap();
    assert_eq!(vault.seal(u64::MAX, PLENTY), Ok(sealed(0, 0, 1, 0, 0)));
    assert_eq!(vault.equity, u64::MAX);
    assert_eq!(vault.total, VAULT_SHARE_MAX);

    let mut vault = fresh(1 << 41, 1 << 41, 1, 1);
    vault.bootstrap(1 << 40, 1 << 40);
    vault.set_mode(VaultMode::Open);
    vault.request_deposit(1, 1 << 39).unwrap();
    assert_eq!(
        vault.seal(1 << 40, PLENTY),
        Ok(sealed(1 << 39, 0, 0, 1 << 39, 0))
    );
}

#[test]
fn two_holders_settle_alike_whichever_order_they_were_added() {
    let seal_with = |first: u64, second: u64| {
        let mut vault = open_at(1_000_000, 1_000_000, 1, 1, 1_000, 100);
        vault.request_deposit(first, 300).unwrap();
        vault.request_deposit(second, 200).unwrap();
        let outcome = vault.seal(1_000, PLENTY).unwrap();
        (
            outcome,
            vault.holder(1),
            vault.holder(2),
            vault.total,
            vault.equity,
        )
    };
    let forward = seal_with(1, 2);
    assert_eq!(forward.1.shares, 30);
    assert_eq!(forward.2.shares, 20);
    assert_eq!(forward.3, 150);
    assert_eq!(forward.4, 1_500);
    let backward = seal_with(2, 1);
    assert_eq!(backward.1.shares, 20);
    assert_eq!(backward.2.shares, 30);
    assert_eq!(forward.0, backward.0);
}
