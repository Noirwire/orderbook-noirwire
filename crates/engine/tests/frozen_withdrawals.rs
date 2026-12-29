//! A withdrawal that values a position with no fresh mark
//! (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5, "Withdrawals, as
//! built"): a closed market's leg at the edge of its group's planned gap from the frozen
//! mark, and a wound-down market's leg at its settlement price, each counting the loss
//! there in full and the profit as zero, with its initial margin at the frozen mark or the
//! settlement price. A leg with neither is refused as stale, and with every held mark fresh
//! nothing changes.

mod common;

use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const IM: u16 = 2_000;
const MM: u16 = 1_000;
const FUNDS: u64 = 10_000;
const LOTS: i64 = 10;
/// From the last print to the close, inside the market's `max_price_age` of 60 seconds.
const CLOSE_AFTER: i64 = 30;
/// How long the feed has been silent when the seat withdraws: past `max_price_age`.
const SILENT: i64 = 600;
/// Long enough for a wound-down market's feed to be dead.
const DEAD: i64 = 3_600;
/// The tick of `free_perp`: every order price is a multiple of it.
const TICK: u64 = 10;
/// The group of stocks and indices, which every market of these tests is in.
const STOCKS: u8 = 1;
/// The planned gap of the vector's group.
const GAP: u16 = 2_500;
const IN_STOCKS: [u8; MARKET_IDS] = [STOCKS; MARKET_IDS];

/// A perp market at `im` and `mm`, and a seat of `funds` holding `base` lots, long when
/// positive, traded at `entry` with a counterparty; then the mark prints `frozen` at
/// `printed_at`.
struct Desk {
    w: World,
    m: usize,
    seat: u32,
    printed_at: i64,
}

fn desk(im: u16, mm: u16, funds: u64, base: i64, entry: u64, frozen: u64) -> Desk {
    let mut params = free_perp();
    params.im_bps = im;
    params.mm_bps = mm;
    let (mut w, m) = perp_world(params);
    let seat = funded(&mut w, funds);
    let other = funded(&mut w, 1_000_000_000);
    w.set_price(m, entry);
    let lots = base.unsigned_abs();
    if base > 0 {
        buy_from(&mut w, m, seat, other, entry, lots);
    } else {
        buy_from(&mut w, m, other, seat, entry, lots);
    }
    w.set_price(m, frozen);
    let printed_at = w.now;
    Desk {
        w,
        m,
        seat,
        printed_at,
    }
}

/// The long of the vector: 10 lots bought at `entry` with 10,000, the mark then `frozen`.
fn long_at(entry: u64, frozen: u64) -> Desk {
    desk(IM, MM, FUNDS, LOTS, entry, frozen)
}

impl Desk {
    /// The rows as the risk pages hold them, with the market closed `closed_after` seconds
    /// after its last print.
    fn closed_after(&self, closed_after: i64) -> Vec<MarketRisk> {
        let mut rows = self.w.risks();
        rows[self.m].session = SESSION_CLOSED;
        rows[self.m].session_changed_at = self.printed_at + closed_after;
        rows
    }

    fn closed(&self) -> Vec<MarketRisk> {
        self.closed_after(CLOSE_AFTER)
    }

    fn withdraw(&mut self, rows: &[MarketRisk], amount: u64, hold: &Hold<'_>) -> EngineResult<()> {
        withdraw_under(&mut self.w, self.seat, rows, amount, hold)
    }
}

/// A collateral withdrawal of `amount` from `seat` over `rows` under `hold`. A refused one
/// changes no byte.
fn withdraw_under(
    w: &mut World,
    seat: u32,
    rows: &[MarketRisk],
    amount: u64,
    hold: &Hold<'_>,
) -> EngineResult<()> {
    let env = Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: rows,
        hash: sha,
    };
    let key = w.key(seat);
    let before = w.bytes();
    let done = withdraw_held(
        &mut ledger(&mut w.header, &mut w.seats),
        None,
        &env,
        Trader { seat, owner: &key },
        Asset::Collateral,
        amount,
        hold,
    );
    if done.is_ok() {
        w.custody_collateral -= i128::from(amount);
    } else {
        assert_eq!(w.bytes(), before, "a refused withdrawal changes nothing");
    }
    w.check_invariants();
    done
}

