//! The fill rule of a shared-budget maker: the interval of sizes that pass, the clip, the
//! worked vectors of `docs/next-layout/02-money-margin-and-liquidation.md`, and a
//! brute-force comparison.

use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const BPS: i128 = 10_000;

fn fill_state(
    equity: i128,
    base: i64,
    locked_bids: u64,
    price: u64,
    side: Side,
) -> SharedFillState {
    SharedFillState {
        equity,
        other_requirement_times_bps: 0,
        base,
        locked_bids,
        locked_asks: 0,
        mark: 100,
        price,
        side,
        im_bps: 2_000,
    }
}

fn lots(lo: u64, hi: u64) -> FillInterval {
    FillInterval::Lots { lo, hi }
}

#[test]
fn a_buy_by_a_short_maker_passes_only_for_sizes_five_through_fifteen() {
    let state = fill_state(100, -10, 0, 100, Side::Bid);
    assert_eq!(max_fill_interval(&state, 1_000), Ok(lots(5, 15)));
    for size in 1..=20 {
        assert_eq!(
            shared_fill_passes(&state, size),
            Ok((5..=15).contains(&size)),
            "size {size}"
        );
    }
}

#[test]
fn a_sell_by_a_long_maker_has_the_mirrored_interval() {
    let state = fill_state(100, 10, 0, 100, Side::Ask);
    assert_eq!(max_fill_interval(&state, 1_000), Ok(lots(5, 15)));
}

#[test]
fn a_price_above_the_mark_narrows_the_window_on_both_sides() {
    let state = fill_state(100, -10, 0, 101, Side::Bid);
    assert_eq!(max_fill_interval(&state, 1_000), Ok(lots(6, 14)));
    assert_eq!(shared_fill_passes(&state, 14), Ok(true));
    assert_eq!(shared_fill_passes(&state, 15), Ok(false));
    assert_eq!(shared_fill_passes(&state, 6), Ok(true));
    assert_eq!(shared_fill_passes(&state, 5), Ok(false));
}

#[test]
fn locked_bid_lots_lower_the_upper_end() {
    let state = fill_state(100, -10, 3, 100, Side::Bid);
    assert_eq!(max_fill_interval(&state, 1_000), Ok(lots(5, 12)));
    assert_eq!(shared_fill_passes(&state, 12), Ok(true));
    assert_eq!(shared_fill_passes(&state, 13), Ok(false));
}

#[test]
fn locked_ask_lots_raise_the_lower_end() {
    let mut state = fill_state(100, -10, 0, 100, Side::Bid);
    state.locked_asks = 2;
    assert_eq!(max_fill_interval(&state, 1_000), Ok(lots(7, 15)));
}

#[test]
fn other_markets_under_water_leave_no_size_at_all() {
    let mut state = fill_state(100, -10, 0, 100, Side::Bid);
    state.other_requirement_times_bps = 1_500_000;
    assert_eq!(max_fill_interval(&state, 1_000), Ok(FillInterval::Empty));
    assert_eq!(shared_clip(&state, 40, 40, 40), Ok(0));
}

#[test]
fn the_clip_against_vector_one_for_every_taker_size() {
    let state = fill_state(100, -10, 0, 100, Side::Bid);
    assert_eq!(shared_clip(&state, 40, 40, 40), Ok(15));
    assert_eq!(shared_clip(&state, 12, 40, 40), Ok(12));
    assert_eq!(shared_clip(&state, 5, 40, 40), Ok(5));
    assert_eq!(shared_clip(&state, 4, 40, 40), Ok(0));
    assert_eq!(shared_clip(&state, 40, 4, 40), Ok(0));
    assert_eq!(shared_clip(&state, 40, 5, 40), Ok(5));
    assert_eq!(shared_clip(&state, 40, 12, 40), Ok(12));
    assert_eq!(shared_clip(&state, 40, 20, 40), Ok(15));
    assert_eq!(shared_clip(&state, 40, 40, 4), Ok(0));
    assert_eq!(shared_clip(&state, 40, 40, 9), Ok(9));
}

#[test]
fn a_size_of_zero_to_clip_to_is_no_fill() {
    let state = fill_state(100, -10, 0, 100, Side::Bid);
    assert_eq!(max_fill_interval(&state, 0), Ok(FillInterval::Empty));
    assert_eq!(shared_clip(&state, 0, 40, 40), Ok(0));
}

#[test]
fn a_flat_maker_with_ample_equity_takes_every_size_up_to_the_cut() {
    let state = fill_state(1_000_000, 0, 0, 100, Side::Bid);
    assert_eq!(max_fill_interval(&state, 77), Ok(lots(1, 77)));
    assert_eq!(shared_clip(&state, 90, 80, 77), Ok(77));
}

