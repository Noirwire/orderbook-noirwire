//! Decodes the input into traders with positions on three markets and a list of steps:
//! a move of a mark, a deposit to the insurance seat, a liquidation of one seat or a sweep
//! of a range, a cover of one seat's debt or of a range, each under a group room and a
//! house the input picks, and a check of the room itself
//! (`docs/next-layout/08-loss-bounds.md`, sections 3 and 5).
//!
//! Checked after every step: money is conserved; a refused call changes nothing; the
//! insurance seat pays no more than the room it was given, by the call's own count and by
//! its collateral; a cover pays no more than the market recorded, lowers the record by
//! what it paid and raises the covered seat by the same. And the group room: never more
//! than the group's share of the fund, and a spend within it leaves exactly the room less
//! the spend in its group and every other group's room as it was.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::*;

fn rules(input: &mut Input, house: u32) -> LossRules {
    LossRules {
        insurance_room: input.room(),
        house: input.flag().then_some(house),
        ..LossRules::default()
    }
}

fn liquidate(w: &mut World, input: &mut Input, liquidator: u32, maker: u32) {
    let market = usize::from(input.byte()) % USED;
    let target = u32::from(input.byte()) % w.seats.len() as u32;
    let rules = rules(input, maker);
    let (before, insurance) = (w.bytes(), w.insurance());
    match w.liquidate(market, liquidator, target, &rules) {
        Ok((_, tally)) => w.check_room(insurance, tally.insurance_spent, rules.insurance_room),
        Err(_) => assert!(before == w.bytes(), "a refused liquidation changed state"),
    }
}

fn sweep(w: &mut World, input: &mut Input, liquidator: u32, maker: u32) {
    let market = usize::from(input.byte()) % USED;
    let request = RangeRequest {
        start: u32::from(input.byte() % 16),
        count: u16::from(input.byte() % 16),
        size: u64::MAX,
        worst_price: w.markets[market].price.price,
        max_takeovers: input.byte() % 6,
    };
    let rules = rules(input, maker);
    let (before, insurance) = (w.bytes(), w.insurance());
    let risks = w.risks();
    let env = w.env(&risks);
    let key = w.keys[liquidator as usize];
    let mut view = w.markets[market].view();
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let mut journal = Journal::new(&mut w.journal);
    let trader = Trader {
        seat: liquidator,
        owner: &key,
    };
    let swept = liquidate_range_with(
        &mut ledger,
        &mut view,
        &mut journal,
        None,
        &env,
        trader,
        &request,
        &rules,
    );
    match swept {
        Ok((_, tally)) => w.check_room(insurance, tally.insurance_spent, rules.insurance_room),
        Err(_) => assert!(before == w.bytes(), "a refused sweep changed state"),
    }
}

fn cover(w: &mut World, input: &mut Input) {
    let market = usize::from(input.byte()) % USED;
    let start = u32::from(input.byte()) % w.seats.len() as u32;
    let count = if input.flag() {
        1 + u16::from(input.byte() % 16)
    } else {
        0
    };
    let room = input.room();
    let seats_before = w.seats.clone();
    let (before, insurance) = (w.bytes(), w.insurance());
    let recorded = w.markets[market].params.uncovered_shortfall;
    let mut ledger = LedgerMut {
        header: &mut w.header,
        seats: &mut w.seats,
    };
    let params = &mut w.markets[market].params;
    let covered = if count == 0 {
        cover_shortfall_with(&mut ledger, params, None, start, room)
    } else {
        cover_shortfall_range_with(&mut ledger, params, None, start, count, room)
    };
    let tally = match covered {
        Ok(tally) => tally,
        Err(_) => {
            assert!(before == w.bytes(), "a refused cover changed state");
            return;
        }
    };
    let fell = insurance - w.insurance();
    let counted = fell == i128::from(tally.insurance_spent);
    assert!(counted, "the cover miscounted the fund");
    w.check_room(insurance, tally.insurance_spent, room);
    let now_recorded = w.markets[market].params.uncovered_shortfall;
    let paid = tally.paid;
    assert!(paid <= recorded, "a cover paid {paid} of {recorded}");
    assert!(recorded - now_recorded == paid, "the record fell by more");
    let raised: i128 = w
        .seats
        .iter()
        .zip(&seats_before)
        .enumerate()
        .filter(|(at, _)| *at >= RESERVED_SEATS)
        .map(|(_, (after, before))| i128::from(after.collateral) - i128::from(before.collateral))
        .sum();
    assert!(raised == i128::from(paid), "the seats rose by {raised}");
}

/// A group's room for settings, a fund and spends the input picks, and a spend within it.
fn check_group_room(input: &mut Input) {
    let first = input.within(0, 10_000);
    let second = input.within(0, 10_000 - first);
    let third = input.within(0, 10_000 - first - second);
    let settings = SizingSettings {
        keeper_steps: 1,
        gap_bps: [MIN_GAP_BPS; GROUPS],
        share_bps: [first as u16, second as u16, third as u16],
    };
    let wide = input.flag();
    let mut amount = || {
        let small = input.within(0, 5_000);
        if wide {
            small << 40
        } else {
            small
        }
    };
    let insurance = amount() as i64 - 1_000;
    let spent: [u64; GROUPS] = core::array::from_fn(|_| amount());
    let group = usize::from(input.byte()) % GROUPS;
    let rooms: [u64; GROUPS] =
        core::array::from_fn(|g| group_room(&settings, g, insurance, &spent).unwrap());
    let fund = u128::try_from(insurance.max(0)).unwrap()
        + spent.iter().map(|s| u128::from(*s)).sum::<u128>();
    for g in 0..GROUPS {
        let share = fund * u128::from(settings.share_bps[g]) / 10_000;
        let within = u128::from(rooms[g]) <= share;
        assert!(within, "group {g} has room past its share");
        if u128::from(spent[g]) >= share {
            assert!(rooms[g] == 0, "group {g} spent its share and has room");
        }
    }
    let payable = rooms[group].min(u64::try_from(insurance.max(0)).unwrap());
    let paid = input.within(0, 5_000).min(payable);
    let mut after = spent;
    after[group] += paid;
    let insurance_after = insurance - paid as i64;
    for (g, before) in rooms.iter().enumerate() {
        let room = group_room(&settings, g, insurance_after, &after).unwrap();
        let expected = before - if g == group { paid } else { 0 };
        assert!(room == expected, "a spend of {paid} left group {g} {room}");
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let Staged {
        mut w,
        maker,
        liquidator,
    } = stage(&mut input);
    for _ in 0..12 {
        if input.0.is_empty() {
            break;
        }
        match input.byte() % 6 {
            0 => {
                let market = usize::from(input.byte()) % USED;
                let mark = 10 * input.within(30, 200);
                w.set_mark(market, mark);
            }
            1 => {
                let amount = input.within(0, 5_000);
                w.deposit(INSURANCE_SEAT, amount);
            }
            2 => liquidate(&mut w, &mut input, liquidator, maker),
            3 => sweep(&mut w, &mut input, liquidator, maker),
            4 => cover(&mut w, &mut input),
            _ => check_group_room(&mut input),
        }
        w.check_conserved();
    }
});