/// The rule of 7.5 on, the stocks group planned to gap `gap` basis points.
fn valued_across(gap: u16) -> Hold<'static> {
    let mut gap_bps = [0; GROUPS];
    gap_bps[usize::from(STOCKS)] = gap;
    Hold {
        groups: &IN_STOCKS,
        gap_bps,
        valuation_marks: true,
        ..Hold::default()
    }
}

/// The rule of 7.5 on across the vector's planned gap.
fn valued() -> Hold<'static> {
    valued_across(GAP)
}

/// The profit wait with nothing above the seat's collateral held, so a test reaches the
/// valuation while a market is unsettled.
fn waiting(now: i64) -> Hold<'static> {
    Hold {
        profit_wait: Some(ProfitWait {
            principal: u64::MAX,
            wait: 0,
            last_unsettled: now,
        }),
        ..valued()
    }
}

/// The edge of the planned gap `gap` from `frozen` that hurts a position long when `long`.
fn edge(frozen: u64, gap: u16, long: bool) -> u64 {
    let scaled = u128::from(frozen);
    let gap = u128::from(gap);
    let edge = if long {
        scaled * (10_000 - gap) / 10_000
    } else {
        (scaled * (10_000 + gap)).div_ceil(10_000)
    };
    u64::try_from(edge).unwrap()
}

/// All a seat of `funds` holding `base` lots bought at `entry` may take out at a frozen
/// `frozen` across `gap`, by the rule of 7.5: the loss at the gap's edge in full, the profit
/// as zero, the initial margin at the frozen mark; below 1 when it may take nothing.
fn allowed(funds: u64, base: i64, entry: u64, frozen: u64, gap: u16, im: u16) -> i128 {
    let at = edge(frozen, gap, base > 0);
    let value = i128::from(base) * (i128::from(at) - i128::from(entry));
    let counted = i128::from(funds) + value.min(0);
    let required = i128::from(base.unsigned_abs()) * i128::from(frozen) * i128::from(im);
    ((counted * 10_000 - required) / 10_000).min(i128::from(funds))
}