#[test]
fn zero_equity_passes_only_what_needs_no_margin() {
    let flat = fill_state(0, 0, 0, 100, Side::Bid);
    assert_eq!(max_fill_interval(&flat, 10), Ok(FillInterval::Empty));
    let mut at_mark_zero_margin = flat;
    at_mark_zero_margin.im_bps = 0;
    assert_eq!(max_fill_interval(&at_mark_zero_margin, 10), Ok(lots(1, 10)));
}

#[test]
fn a_fill_through_zero_is_judged_on_the_side_it_ends_on() {
    let state = fill_state(300, -3, 0, 100, Side::Bid);
    assert_eq!(max_fill_interval(&state, 100), Ok(lots(1, 18)));
    assert_eq!(shared_fill_passes(&state, 18), Ok(true));
    assert_eq!(shared_fill_passes(&state, 19), Ok(false));
}

#[test]
fn arithmetic_that_does_not_fit_is_an_error_and_not_a_wrong_answer() {
    let mut state = fill_state(i128::MAX, -10, 0, 100, Side::Bid);
    assert_eq!(
        max_fill_interval(&state, 10),
        Err(EngineError::MathOverflow)
    );
    state.equity = 100;
    state.other_requirement_times_bps = i128::MIN;
    assert_eq!(
        max_fill_interval(&state, 10),
        Err(EngineError::MathOverflow)
    );
}

/// The slow, obviously correct reference: every number is spelled out, the position is
/// rebuilt after each size from base and quote, and nothing is shared with the module.
#[derive(Clone, Copy, Debug)]
struct Case {
    other_equity: i128,
    quote: i128,
    base: i64,
    locked_bids: u64,
    locked_asks: u64,
    mark: u64,
    price: u64,
    buys: bool,
    im_bps: u16,
    other_requirement: i128,
}

impl Case {
    fn state(&self) -> SharedFillState {
        let equity = self.other_equity + i128::from(self.base) * i128::from(self.mark) + self.quote;
        SharedFillState {
            equity,
            other_requirement_times_bps: self.other_requirement,
            base: self.base,
            locked_bids: self.locked_bids,
            locked_asks: self.locked_asks,
            mark: self.mark,
            price: self.price,
            side: if self.buys { Side::Bid } else { Side::Ask },
            im_bps: self.im_bps,
        }
    }

    fn passes(&self, n: i128) -> bool {
        let moved = if self.buys { n } else { -n };
        let base = i128::from(self.base) + moved;
        let quote = self.quote - moved * i128::from(self.price);
        let equity = self.other_equity + base * i128::from(self.mark) + quote;
        let mut worst = 0;
        worst = worst.max(base + i128::from(self.locked_bids));
        worst = worst.max(i128::from(self.locked_asks) - base);
        let required =
            self.other_requirement + worst * i128::from(self.mark) * i128::from(self.im_bps);
        equity * BPS >= required
    }

    fn feasible(&self, want: u64) -> Vec<u64> {
        (1..=want).filter(|n| self.passes(i128::from(*n))).collect()
    }
}

/// Checks the module against the scan: same interval, no gaps, same clip.
fn agrees(case: &Case, want: u64) {
    let feasible = case.feasible(want);
    let state = case.state();
    let expected = match (feasible.first(), feasible.last()) {
        (Some(first), Some(last)) => {
            assert_eq!(
                feasible.len() as u64,
                last - first + 1,
                "a gap in the feasible sizes of {case:?}, want {want}: {feasible:?}"
            );
            lots(*first, *last)
        }
        _ => FillInterval::Empty,
    };
    assert_eq!(
        max_fill_interval(&state, want),
        Ok(expected),
        "{case:?} want {want}"
    );
    for n in [1, want / 2, want, want + 1] {
        assert_eq!(
            shared_fill_passes(&state, n),
            Ok(case.passes(i128::from(n))),
            "{case:?} n {n}"
        );
    }
    let clip = feasible.last().copied().unwrap_or(0);
    assert_eq!(
        shared_clip(&state, want, u64::MAX, u64::MAX),
        Ok(clip),
        "{case:?} want {want}"
    );
}

fn signed_to(bits: u32) -> impl Strategy<Value = i128> {
    (0u32..=bits).prop_flat_map(|b| {
        let top = 1i128 << b;
        -top..=top
    })
}

fn small_case() -> impl Strategy<Value = (Case, u64)> {
    (
        -3_000i128..=60_000,
        -20_000i128..=20_000,
        -60i64..=60,
        0u64..=40,
        0u64..=40,
        1u64..=300,
        any::<u16>(),
        any::<bool>(),
        1u16..=10_000,
        prop_oneof![Just(0i128), 0i128..=3_000_000],
        1u64..=120,
    )
        .prop_map(
            |(other_equity, quote, base, lb, la, mark, wobble, buys, im, other_req, want)| {
                let low = (mark / 2).max(1);
                let span = mark.saturating_mul(3) / 2 - low + 1;
                (
                    Case {
                        other_equity,
                        quote,
                        base,
                        locked_bids: lb,
                        locked_asks: la,
                        mark,
                        price: low + u64::from(wobble) % span,
                        buys,
                        im_bps: im,
                        other_requirement: other_req,
                    },
                    want,
                )
            },
        )
}

