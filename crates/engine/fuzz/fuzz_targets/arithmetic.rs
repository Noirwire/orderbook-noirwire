//! Decodes the input into the plain numbers of the sizing rules
//! (`docs/next-layout/08-loss-bounds.md`, section 2) and of the vault's cutoff
//! (`docs/next-layout/04-vault.md`, R14), from the extremes of each type as often as from
//! anywhere else, and checks each answer against the same figure worked in wider integers.
//!
//! Checked: nothing panics; a group's exposure is rounded up, never down, so no rounding
//! lets a market past its cap; an allowance is a group's share of the fund rounded down,
//! never more than the fund; a group's losses are the sum of its markets'; a market that
//! does not get worse at a change, or a cap that only falls, is never refused for it; and
//! the next cutoff is the first boundary strictly after now on the cutoff's cadence.
#![no_main]

mod world;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::Input;

const BPS: u128 = 10_000;

impl Input<'_> {
    fn u64(&mut self) -> u64 {
        match self.byte() % 4 {
            0 => [0, 1, u64::MAX, u64::MAX - 1, 1 << 32, 1 << 63][usize::from(self.byte()) % 6],
            1 => self.within(0, 10_000),
            _ => u64::from_le_bytes(core::array::from_fn(|_| self.byte())),
        }
    }

    fn u16(&mut self) -> u16 {
        match self.byte() % 3 {
            0 => [0, 1, 10_000, u16::MAX][usize::from(self.byte()) % 4],
            1 => self.within(0, 10_000) as u16,
            _ => u16::from_le_bytes([self.byte(), self.byte()]),
        }
    }

    fn i64(&mut self) -> i64 {
        match self.byte() % 3 {
            0 => [0, 1, -1, i64::MAX, i64::MIN, 3_600][usize::from(self.byte()) % 6],
            1 => self.within(0, 100_000) as i64 - 50_000,
            _ => i64::from_le_bytes(core::array::from_fn(|_| self.byte())),
        }
    }
}

fn exposure(input: &mut Input) -> Exposure {
    Exposure {
        group: usize::from(input.byte()) % (GROUPS + 1),
        mark: input.u64(),
        open_interest_cap: input.u64(),
        liq_penalty_bps: input.u16(),
    }
}

/// `cap * mark * (gap - penalty)`, the loss times 10,000 before rounding; `None` past
/// `u128`.
fn scaled_loss(market: &Exposure, gap_bps: u16) -> Option<u128> {
    let beyond = u128::from(gap_bps.saturating_sub(market.liq_penalty_bps));
    u128::from(market.open_interest_cap)
        .checked_mul(u128::from(market.mark))?
        .checked_mul(beyond)
}

fn settings(input: &mut Input) -> SizingSettings {
    SizingSettings {
        keeper_steps: input.byte() % (MAX_KEEPER_STEPS + 2),
        gap_bps: core::array::from_fn(|_| input.u16()),
        share_bps: core::array::from_fn(|_| input.u16()),
    }
}

fn check_exposure(input: &mut Input) {
    let market = exposure(input);
    let gap = input.u16();
    match (market.loss(gap), scaled_loss(&market, gap)) {
        (Ok(loss), Some(scaled)) => {
            assert!(loss * BPS >= scaled, "a loss rounded down");
            assert!(loss * BPS - scaled < BPS, "a loss rounded up too far");
        }
        (Ok(loss), None) => panic!("loss {loss} where the figure does not fit"),
        (Err(_), scaled) => assert!(
            scaled.is_none_or(|scaled| scaled > u128::MAX - (BPS - 1)),
            "a loss that fits was refused"
        ),
    }
}

fn check_allowance(input: &mut Input) {
    let settings = settings(input);
    let insurance = input.u64();
    for group in 0..GROUPS {
        let allowance = settings.allowance(group, insurance).unwrap();
        let share = u128::from(settings.share_bps[group]);
        let fund = u128::from(insurance);
        assert!(allowance == fund * share / BPS, "allowance rounding");
        if share <= BPS {
            assert!(allowance <= fund, "an allowance past the fund");
        }
    }
    assert!(settings.allowance(GROUPS, insurance).is_err());
}

fn check_group_losses(input: &mut Input) {
    let settings = settings(input);
    let markets: Vec<Exposure> = (0..input.byte() % 5).map(|_| exposure(input)).collect();
    let mut expected = Some([0u128; GROUPS]);
    for market in &markets {
        let summed = expected.and_then(|mut totals| {
            let gap = *settings.gap_bps.get(market.group)?;
            let total = totals.get_mut(market.group)?;
            *total = total.checked_add(market.loss(gap).ok()?)?;
            Some(totals)
        });
        expected = summed;
    }
    match group_losses(&settings, markets.iter().copied()) {
        Ok(losses) => assert!(Some(losses) == expected, "group losses are not the sum"),
        Err(_) => assert!(expected.is_none(), "group losses that fit were refused"),
    }
}

fn check_lowered_cap(input: &mut Input) {
    let settings = settings(input);
    let others: Vec<Exposure> = (0..input.byte() % 3).map(|_| exposure(input)).collect();
    let before = exposure(input);
    let lower = Exposure {
        open_interest_cap: before.open_interest_cap.min(input.u64()),
        ..before
    };
    let insurance = input.u64();
    let changed = check_group_change(&settings, &others, before, lower, insurance);
    assert!(
        changed != Err(EngineError::SizingGroupUnfit),
        "a cap that only fell was refused by the group rule"
    );
}

fn params(input: &mut Input) -> MarketParams {
    let mut params = world::perp(0, 100, 0);
    params.max_move_bps = input.u16();
    params.funding_cap_bps = input.u16();
    params.funding_interval = input.i64();
    params.min_publish_gap = input.u16();
    params.liq_penalty_bps = input.u16();
    params.mm_bps = input.u16();
    params
}

fn check_margin_rule(input: &mut Input) {
    let before = params(input);
    let after = params(input);
    let steps = input.byte() % (MAX_KEEPER_STEPS + 2);
    let deficits = (
        margin_deficit(&before, steps),
        margin_deficit(&after, steps),
    );
    assert!(check_margin_change(Some(&before), &before, steps).is_ok() || deficits.0.is_err());
    if let (Ok(was), Ok(is)) = deficits {
        let changed = check_margin_change(Some(&before), &after, steps);
        let allowed = is == 0 || is <= was;
        assert!(allowed == changed.is_ok(), "the margin rule at a change");
    }
}

fn check_cutoff(input: &mut Input) {
    let (cutoff, epoch, now) = (input.i64(), input.i64(), input.i64());
    let Ok(next) = next_cutoff(cutoff, epoch, now) else {
        return;
    };
    let (next, cutoff, epoch, now) = (
        i128::from(next),
        i128::from(cutoff),
        i128::from(epoch),
        i128::from(now),
    );
    assert!(epoch > 0, "a cutoff on a cadence of {epoch}");
    let first = next > now && next - now <= epoch;
    assert!(first, "the next cutoff is not the first after now");
    assert!((next - cutoff) % epoch == 0, "the cutoff left the cadence");
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    while !input.0.is_empty() {
        match input.byte() % 6 {
            0 => check_exposure(&mut input),
            1 => check_allowance(&mut input),
            2 => check_group_losses(&mut input),
            3 => check_lowered_cap(&mut input),
            4 => check_margin_rule(&mut input),
            _ => check_cutoff(&mut input),
        }
    }
});