/// The seat of 50,000 long 100 lots at 1,000 whose market closed at 1,000: valued at the
/// frozen mark it could take out the 30,000 above its initial margin and owe 10,000 at a
/// reopening at 700. Valued at the lower edge of its group's planned gap of 2,500, 750, it
/// loses 25,000 there, so it takes out at most 5,000 and still holds 15,000 at 700.
#[test]
fn a_withdrawal_at_a_frozen_mark_leaves_the_seat_solvent_at_its_groups_planned_gap() {
    let mut d = desk(IM, MM, 50_000, 100, 1_000, 1_000);
    d.w.now += SILENT;
    let rows = d.closed();
    assert_eq!(
        d.withdraw(&rows, 30_000, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(
        d.withdraw(&rows, 5_001, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(d.withdraw(&rows, 5_000, &valued()), Ok(()));
    assert_eq!(d.w.collateral(d.seat), 45_000);

    d.w.set_price(d.m, 750);
    assert_eq!(
        d.w.equity(d.seat),
        20_000,
        "the initial margin at the frozen mark"
    );
    assert!(d.w.equity(d.seat) >= d.w.maintenance_margin(d.seat));
    d.w.set_price(d.m, 700);
    assert_eq!(
        d.w.equity(d.seat),
        15_000,
        "a gap past the planned one, still solvent"
    );
}

#[test]
fn a_frozen_leg_of_a_group_with_no_planned_gap_has_no_price() {
    let mut d = long_at(1_000, 1_100);
    d.w.now += SILENT;
    let rows = d.closed();
    assert_eq!(
        d.withdraw(&rows, 1, &valued_across(0)),
        Err(EngineError::StalePrice)
    );
    let elsewhere = Hold {
        groups: &[NO_GROUP; MARKET_IDS],
        ..valued()
    };
    assert_eq!(
        d.withdraw(&rows, 1, &elsewhere),
        Err(EngineError::StalePrice),
        "a market of no group has no planned gap"
    );
    assert_eq!(d.withdraw(&rows, 1, &valued()), Ok(()));
}

/// A move between balances and a vault's cash move debit collateral through the engine's
/// plain `withdraw`, which values no frozen mark: a closed leg whose feed is silent stops
/// both until the mark is fresh, so neither is softer than a withdrawal.
#[test]
fn the_debit_a_move_or_a_vault_cash_move_makes_values_no_frozen_mark() {
    let mut d = long_at(1_000, 1_100);
    d.w.now += SILENT;
    let rows = d.closed();
    let key = d.w.key(d.seat);
    let env = Env {
        now: d.w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: d.w.max_steps,
        markets: &rows,
        hash: sha,
    };
    let before = d.w.bytes();
    assert_eq!(
        withdraw(
            &mut ledger(&mut d.w.header, &mut d.w.seats),
            None,
            &env,
            Trader {
                seat: d.seat,
                owner: &key,
            },
            Asset::Collateral,
            1,
        ),
        Err(EngineError::StalePrice)
    );
    assert_eq!(d.w.bytes(), before);
    assert_eq!(d.withdraw(&rows, 1, &valued()), Ok(()), "a withdrawal may");
}

/// Bought at 1,000 and frozen at 1,100: valued at the gap's lower edge, 825, the long loses
/// 1,750 there and its profit counts as zero, so 6,050 leaves above the 2,200 of initial
/// margin at the frozen mark.
#[test]
fn a_frozen_leg_in_profit_lets_out_what_survives_its_groups_planned_gap() {
    let mut frozen = long_at(1_000, 1_100);
    frozen.w.now += SILENT;
    let rows = frozen.closed();
    assert_eq!(edge(1_100, GAP, true), 825);
    assert_eq!(
        frozen.withdraw(&rows, 6_051, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(frozen.withdraw(&rows, 6_050, &valued()), Ok(()));
    assert_eq!(frozen.w.collateral(frozen.seat), 3_950);
    frozen.w.set_price(frozen.m, 673);
    assert!(frozen.w.equity(frozen.seat) >= frozen.w.maintenance_margin(frozen.seat));
    frozen.w.set_price(frozen.m, 672);
    assert!(frozen.w.equity(frozen.seat) < frozen.w.maintenance_margin(frozen.seat));
    frozen.w.set_price(frozen.m, 605);
    assert_eq!(
        frozen.w.equity(frozen.seat),
        0,
        "solvent down to 45% below the frozen mark"
    );

    let mut live = long_at(1_000, 1_100);
    let rows = live.w.risks();
    assert_eq!(
        live.withdraw(&rows, 8_801, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(
        live.withdraw(&rows, 8_800, &valued()),
        Ok(()),
        "a fresh mark counts the profit"
    );
}

#[test]
fn a_frozen_leg_in_loss_lets_out_less_by_exactly_the_loss() {
    let mut losing = long_at(1_000, 900);
    losing.w.now += SILENT;
    let rows = losing.closed();
    assert_eq!(
        losing.withdraw(&rows, 4_951, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(losing.withdraw(&rows, 4_950, &valued()), Ok(()));

    let mut even = long_at(900, 900);
    even.w.now += SILENT;
    let rows = even.closed();
    assert_eq!(
        even.withdraw(&rows, 5_951, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(even.withdraw(&rows, 5_950, &valued()), Ok(()));
    assert_eq!(
        5_950 - 4_950,
        1_000,
        "the loss of 10 lots from 1,000 to 900"
    );
}

/// A short is valued at the gap's upper edge: sold at 1,000 and frozen at 1,100, it loses
/// `10 * (1,375 - 1,000) = 3,750` there, so 4,050 leaves above the margin of 2,200.
#[test]
fn a_frozen_short_is_valued_at_the_upper_edge_of_its_groups_planned_gap() {
    let mut short = desk(IM, MM, FUNDS, -LOTS, 1_000, 1_100);
    short.w.now += SILENT;
    let rows = short.closed();
    assert_eq!(edge(1_100, GAP, false), 1_375);
    assert_eq!(
        short.withdraw(&rows, 4_051, &valued()),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(short.withdraw(&rows, 4_050, &valued()), Ok(()));
}

#[test]
fn a_leg_with_no_frozen_mark_refuses_every_withdrawal_as_stale() {
    let mut last_day = long_at(1_000, 1_100);
    last_day.w.now = last_day.printed_at + CLOSE_AFTER + CLOSED_VALUATION_MAX;
    let rows = last_day.closed();
    assert_eq!(last_day.withdraw(&rows, 1, &valued()), Ok(()));
    last_day.w.now += 1;
    assert_eq!(
        last_day.withdraw(&rows, 1, &valued()),
        Err(EngineError::StalePrice),
        "past seven days after the close"
    );

    let mut stale_at_close = long_at(1_000, 1_100);
    stale_at_close.w.now += SILENT;
    let rows = stale_at_close.closed_after(61);
    assert_eq!(
        stale_at_close.withdraw(&rows, 1, &valued()),
        Err(EngineError::StalePrice)
    );

    let mut open = long_at(1_000, 1_100);
    open.w.now += SILENT;
    let rows = open.w.risks();
    assert_eq!(
        open.withdraw(&rows, 1, &valued()),
        Err(EngineError::StalePrice),
        "an open market whose feed is silent has no frozen mark"
    );

    let mut settling = long_at(1_000, 1_100);
    settling.w.now += SILENT;
    let mut rows = settling.closed();
    rows[settling.m].oracle_health = ORACLE_SETTLING;
    assert_eq!(
        settling.withdraw(&rows, 1, &valued()),
        Err(EngineError::OracleIncident),
        "the hold comes first"
    );
    let now = settling.w.now;
    assert_eq!(
        settling.withdraw(&rows, 1, &waiting(now)),
        Err(EngineError::StalePrice),
        "a frozen mark never values a market that is not healthy"
    );
}

#[test]
fn with_the_valuation_marks_off_a_closed_leg_whose_feed_is_silent_blocks_every_withdrawal() {
    let mut off = long_at(1_000, 1_100);
    off.w.now += SILENT;
    let rows = off.closed();
    assert_eq!(
        off.withdraw(&rows, 1, &Hold::default()),
        Err(EngineError::StalePrice)
    );
    let (mut wound, rows) = wound_down(1_100);
    let off_while_waiting = Hold {
        valuation_marks: false,
        ..waiting(wound.w.now)
    };
    assert_eq!(
        wound.withdraw(&rows, 1, &off_while_waiting),
        Err(EngineError::StalePrice),
        "a wound-down leg is valued only with the valuation marks on"
    );
}

/// The long of the vector on a market whose feed died: the row settling, its mark the
/// entry, long stale, and its market not wound down.
fn dead_feed() -> (Desk, Vec<MarketRisk>) {
    let mut d = long_at(1_000, 1_000);
    d.w.now += DEAD;
    let mut rows = d.w.risks();
    rows[d.m].oracle_health = ORACLE_SETTLING;
    (d, rows)
}

/// The long of the vector on a market wound down at `price` after its feed died: the row
/// settling, flagged wound down and holding the settlement price as its mark.
fn wound_down(price: u64) -> (Desk, Vec<MarketRisk>) {
    let (d, mut rows) = dead_feed();
    rows[d.m].wound_down = true;
    rows[d.m].mark = price;
    (d, rows)
}

#[test]
fn a_wound_down_leg_is_valued_at_its_settlement_price_with_the_profit_counted_as_zero() {
    let (mut gain, rows) = wound_down(1_020);
    let now = gain.w.now;
    assert_eq!(
        gain.withdraw(&rows, 1, &valued()),
        Err(EngineError::OracleIncident),
        "while it settles every collateral withdrawal is held"
    );
    assert_eq!(
        gain.withdraw(&rows, 7_961, &waiting(now)),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(gain.withdraw(&rows, 7_960, &waiting(now)), Ok(()));

    let (mut loss, rows) = wound_down(980);
    assert_eq!(
        loss.withdraw(&rows, 7_841, &waiting(now)),
        Err(EngineError::InsufficientMargin)
    );
    assert_eq!(loss.withdraw(&rows, 7_840, &waiting(now)), Ok(()));

    let (mut unflagged, rows) = dead_feed();
    assert_eq!(
        unflagged.withdraw(&rows, 1, &waiting(now)),
        Err(EngineError::StalePrice),
        "a dead feed on a market not wound down values nothing"
    );
}

/// The widest reopening band, in basis points of the frozen mark, that the margins carry:
/// `(im - mm) * 10,000 >= b * (10,000 + mm)`.
fn widest_band(im: u16, mm: u16) -> u64 {
    u64::from(im - mm) * 10_000 / (10_000 + u64::from(mm))
}

/// One world of two fresh markets: a seat of `funds` trading `base` lots of each at
/// `entry_ticks` ticks, the mark then moved to `mark`, and market 0's funding index moved
/// to `index`. A trade the margin refuses is left out, and the maker's order stays resting.
fn fresh_world(funds: u64, legs: [(i64, u64, u64); 2], index: i64) -> (World, u32) {
    let mut w = World::new(10, 8);
    for id in 0..2u8 {
        let mut params = free_perp();
        params.market_id = id;
        params.im_bps = IM;
        params.mm_bps = MM;
        w.add_market(params);
    }
    let seat = funded(&mut w, funds);
    let other = funded(&mut w, 1_000_000_000);
    for (m, (base, entry_ticks, mark)) in legs.into_iter().enumerate() {
        let entry = entry_ticks * TICK;
        w.set_price(m, entry);
        let lots = base.unsigned_abs();
        if lots > 0 {
            let (maker, taker) = if base > 0 {
                (other, seat)
            } else {
                (seat, other)
            };
            let _ = w.place(m, maker, limit(Side::Ask, entry, lots));
            let _ = w.place(m, taker, ioc(Side::Bid, entry, lots));
        }
        w.set_price(m, mark);
    }
    w.set_funding_index(0, index);
    (w, seat)
}

proptest! {
    /// A close is accepted only at a mark fresh at that moment (`require_closable`), so every
    /// accepted close leaves a frozen mark that values the leg for `CLOSED_VALUATION_MAX`
    /// after it while the market is healthy.
    #[test]
    fn every_close_records_a_frozen_mark(
        close_after in 0i64..=120,
        read_after in prop_oneof![Just(0i64), Just(CLOSED_VALUATION_MAX), 0..=CLOSED_VALUATION_MAX],
    ) {
        let mut d = long_at(1_000, 1_100);
        let closes_at = d.printed_at + close_after;
        let market = &d.w.markets[d.m];
        let closable = require_closable(&market.params, &market.price, closes_at);
        prop_assert_eq!(closable.is_ok(), close_after <= 60);
        if closable.is_ok() {
            d.w.now = closes_at + read_after;
            let rows = d.closed_after(close_after);
            prop_assert_eq!(d.withdraw(&rows, 1, &valued()), Ok(()));
        }
    }

    /// With every held market's mark fresh, turning the valuation of 7.5 on changes no
    /// verdict and no byte, whatever the positions, the resting orders, the funding, the
    /// amount and whether a row reads closed.
    #[test]
    fn with_every_held_market_fresh_the_valuation_marks_change_nothing(
        funds in 1u64..60_000,
        legs in proptest::array::uniform2((-20i64..=20, 90u64..=110, 500u64..=2_000)),
        index in -50i64..=50,
        amount in 1u64..70_000,
        closed in any::<bool>(),
    ) {
        let (mut off, seat) = fresh_world(funds, legs, index);
        let (mut on, _) = fresh_world(funds, legs, index);
        let mut rows = on.risks();
        if closed {
            rows[0].session = SESSION_CLOSED;
            rows[0].session_changed_at = on.now;
        }
        let current = withdraw_under(&mut off, seat, &rows, amount, &Hold::default());
        let with_marks = withdraw_under(&mut on, seat, &rows, amount, &valued());
        prop_assert_eq!(current, with_marks);
        prop_assert_eq!(off.bytes(), on.bytes());
    }

    /// The bound of 7.5: when `(im - mm) * 10,000 >= b * (10,000 + mm)`, a seat that took
    /// all a frozen mark `M` lets out is at or above maintenance at every reopening price
    /// within `b` of `M`, long or short, in profit or in loss.
    #[test]
    fn a_withdrawal_at_a_frozen_mark_leaves_the_seat_at_maintenance_at_any_reopening_inside_the_band(
        mm in 500u16..=2_500,
        spread in 500u16..=3_000,
        long in any::<bool>(),
        lots in 1i64..=40,
        entry_ticks in 50u64..=200,
        moved_bps in 8_000u64..=12_000,
        extra in 0u64..=20_000,
        silent in (SILENT..=CLOSE_AFTER + CLOSED_VALUATION_MAX),
        band_share in 0u64..=10_000,
        at in 0u64..=10_000,
    ) {
        let im = mm + spread;
        let entry = entry_ticks * TICK;
        let frozen = entry * moved_bps / 10_000;
        let size = lots.unsigned_abs();
        let funds = size * entry * u64::from(im) / 10_000 + 1 + extra;
        let base = if long { lots } else { -lots };
        let mut d = desk(im, mm, funds, base, entry, frozen);
        d.w.now = d.printed_at + silent;
        let rows = d.closed();

        let allowed = allowed(funds, base, entry, frozen, GAP, im);
        if allowed < 1 {
            prop_assert!(d.withdraw(&rows, 1, &valued()).is_err());
            return Ok(());
        }
        let allowed = u64::try_from(allowed).unwrap();
        prop_assert!(d.withdraw(&rows, allowed + 1, &valued()).is_err());
        prop_assert_eq!(d.withdraw(&rows, allowed, &valued()), Ok(()));

        let reach = frozen * (widest_band(im, mm) * band_share / 10_000) / 10_000;
        let reopening = frozen - reach + 2 * reach * at / 10_000;
        d.w.set_price(d.m, reopening);
        prop_assert!(
            d.w.equity(d.seat) >= d.w.maintenance_margin(d.seat),
            "below maintenance at {} after {} out", reopening, allowed
        );
    }

    /// The bound of 7.5 at the planned gap `g`: a seat that took all a frozen mark `M` lets
    /// out still holds the initial margin at `M` wherever the market reopens within `g` of
    /// `M`, long or short, in profit or in loss; a long is also at or above maintenance at
    /// every reopening at or above its edge.
    #[test]
    fn a_withdrawal_at_a_frozen_mark_leaves_the_seat_solvent_anywhere_inside_its_groups_planned_gap(
        mm in 500u16..=2_500,
        spread in 500u16..=3_000,
        gap in MIN_GAP_BPS..=10_000,
        long in any::<bool>(),
        lots in 1i64..=40,
        entry_ticks in 50u64..=200,
        moved_bps in 8_000u64..=12_000,
        extra in 0u64..=20_000,
        at in 0u64..=10_000,
    ) {
        let im = mm + spread;
        let entry = entry_ticks * TICK;
        let frozen = entry * moved_bps / 10_000;
        let size = lots.unsigned_abs();
        let funds = size * entry * u64::from(im) / 10_000 + 1 + extra;
        let base = if long { lots } else { -lots };
        let mut d = desk(im, mm, funds, base, entry, frozen);
        d.w.now += SILENT;
        let rows = d.closed();
        let hold = valued_across(gap);

        let allowed = allowed(funds, base, entry, frozen, gap, im);
        if allowed < 1 {
            prop_assert!(d.withdraw(&rows, 1, &hold).is_err());
            return Ok(());
        }
        let allowed = u64::try_from(allowed).unwrap();
        prop_assert!(d.withdraw(&rows, allowed + 1, &hold).is_err());
        prop_assert_eq!(d.withdraw(&rows, allowed, &hold), Ok(()));

        let reach = frozen * u64::from(gap) / 10_000;
        let low = if long { edge(frozen, gap, true) } else { frozen - reach };
        let high = if long { frozen + reach } else { edge(frozen, gap, false) };
        let reopening = low + (high - low) * at / 10_000;
        d.w.set_price(d.m, reopening.max(1));
        let margin = i128::from(size) * i128::from(frozen) * i128::from(im);
        prop_assert!(
            d.w.equity(d.seat) * 10_000 >= margin,
            "under the initial margin at {} after {} out", reopening, allowed
        );
        if long {
            prop_assert!(d.w.equity(d.seat) >= d.w.maintenance_margin(d.seat));
        }
    }
}