/// Marks to 2^35, prices to 2^36, lots to 2^17 and equity to 2^62, with the equity
/// sometimes set near the point where the window opens.
fn extreme_case() -> impl Strategy<Value = (Case, u64)> {
    (
        signed_to(62),
        signed_to(61),
        -(1i64 << 17)..=(1i64 << 17),
        0u64..=(32 << 17),
        0u64..=(32 << 17),
        1u64..=(1 << 35),
        any::<u64>(),
        any::<bool>(),
        1u16..=10_000,
        0i128..=(1i128 << 72),
        1u64..=3_000,
        (0u8..3, -3_000i128..=3_000),
    )
        .prop_map(
            |(
                other_equity,
                quote,
                base,
                lb,
                la,
                mark,
                wobble,
                buys,
                im,
                other_req,
                want,
                (tune, offset),
            )| {
                let low = (mark / 2).max(1);
                let span = mark.saturating_mul(3) / 2 - low + 1;
                let mut case = Case {
                    other_equity,
                    quote,
                    base,
                    locked_bids: lb,
                    locked_asks: la,
                    mark,
                    price: low + wobble % span,
                    buys,
                    im_bps: im,
                    other_requirement: other_req,
                };
                if tune > 0 {
                    let size = i128::from(base).abs().max(1);
                    let need = (other_req + size * i128::from(mark) * i128::from(im)) / BPS;
                    let at_open = need - i128::from(base) * i128::from(mark) - quote;
                    case.other_equity = at_open + offset * i128::from(mark);
                }
                (case, want)
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    #[test]
    fn the_interval_matches_a_scan_of_every_size_on_small_cases(
        (case, want) in small_case()
    ) {
        agrees(&case, want);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6_000))]

    #[test]
    fn the_interval_matches_a_scan_of_every_size_near_the_interval_bounds(
        (case, want) in extreme_case()
    ) {
        agrees(&case, want);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn the_interval_matches_a_scan_of_every_size_up_to_the_open_interest_ceiling(
        (mut case, _) in extreme_case()
    ) {
        case.other_equity = case.other_equity.clamp(-(1 << 50), 1 << 50);
        agrees(&case, 1 << 17);
    }
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn up_to(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

#[test]
fn the_scan_reaches_every_kind_of_case_and_never_finds_a_gap() {
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    let (mut empty, mut prefix_like, mut window, mut capped, mut crossing, mut zero_equity) =
        (0, 0, 0, 0, 0, 0);
    for _ in 0..20_000 {
        let mark = 1 + rng.up_to(200);
        let base = i64::try_from(rng.up_to(61)).unwrap() - 30;
        let case = Case {
            other_equity: i128::from(rng.up_to(6_000))
                - 1_000
                - i128::from(base) * i128::from(mark),
            quote: 0,
            base,
            locked_bids: rng.up_to(10),
            locked_asks: rng.up_to(10),
            mark,
            price: (mark / 2).max(1) + rng.up_to(mark + 1),
            buys: rng.up_to(2) == 0,
            im_bps: 500 + u16::try_from(rng.up_to(3_000)).unwrap(),
            other_requirement: if rng.up_to(4) == 0 {
                i128::from(rng.up_to(2_000_000))
            } else {
                0
            },
        };
        let want = 1 + rng.up_to(80);
        agrees(&case, want);
        let state = case.state();
        match max_fill_interval(&state, want).unwrap() {
            FillInterval::Empty => empty += 1,
            FillInterval::Lots { lo, hi } => {
                if lo == 1 {
                    prefix_like += 1;
                } else {
                    window += 1;
                }
                if hi == want {
                    capped += 1;
                }
                let moved = i64::try_from(lo).unwrap();
                let after = if case.buys {
                    case.base + moved
                } else {
                    case.base - moved
                };
                if (case.base < 0) != (after < 0) {
                    crossing += 1;
                }
            }
        }
        if state.equity == 0 {
            zero_equity += 1;
        }
    }
    assert!(empty > 500, "empty {empty}");
    assert!(prefix_like > 500, "prefix {prefix_like}");
    assert!(window > 500, "window {window}");
    assert!(capped > 500, "capped {capped}");
    assert!(crossing > 100, "crossing {crossing}");
    assert!(zero_equity > 0, "zero equity {zero_equity}");
}
