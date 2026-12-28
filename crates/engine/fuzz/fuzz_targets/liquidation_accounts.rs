//! Decodes the input into traders with positions on three markets, a move of the marks,
//! an insurance seat, a keeper and the loss rules, then runs the account-wide pass as a
//! keeper drives it on one copy and the single liquidations seat by seat and market by
//! rising id on another (`docs/next-layout/02-money-margin-and-liquidation.md`, 10.8).
//!
//! Checked: money is conserved on both; no seat ends the pass worse off than the single
//! calls leave it, and the two leave every byte alike; every call moves the cursor
//! forward, or names another market, or stops on a status the keeper steps over, so the
//! pass ends; and the insurance seat pays no more than the group's room over the pass.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

/// The loss rules of a pass: the house seat, and the room of the one group every market
/// here is in, which the calls of a pass share.
#[derive(Clone, Copy)]
struct Ruled {
    house: Option<u32>,
    room: Option<u64>,
}

impl Ruled {
    fn after(&self, spent: u64) -> LossRules {
        LossRules {
            insurance_room: self.room.map(|room| room.saturating_sub(spent)),
            house: self.house,
            ..LossRules::default()
        }
    }
}

fn call(
    w: &mut World,
    acting: usize,
    liquidator: u32,
    request: &AccountsRequest,
    rules: &LossRules,
) -> EngineResult<(AccountsOutcome, LossTally)> {
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.keys[liquidator as usize];
    let mut view = w.markets[acting].view();
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut journal = Journal::new(&mut w.journal);
    let trader = Trader {
        seat: liquidator,
        owner: &key,
    };
    liquidate_accounts_metered(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        trader,
        request,
        rules,
        &mut |_| true,
    )
}

/// A whole pass as a keeper drives it: `count` seats a call from where the last ended,
/// acting on the market a call names, and stepping over a market its margin or slots
/// could not carry. Returns what the insurance seat paid over the pass.
fn pass(w: &mut World, liquidator: u32, count: u16, max_takeovers: u8, ruled: &Ruled) -> u64 {
    let table = w.seats.len() as u32;
    let bound = table as usize * 4 * (USED + 1);
    let (mut acting, mut start, mut from, mut spent) = (0usize, 0u32, 0u8, 0u64);
    let mut calls = 0;
    while start < table {
        calls += 1;
        assert!(calls <= bound, "the pass does not end");
        let request = AccountsRequest {
            range: RangeRequest {
                start,
                count,
                size: u64::MAX,
                worst_price: w.markets[acting].price.price,
                max_takeovers,
            },
            from_market: from,
        };
        let before = w.bytes();
        let (outcome, tally) = match call(w, acting, liquidator, &request, &ruled.after(spent)) {
            Ok(done) => done,
            Err(error) => {
                assert!(before == w.bytes(), "a refused call changed state");
                panic!("an account-wide call failed: {error:?}");
            }
        };
        spent += tally.insurance_spent;
        let cursor = (outcome.range.next_start, outcome.next_market);
        assert!(cursor >= (start, from), "the cursor went back");
        (start, from) = cursor;
        if outcome.named {
            let named = usize::from(outcome.next_market);
            assert!(named != acting, "a call named the market it acts on");
            acting = named;
            continue;
        }
        match outcome.range.stopped {
            None => assert!(
                cursor > (request.range.start, request.from_market),
                "the cursor stood still"
            ),
            Some(LiquidationStatus::StalePrice) => panic!("every mark is fresh"),
            Some(_) => from += 1,
        }
    }
    spent
}

/// The single calls seat by seat and, for each seat, market by rising id, each under the
/// room the calls before it left.
fn singles(w: &mut World, liquidator: u32, ruled: &Ruled) {
    let mut spent = 0u64;
    for target in 0..w.seats.len() as u32 {
        for market in 0..USED {
            let before = w.bytes();
            match w.liquidate(market, liquidator, target, &ruled.after(spent)) {
                Ok((_, tally)) => spent += tally.insurance_spent,
                Err(_) => assert!(before == w.bytes(), "a refused call changed state"),
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let staged = stage(&mut input);
    let count = 1 + u16::from(input.byte() % 12);
    let max_takeovers = 1 + input.byte() % 5;
    let ruled = Ruled {
        house: input.flag().then_some(staged.maker),
        room: input.room(),
    };
    let mut by_pass = staged.w.clone();
    let mut by_singles = staged.w;
    let insurance_before = by_pass.insurance();

    let liquidator = staged.liquidator;
    let spent = pass(&mut by_pass, liquidator, count, max_takeovers, &ruled);
    singles(&mut by_singles, liquidator, &ruled);

    by_pass.check_conserved();
    by_singles.check_conserved();
    for seat in 0..by_pass.seats.len() as u32 {
        let (passed, single) = (by_pass.equity(seat), by_singles.equity(seat));
        assert!(
            passed >= single,
            "seat {seat} holds {passed} after the pass, {single} after the single calls"
        );
    }
    let same = by_pass.bytes() == by_singles.bytes();
    assert!(same, "the pass and the single calls differ");
    if let Some(room) = ruled.room {
        assert!(spent <= room, "the pass spent {spent} of a room of {room}");
        let paid_out = insurance_before - by_pass.insurance();
        let within = paid_out <= i128::from(room);
        assert!(within, "the insurance seat paid {paid_out} of {room}");
    }
});
