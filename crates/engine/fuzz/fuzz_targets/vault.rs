//! Decodes the input into the vault's share model (`docs/next-layout/04-vault.md`): limits,
//! a bootstrap, then a list of calls by a few holders, with seals at struck equities and
//! cash the input picks, the extremes of each type as often as anything else.
//!
//! Checked after every call: a refused one changes nothing; every share is held, escrowed
//! for withdrawal or locked; every atom requested is pending, cancelled, refunded or
//! priced; every atom owed is claimable or collected. At each seal: the shares minted are
//! worth no more than the atoms priced for them, the atoms paid no more than the shares
//! burned, so rounding never favours a caller; the price per share never falls; and the
//! supply stays within its ceiling.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::Input;

fn atoms(input: &mut Input) -> u64 {
    match input.byte() % 4 {
        0 => [0, 1, u64::MAX, VAULT_SHARE_MAX, 1 << 40][usize::from(input.byte()) % 5],
        1 => input.within(0, 100),
        _ => input.within(0, 2_000_000),
    }
}

fn holder(input: &mut Input) -> u64 {
    match input.byte() % 8 {
        0 => u64::from(input.byte()),
        pick => u64::from(pick),
    }
}

fn sum(vault: &Vault, field: fn(&VaultHolder) -> u64) -> u128 {
    vault.holders().iter().map(|h| u128::from(field(h))).sum()
}

fn check_books(vault: &Vault) {
    let total = u128::from(vault.total);
    let held = sum(vault, |h| h.shares) + sum(vault, |h| h.pwd) + u128::from(vault.locked);
    assert!(held == total, "shares held {held}, supply {total}");
    let (pending, pend_dep) = (sum(vault, |h| h.pdep), u128::from(vault.pend_dep));
    assert!(pending == pend_dep, "pending {pending}, {pend_dep}");
    let requested = pend_dep
        + u128::from(vault.cancelled)
        + u128::from(vault.refunded)
        + u128::from(vault.priced);
    let dep_in = u128::from(vault.dep_in);
    assert!(requested == dep_in, "requests {dep_in} not placed");
    let owed = sum(vault, |h| h.claim) + u128::from(vault.collected);
    let due = u128::from(vault.cancelled) + u128::from(vault.refunded) + u128::from(vault.paid_out);
    assert!(owed == due, "claims {owed}, owed {due}");
}

fn check_seal(before: &Vault, after: &Vault, flow: VaultSeal, struck: u64) {
    let (struck, total) = (u128::from(struck), u128::from(before.total));
    let minted = u128::from(flow.minted) * struck;
    let priced = u128::from(flow.priced) * total;
    assert!(minted <= priced, "shares minted above their price");
    let paid = u128::from(flow.paid) * total;
    let burned = u128::from(flow.burned) * struck;
    assert!(paid <= burned, "atoms paid above the shares burned");
    let rose = u128::from(after.equity) * total >= struck * u128::from(after.total);
    assert!(rose, "the price per share fell at a seal");
    let within = after.total <= after.share_max;
    assert!(within, "the supply passed its ceiling");
}

fn call(vault: &mut Vault, input: &mut Input) -> EngineResult<VaultOutcome> {
    let id = holder(input);
    match input.byte() % 10 {
        0 => Ok(vault.set_mode(match input.byte() % 3 {
            0 => VaultMode::Closed,
            1 => VaultMode::Allowlist,
            _ => VaultMode::Open,
        })),
        1 => vault.allow(id),
        2 | 3 => vault.request_deposit(id, atoms(input)),
        4 => vault.cancel_deposit(id),
        5 => {
            let held = vault.holder(id).shares;
            let shares = match input.byte() % 3 {
                0 => atoms(input),
                1 => held,
                _ => held / input.within(1, 8),
            };
            vault.request_withdraw(id, shares)
        }
        6 => vault.claim(id),
        7 => Ok(vault.set_limits(atoms(input), atoms(input), atoms(input), atoms(input))),
        _ => {
            let struck = match input.byte() % 3 {
                0 => atoms(input),
                1 => vault.equity.saturating_add(input.within(0, 100_000)),
                _ => vault.equity.saturating_sub(input.within(0, 100_000)),
            };
            let cash = if input.flag() { struck } else { atoms(input) };
            let before = vault.clone();
            let done = vault.seal(struck, cash);
            if let Ok(VaultOutcome::Sealed(flow)) = done {
                check_seal(&before, vault, flow, struck);
            }
            done
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let limits: [u64; 4] = core::array::from_fn(|_| atoms(&mut input));
    let share_max = atoms(&mut input);
    let Ok(mut vault) = Vault::new(limits[0], limits[1], limits[2], limits[3], share_max) else {
        let above = share_max > VAULT_SHARE_MAX;
        assert!(above, "a ceiling within 2^62 was refused");
        return;
    };
    let _ = vault.bootstrap(atoms(&mut input), atoms(&mut input));
    vault.set_mode(VaultMode::Open);
    check_books(&vault);
    for _ in 0..48 {
        if input.0.is_empty() {
            break;
        }
        let before = vault.clone();
        let done = call(&mut vault, &mut input);
        if matches!(done, Ok(VaultOutcome::Refused(_)) | Err(_)) {
            assert!(vault == before, "a refused call changed the vault");
        }
        check_books(&vault);
    }
});
