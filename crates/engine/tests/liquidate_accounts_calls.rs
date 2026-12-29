//! `liquidate_accounts`, the account-wide sweep with no loss rule and no meter
//! (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.8), over several accounts in
//! one call: a sound one, a bankrupt one and one the liquidator's worst price refuses.

mod common;

use common::*;
use noirwire_orderbook_engine::*;

const MARK_AFTER: u64 = 850;
/// A limit above the price of a takeover with a penalty (841) and below the mark, at which
/// a bankrupt target is taken.
const REFUSES_THE_BANKRUPT: u64 = 845;

struct Staged {
    w: World,
    liquidator: u32,
    first: u32,
    sound: u32,
    bankrupt: u32,
    last: u32,
}

/// Four longs of 10 lots bought at 1,000, the mark then at 850: `first` and `last` under
/// maintenance with equity left, `sound` above it, `bankrupt` owing 400.
fn staged() -> Staged {
    let mut w = World::new(12, 16);
    w.add_market(free_perp());
    let maker = funded(&mut w, 1_000_000_000);
    let liquidator = funded(&mut w, 1_000_000_000);
    let first = funded(&mut w, 1_800);
    let sound = funded(&mut w, 3_000);
    let bankrupt = funded(&mut w, 1_100);
    let last = funded(&mut w, 1_800);
    for target in [first, sound, bankrupt, last] {
        buy_from(&mut w, 0, target, maker, MARK, 10);
    }
    w.set_price(0, MARK_AFTER);
    Staged {
        w,
        liquidator,
        first,
        sound,
        bankrupt,
        last,
    }
}

fn request(worst_price: u64, max_takeovers: u8) -> AccountsRequest {
    AccountsRequest {
        range: RangeRequest {
            start: 0,
            count: u16::MAX,
            size: u64::MAX,
            worst_price,
            max_takeovers,
        },
        from_market: 0,
    }
}

fn call(w: &mut World, liquidator: u32, request: &AccountsRequest) -> AccountsOutcome {
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: &risks,
        hash: sha,
    };
    let key = w.key(liquidator);
    let mut view = w.markets[0].as_mut();
    let mut ledger = ledger(&mut w.header, &mut w.seats);
    let mut journal = Journal::new(&mut w.journal);
    let outcome = liquidate_accounts(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        Trader {
            seat: liquidator,
            owner: &key,
        },
        request,
    )
    .unwrap();
    w.check_invariants();
    outcome
}

/// The single calls over `targets` in order, at `worst_price`.
fn singles(w: &mut World, liquidator: u32, targets: &[u32], worst_price: u64) {
    let key = w.key(liquidator);
    for target in targets {
        let request = LiquidationRequest {
            target: *target,
            size: u64::MAX,
            worst_price,
        };
        let _ = w.liquidate_with(0, liquidator, key, request);
    }
}

fn base(w: &World, seat: u32) -> i64 {
    w.slot(seat, 0).base
}

#[test]
fn a_sweep_takes_every_due_account_and_leaves_the_sound_one() {
    let mut s = staged();
    s.w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    let sound_before = *s.w.seat(s.sound);
    let mut by_singles = s.w.clone();

    let outcome = call(&mut s.w, s.liquidator, &request(u64::MAX, u8::MAX));

    assert_eq!(outcome.range.taken, 3);
    assert_eq!(outcome.range.stopped, None);
    assert_eq!(outcome.range.next_start, 12);
    assert!(!outcome.named);
    assert_eq!(
        base(&s.w, s.bankrupt),
        0,
        "a bankrupt position is taken whole"
    );
    assert!(base(&s.w, s.first) < 10 && base(&s.w, s.last) < 10);
    assert_eq!(*s.w.seat(s.sound), sound_before);
    assert_eq!(
        outcome.range.lots,
        (10 - base(&s.w, s.first) + 10 + 10 - base(&s.w, s.last)) as u64
    );
    assert_eq!(outcome.range.paid, 400, "the bankrupt account's debt");
    assert_eq!(outcome.range.uncovered, 0);
    singles(
        &mut by_singles,
        s.liquidator,
        &[s.first, s.sound, s.bankrupt, s.last],
        u64::MAX,
    );
    assert_eq!(s.w.bytes(), by_singles.bytes());
}

#[test]
fn an_account_the_worst_price_refuses_is_passed_over_and_the_ones_after_it_are_taken() {
    let mut s = staged();
    s.w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    let refused_before = *s.w.seat(s.bankrupt);
    let mut by_singles = s.w.clone();

    let outcome = call(
        &mut s.w,
        s.liquidator,
        &request(REFUSES_THE_BANKRUPT, u8::MAX),
    );

    assert_eq!(outcome.range.taken, 2);
    assert_eq!(outcome.range.stopped, None);
    assert_eq!(outcome.range.next_start, 12);
    assert!(!outcome.named);
    assert_eq!(*s.w.seat(s.bankrupt), refused_before);
    assert!(base(&s.w, s.first) < 10 && base(&s.w, s.last) < 10);
    singles(
        &mut by_singles,
        s.liquidator,
        &[s.first, s.sound, s.bankrupt, s.last],
        REFUSES_THE_BANKRUPT,
    );
    assert_eq!(s.w.bytes(), by_singles.bytes());

    let later = call(&mut s.w, s.liquidator, &request(u64::MAX, u8::MAX));
    assert_eq!(
        later.range.taken, 1,
        "the refused account alone is still due"
    );
    assert_eq!(base(&s.w, s.bankrupt), 0);
}

#[test]
fn a_bankrupt_account_with_no_one_left_to_pay_is_recorded_on_the_market() {
    let mut s = staged();
    let epoch = s.w.header.debt_epoch;

    let outcome = call(&mut s.w, s.liquidator, &request(u64::MAX, u8::MAX));

    assert_eq!(outcome.range.taken, 3);
    assert_eq!(outcome.range.uncovered, 400 - outcome.range.paid);
    assert_eq!(
        s.w.markets[0].params.uncovered_shortfall,
        outcome.range.uncovered
    );
    assert!(outcome.range.uncovered > 0);
    assert_eq!(s.w.header.debt_epoch, epoch.wrapping_add(1));
}

#[test]
fn a_sweep_stops_at_its_takeover_limit_and_the_next_call_goes_on_from_its_cursor() {
    let mut s = staged();
    s.w.deposit(INSURANCE_SEAT, Asset::Collateral, 10_000)
        .unwrap();
    let mut whole = s.w.clone();

    let one = call(&mut s.w, s.liquidator, &request(u64::MAX, 1));
    assert_eq!(one.range.taken, 1);
    assert_eq!(one.range.next_start, s.first);
    let mut resumed = request(u64::MAX, u8::MAX);
    resumed.range.start = one.range.next_start;
    resumed.from_market = one.next_market;
    let rest = call(&mut s.w, s.liquidator, &resumed);

    assert_eq!(rest.range.taken, 2);
    assert_eq!(rest.range.next_start, 12);
    call(&mut whole, s.liquidator, &request(u64::MAX, u8::MAX));
    assert_eq!(s.w.bytes(), whole.bytes());
}
