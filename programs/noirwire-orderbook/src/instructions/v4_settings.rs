//! The next layout's market settings: the admin changes a market's limits and its access
//! switches. A change of the margins follows the leverage rule of
//! `docs/next-layout/05-markets-risk-funding-and-sessions.md` 5.3, and the market's risk
//! row is set from the new settings in the same instruction.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::STATUS_PAUSED;

use crate::errors::{engine, OrderbookError};
use crate::instructions::access::switch_next_access;
use crate::instructions::setup::{MarketLimits, UpdateMarket};
use crate::instructions::v4_funding::{named_ext, MarketExtData};
use crate::instructions::v4_markets::AdministerMarketV4;
use crate::instructions::v4_sizing::check_limits_change;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, Scope};
use crate::state::{Exchange, MarketData, PriceData};
use crate::v4::{mirror_market, page_stamp_of, Root4Data};

/// The notice a rise of maintenance takes, in seconds: a day. A rise lands only when its
/// call is sent again this long after the announcement and after the last pause change of
/// the exchange and of the market, so a trader always has a full day of open trading to
/// add margin or reduce (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 5.3).
pub(crate) const MARGIN_RISE_NOTICE: i64 = 86_400;

/// `update_market_v2` on the next layout: the same limits under the same bounds, and a
/// change of the margins only while the market is reduce-only or paused, with maintenance
/// rising by at most `MAX_MM_RISE_BPS`, once until the market is resumed
/// (`LeverageChangeUnsafe`). The price age, the
/// margins and the status the row mirrors are set in the market's risk row in the same
/// instruction, so the next order on any market is margined with them. A market with an
/// extension names it writable, with its book writable, and its funding clock is settled
/// before the change, so a step that ended is charged with the interval, the price age and
/// the cap it ended under. While the sizing check is on, a perp market's new limits must
/// pass the margin rule and the group rule (`docs/next-layout/08-loss-bounds.md`, 2.4),
/// read from the ledger and the risk pages of every perp market named after the fixed
/// accounts; with it off no account is named there. A rise of maintenance is announced by
/// one call and lands when the same call is sent a day later, and a call that raises none
/// takes the announcement back (`margin_rise`).
pub fn update_market_v4(
    ctx: Context<AdministerMarketV4>,
    market_id: u8,
    limits: MarketLimits,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "update_market_v4")?;
    let now = crate::instructions::v4_funding::settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    update_market(accounts, ctx.remaining_accounts, market_id, limits, now)?;
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
        page_stamp_of(&accounts.root4)?,
    )
}

/// What `update_market_v4` writes to the market at `now`, its clock settled: the limits
/// of `limits`, checked against the market's and, with the sizing check on, against the
/// ledger and the pages in `sizing`. A call that announces a rise of maintenance passes the
/// same checks and writes only the announcement, in the market's extension; a call that
/// raises no maintenance takes a standing announcement back.
pub(crate) fn update_market(
    accounts: &AdministerMarketV4,
    sizing: &[AccountInfo],
    market_id: u8,
    limits: MarketLimits,
    now: i64,
) -> Result<()> {
    let scope = Scope::Market(market_id);
    let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let mut ext = named_ext(&root, Some(&accounts.market_ext), market_id)?
        .map(|ext| load_mut::<MarketExtData>(ext, scope))
        .transpose()?;
    let mut market = load_mut::<MarketData>(&accounts.market, scope)?;
    let before = market.params;
    let mut after = before;
    after
        .change_leverage(limits.im_bps, limits.mm_bps)
        .map_err(engine)?;
    let rise = margin_rise(
        &accounts.exchange,
        before.status,
        ext.as_deref(),
        (before.mm_bps, limits.mm_bps),
        now,
    )?;
    limits.apply_to(&mut after)?;
    let mark = load::<PriceData>(&accounts.price_feed, scope)?.price.price;
    check_limits_change(
        &root,
        &accounts.exchange,
        sizing,
        market_id,
        mark,
        &before,
        &after,
    )?;
    if let Some(ext) = ext.as_deref_mut() {
        rise.record(ext, limits.mm_bps, now);
    }
    if rise != Rise::Announced {
        market.params = after;
    }
    Ok(())
}

/// What a call does with the maintenance margin it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rise {
    /// No rise: the call lands at once and takes back a standing announcement.
    None,
    /// A rise not announced at this figure: the call records it and lands nothing.
    Announced,
    /// The announced rise with its notice served: the call lands and clears it.
    Due,
}

impl Rise {
    /// Writes the rise in the market's extension: the announcement of `mm_bps` at `now`,
    /// or none once the call lands. So a call that raises no maintenance takes back a rise
    /// announced before it, and that figure sent again is a new announcement with a new
    /// day of notice.
    fn record(self, ext: &mut MarketExtData, mm_bps: u16, now: i64) {
        match self {
            Rise::Announced => {
                ext.margin_rise_bps = mm_bps;
                ext.margin_rise_at = now;
            }
            Rise::None | Rise::Due => {
                ext.margin_rise_bps = 0;
                ext.margin_rise_at = 0;
            }
        }
    }
}

/// What a call at `now` that moves maintenance from `mm.0` to `mm.1` does, on a market
/// with `status` and extension `ext`. A fall, or no change, lands at once and takes back
/// a standing announcement (`Rise::record`). A rise is refused while the exchange is
/// paused (`MarginRiseWhilePaused`) or the market is (`MarketPaused`), and on a market
/// with no extension to record it (`MarginRiseNeedsExt`).
/// A figure other than the one announced is announced. The announced figure lands once
/// `MARGIN_RISE_NOTICE` has passed since the latest of its announcement, the exchange's
/// last pause change and the market's (`MarginRiseNotDue` before), so a pause inside the
/// notice starts it again at its end, and no transaction raises maintenance with less
/// warning than a full day in which a seat could add margin or reduce.
fn margin_rise(
    exchange: &Exchange,
    status: u8,
    ext: Option<&MarketExtData>,
    mm: (u16, u16),
    now: i64,
) -> Result<Rise> {
    let (before_mm, after_mm) = mm;
    require_rise_admitted(exchange.paused, before_mm, after_mm)?;
    if after_mm <= before_mm {
        return Ok(Rise::None);
    }
    require!(status != STATUS_PAUSED, OrderbookError::MarketPaused);
    let ext = ext.ok_or(OrderbookError::MarginRiseNeedsExt)?;
    if ext.margin_rise_bps != after_mm {
        return Ok(Rise::Announced);
    }
    let since = ext
        .margin_rise_at
        .max(ext.pause_changed_at)
        .max(exchange.pause_changed_at);
    require!(
        now >= since.saturating_add(MARGIN_RISE_NOTICE),
        OrderbookError::MarginRiseNotDue
    );
    Ok(Rise::Due)
}

/// Refuses a rise of maintenance from `before_mm` to `after_mm` while the exchange is
/// `paused` (`MarginRiseWhilePaused`). A paused exchange refuses every deposit and order
/// while liquidations go on, so a seat a rise puts under maintenance could neither add
/// margin nor reduce before it is taken over. A fall, or no change, never makes a seat
/// liquidatable and passes paused.
fn require_rise_admitted(paused: bool, before_mm: u16, after_mm: u16) -> Result<()> {
    require!(
        !paused || after_mm <= before_mm,
        OrderbookError::MarginRiseWhilePaused
    );
    Ok(())
}

/// `set_market_access` on the next layout: the same switches of a perp market's maker list
/// and taker list. With the maker list off, which is how a market is created on the next
/// layout, any seat may rest orders there. No risk row holds either switch. A list is not
/// switched on for an id of 8 or more (`AccessListUnavailable`), since a seat's lists name
/// ids 0 to 7 alone.
pub fn set_market_access_v4(
    ctx: Context<UpdateMarket>,
    market_id: u8,
    makers_listed: bool,
    takers_listed: bool,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_market_access_v4")?;
    switch_next_access(
        &ctx.accounts.market,
        market_id,
        makers_listed,
        takers_listed,
    )
}

#[cfg(test)]
mod tests {
    use anchor_lang::prelude::*;
    use bytemuck::Zeroable;
    use core::mem::offset_of;
    use noirwire_orderbook_engine::{
        MarketParams, KIND_PERP, STATUS_ACTIVE, STATUS_PAUSED, STATUS_REDUCE_ONLY,
    };

    use super::{require_rise_admitted, update_market};
    use crate::errors::OrderbookError;
    use crate::growth_tests::{at, exchange_account, live_exchange, signer};
    use crate::instructions::setup::MarketLimits;
    use crate::instructions::v4_funding::{record_market_pause, MarketExtData};
    use crate::instructions::v4_markets::AdministerMarketV4;
    use crate::loader::{load, load_mut, Scope};
    use crate::state::{Exchange, MarketData, PriceData, RollupAccount, HEADER_LEN, LAYOUT_V4};
    use crate::trigger_tests::{global, market_stamped};
    use crate::v4::Root4Data;

    const HOUR: i64 = 3_600;
    const DAY: i64 = 24 * HOUR;
    const T0: i64 = 1_000 * DAY;
    const MM: u16 = 600;
    const RISEN: u16 = MM + 100;

    fn code(result: anchor_lang::Result<()>) -> Option<u32> {
        match result {
            Ok(()) => None,
            Err(anchor_lang::error::Error::AnchorError(error)) => Some(error.error_code_number),
            Err(other) => panic!("not a program error: {other:?}"),
        }
    }

    fn refused(error: OrderbookError) -> Option<u32> {
        Some(6000 + error as u32)
    }

    /// A perp market's limits, with maintenance at `mm_bps`.
    fn limits(mm_bps: u16) -> MarketLimits {
        MarketLimits {
            min_size: 1,
            min_notional: 1_000_000,
            band_bps: 400,
            im_bps: 1_500,
            mm_bps,
            taker_fee_bps: 5,
            liq_penalty_bps: 200,
            funding_cap_bps: 50,
            max_move_bps: 250,
            max_open_orders: 32,
            max_price_age: 10,
            funding_interval: 60,
            min_publish_gap: 1,
            open_interest_cap: 10_000_000,
            liq_buffer_bps: 100,
            liq_insurance_share_bps: 5_000,
            fee_insurance_share_bps: 5_000,
            settle_window: 900,
            position_cap: 2_000_000,
        }
    }

    fn leak(info: AccountInfo<'static>) -> &'static AccountInfo<'static> {
        Box::leak(Box::new(info))
    }

    fn unchecked(info: &AccountInfo<'static>) -> UncheckedAccount<'static> {
        UncheckedAccount::try_from(leak(info.clone()))
    }

    /// Perp market 0 on the next layout, reduce-only with maintenance at `MM`, with an
    /// extension the root record lists while `listed`, on an exchange that is not paused.
    struct Market {
        exchange: Exchange,
        root4: AccountInfo<'static>,
        market: AccountInfo<'static>,
        price: AccountInfo<'static>,
        ext: AccountInfo<'static>,
    }

    impl Market {
        fn new(listed: bool) -> Market {
            let root4 = global::<Root4Data>();
            load_mut::<Root4Data>(&root4, Scope::Global)
                .unwrap()
                .market_ext_mask = u64::from(listed);
            let market = market_stamped::<MarketData>(0, MarketData::LEN);
            {
                let mut params = MarketParams {
                    tick: 100,
                    base_lot: 1_000_000,
                    kind: KIND_PERP,
                    status: STATUS_REDUCE_ONLY,
                    ..MarketParams::zeroed()
                };
                limits(MM).apply_to(&mut params).unwrap();
                load_mut::<MarketData>(&market, Scope::Market(0))
                    .unwrap()
                    .params = params;
            }
            Market {
                exchange: Exchange {
                    layout: LAYOUT_V4,
                    ..live_exchange(Pubkey::new_unique())
                },
                root4,
                market,
                price: market_stamped::<PriceData>(0, PriceData::LEN),
                ext: market_stamped::<MarketExtData>(0, MarketExtData::LEN),
            }
        }

        fn accounts(&self) -> AdministerMarketV4<'static> {
            AdministerMarketV4 {
                admin: Signer::try_from(leak(signer(self.exchange.admin))).unwrap(),
                exchange: Account::try_from(leak(exchange_account(self.exchange.clone()))).unwrap(),
                market: unchecked(&self.market),
                book: unchecked(&at(Pubkey::new_unique())),
                price_feed: unchecked(&self.price),
                risk_page: unchecked(&at(Pubkey::new_unique())),
                root4: unchecked(&self.root4),
                market_ext: unchecked(&self.ext),
            }
        }

        fn update(&self, limits: MarketLimits, now: i64) -> anchor_lang::Result<()> {
            update_market(&self.accounts(), &[], 0, limits, now)
        }

        /// `update_market_v4` at `now` naming maintenance `mm_bps` and the other limits as
        /// the market was made with.
        fn margin(&self, mm_bps: u16, now: i64) -> Option<u32> {
            code(self.update(limits(mm_bps), now))
        }

        fn params(&self) -> MarketParams {
            load::<MarketData>(&self.market, Scope::Market(0))
                .unwrap()
                .params
        }

        fn mm(&self) -> u16 {
            self.params().mm_bps
        }

        /// The maintenance announced and when, `(0, 0)` for none.
        fn announced(&self) -> (u16, i64) {
            let ext = load::<MarketExtData>(&self.ext, Scope::Market(0)).unwrap();
            (ext.margin_rise_bps, ext.margin_rise_at)
        }

        /// The market's status set to `status` at `now`, recorded in the extension as
        /// `restrict_market_v4` and `resume_market_v4` record it.
        fn status_at(&self, status: u8, now: i64) {
            let before = {
                let mut market = load_mut::<MarketData>(&self.market, Scope::Market(0)).unwrap();
                core::mem::replace(&mut market.params.status, status)
            };
            record_market_pause(&self.root4, &self.ext, 0, (before, status), now).unwrap();
        }

        fn pause_changed_at(&self) -> i64 {
            load::<MarketExtData>(&self.ext, Scope::Market(0))
                .unwrap()
                .pause_changed_at
        }

        /// A resume and a new restriction: the market may take one more rise.
        fn restricted_again(&self) {
            load_mut::<MarketData>(&self.market, Scope::Market(0))
                .unwrap()
                .params
                .margin_risen = 0;
        }
    }

    #[test]
    fn the_extension_keeps_its_offsets_and_its_size_and_the_announcement_takes_reserved_bytes() {
        let at = |offset: usize| HEADER_LEN + offset;
        assert_eq!(
            [
                at(offset_of!(MarketExtData, asset_class)),
                at(offset_of!(MarketExtData, base_micro_bp)),
                at(offset_of!(MarketExtData, skew_max_micro_bp)),
                at(offset_of!(MarketExtData, mult_ppm)),
                at(offset_of!(MarketExtData, scale_atoms)),
                at(offset_of!(MarketExtData, funding_index)),
                at(offset_of!(MarketExtData, clock)),
                at(offset_of!(MarketExtData, wind_down)),
                at(offset_of!(MarketExtData, margin_rise_at)),
                at(offset_of!(MarketExtData, pause_changed_at)),
                at(offset_of!(MarketExtData, margin_rise_bps)),
                at(offset_of!(MarketExtData, reserved)),
            ],
            [16, 20, 24, 28, 32, 40, 48, 120, 136, 144, 152, 154]
        );
        assert_eq!(MarketExtData::LEN, 256);
        let unannounced = MarketExtData::zeroed();
        assert_eq!(
            (
                unannounced.margin_rise_bps,
                unannounced.margin_rise_at,
                unannounced.pause_changed_at
            ),
            (0, 0, 0),
            "an extension written before reads no announcement and no pause"
        );
    }

    #[test]
    fn a_rise_sent_with_a_pause_in_one_transaction_lands_only_a_full_day_after_the_unpause() {
        let mut market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        market.exchange.set_paused_at(true, T0).unwrap();
        assert_eq!(market.mm(), MM, "announced, not applied");
        assert_eq!(market.announced(), (RISEN, T0));
        assert_eq!(
            market.margin(RISEN, T0 + DAY),
            refused(OrderbookError::MarginRiseWhilePaused)
        );
        market.exchange.set_paused_at(false, T0 + HOUR).unwrap();
        for early in [T0 + HOUR, T0 + DAY, T0 + HOUR + DAY - 1] {
            assert_eq!(
                market.margin(RISEN, early),
                refused(OrderbookError::MarginRiseNotDue),
                "{early}"
            );
        }
        assert_eq!(market.mm(), MM);
        assert_eq!(market.announced(), (RISEN, T0), "a refusal keeps it");
        assert_eq!(market.margin(RISEN, T0 + HOUR + DAY), None);
        assert_eq!(market.mm(), RISEN);
        assert_eq!(market.announced(), (0, 0), "applied and cleared");
    }

    #[test]
    fn a_pause_inside_the_day_holds_the_rise_until_a_full_day_after_it_ends() {
        let mut market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        market.exchange.set_paused_at(true, T0 + HOUR).unwrap();
        market.exchange.set_paused_at(false, T0 + 2 * HOUR).unwrap();
        assert_eq!(
            market.margin(RISEN, T0 + DAY),
            refused(OrderbookError::MarginRiseNotDue),
            "a day since the announcement, with a pause in it"
        );
        assert_eq!(market.margin(RISEN, T0 + 2 * HOUR + DAY), None);
        assert_eq!(market.mm(), RISEN);

        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        market.status_at(STATUS_PAUSED, T0 + HOUR);
        assert_eq!(
            market.margin(RISEN, T0 + DAY),
            refused(OrderbookError::MarketPaused),
            "the market paused"
        );
        market.status_at(STATUS_REDUCE_ONLY, T0 + 2 * HOUR);
        assert_eq!(
            market.margin(RISEN, T0 + DAY),
            refused(OrderbookError::MarginRiseNotDue),
            "the market's pause inside the day"
        );
        assert_eq!(market.margin(RISEN, T0 + 2 * HOUR + DAY), None);
        assert_eq!(market.mm(), RISEN);
    }

    #[test]
    fn a_clean_day_after_the_announcement_lands_the_rise_with_its_limits_and_clears_it() {
        let market = Market::new(true);
        let wider = MarketLimits {
            open_interest_cap: 12_000_000,
            ..limits(RISEN)
        };
        assert_eq!(code(market.update(wider, T0)), None);
        assert_eq!(
            (market.mm(), market.params().open_interest_cap),
            (MM, 10_000_000),
            "an announcement applies nothing of its call"
        );
        assert_eq!(
            code(market.update(wider, T0 + DAY - 1)),
            refused(OrderbookError::MarginRiseNotDue)
        );
        assert_eq!(code(market.update(wider, T0 + DAY)), None);
        assert_eq!(
            (market.mm(), market.params().open_interest_cap),
            (RISEN, 12_000_000)
        );
        assert_eq!(market.announced(), (0, 0));
        assert_eq!(market.margin(RISEN, T0 + DAY), None, "no change, no rise");

        assert_eq!(market.margin(MM, T0 + DAY), None);
        assert_eq!(
            market.margin(RISEN, T0 + DAY),
            refused(OrderbookError::LeverageChangeUnsafe),
            "a restriction takes one rise, announced or not"
        );
        market.restricted_again();
        assert_eq!(market.margin(RISEN, T0 + 2 * DAY), None);
        assert_eq!(
            (market.mm(), market.announced()),
            (MM, (RISEN, T0 + 2 * DAY)),
            "a figure once applied is announced again"
        );
    }

    #[test]
    fn a_call_that_raises_no_maintenance_lands_at_once_and_takes_back_the_announcement() {
        let wider = MarketLimits {
            open_interest_cap: 12_000_000,
            ..limits(MM)
        };
        for (call, what) in [
            (limits(MM - 50), "a fall"),
            (limits(MM), "maintenance as it stands"),
            (
                MarketLimits {
                    im_bps: 1_600,
                    ..limits(MM)
                },
                "a change of initial margin alone",
            ),
            (wider, "a change of another limit alone"),
        ] {
            let market = Market::new(true);
            assert_eq!(market.margin(RISEN, T0), None);
            assert_eq!(code(market.update(call, T0 + 1)), None, "{what}");
            let params = market.params();
            assert_eq!(
                (params.im_bps, params.mm_bps, params.open_interest_cap),
                (call.im_bps, call.mm_bps, call.open_interest_cap),
                "{what} lands at once"
            );
            assert_eq!(market.announced(), (0, 0), "{what} takes it back");
        }

        let mut market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        market.exchange.set_paused_at(true, T0 + 1).unwrap();
        assert_eq!(market.margin(MM - 50, T0 + 2), None);
        assert_eq!(
            (market.mm(), market.announced()),
            (MM - 50, (0, 0)),
            "while the exchange is paused"
        );

        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        market.status_at(STATUS_ACTIVE, T0 + 1);
        assert_eq!(code(market.update(wider, T0 + 2)), None);
        assert_eq!(
            (market.params().open_interest_cap, market.announced()),
            (12_000_000, (0, 0)),
            "on an active market"
        );
    }

    #[test]
    fn a_figure_sent_again_after_its_announcement_was_taken_back_needs_a_fresh_day() {
        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        assert_eq!(market.margin(MM, T0 + HOUR), None, "taken back");
        market.status_at(STATUS_ACTIVE, T0 + 2 * HOUR);
        let later = T0 + 90 * DAY;
        market.status_at(STATUS_REDUCE_ONLY, later);
        assert_eq!(market.margin(RISEN, later), None);
        assert_eq!(
            (market.mm(), market.announced()),
            (MM, (RISEN, later)),
            "announced again, not applied"
        );
        assert_eq!(
            market.margin(RISEN, later + DAY - 1),
            refused(OrderbookError::MarginRiseNotDue)
        );
        assert_eq!(market.margin(RISEN, later + DAY), None);
        assert_eq!((market.mm(), market.announced()), (RISEN, (0, 0)));
    }

    #[test]
    fn a_refused_call_that_raises_no_maintenance_keeps_the_announcement() {
        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        assert_eq!(
            market.margin(0, T0 + 1),
            refused(OrderbookError::InvalidMarketParams),
            "maintenance 0"
        );
        market.status_at(STATUS_ACTIVE, T0 + 2);
        assert_eq!(
            market.margin(MM - 50, T0 + 3),
            refused(OrderbookError::LeverageChangeUnsafe),
            "a fall on an active market"
        );
        assert_eq!((market.mm(), market.announced()), (MM, (RISEN, T0)));
    }

    #[test]
    fn a_new_announcement_replaces_the_one_before_with_its_own_time() {
        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        assert_eq!(market.margin(MM + 50, T0 + HOUR), None);
        assert_eq!(
            (market.mm(), market.announced()),
            (MM, (MM + 50, T0 + HOUR))
        );
        assert_eq!(
            market.margin(MM + 50, T0 + DAY),
            refused(OrderbookError::MarginRiseNotDue)
        );
        assert_eq!(market.margin(RISEN, T0 + DAY), None, "announced again");
        assert_eq!((market.mm(), market.announced()), (MM, (RISEN, T0 + DAY)));
        assert_eq!(market.margin(RISEN, T0 + 2 * DAY), None);
        assert_eq!((market.mm(), market.announced()), (RISEN, (0, 0)));
    }

    #[test]
    fn an_announcement_is_refused_where_the_rise_would_be_and_records_nothing() {
        let mut market = Market::new(true);
        assert_eq!(
            market.margin(RISEN + 1, T0),
            refused(OrderbookError::LeverageChangeUnsafe),
            "more than 100 bps"
        );
        let more_leverage = MarketLimits {
            im_bps: 1_400,
            ..limits(RISEN)
        };
        assert_eq!(
            code(market.update(more_leverage, T0)),
            refused(OrderbookError::LeverageChangeUnsafe),
            "with a fall of initial margin"
        );
        market.status_at(STATUS_ACTIVE, T0);
        assert_eq!(
            market.margin(RISEN, T0),
            refused(OrderbookError::LeverageChangeUnsafe),
            "an active market"
        );
        market.status_at(STATUS_PAUSED, T0);
        assert_eq!(
            market.margin(RISEN, T0),
            refused(OrderbookError::MarketPaused)
        );
        market.status_at(STATUS_REDUCE_ONLY, T0);
        market.exchange.set_paused_at(true, T0).unwrap();
        assert_eq!(
            market.margin(RISEN, T0),
            refused(OrderbookError::MarginRiseWhilePaused)
        );
        assert_eq!((market.mm(), market.announced()), (MM, (0, 0)));
    }

    #[test]
    fn a_market_records_when_its_status_enters_or_leaves_paused_and_no_other_change() {
        let market = Market::new(true);
        market.status_at(STATUS_ACTIVE, T0);
        market.status_at(STATUS_REDUCE_ONLY, T0 + 1);
        assert_eq!(market.pause_changed_at(), 0);
        market.status_at(STATUS_PAUSED, T0 + 2);
        market.status_at(STATUS_PAUSED, T0 + 3);
        assert_eq!(market.pause_changed_at(), T0 + 2, "entered");
        market.status_at(STATUS_ACTIVE, T0 + 4);
        assert_eq!(market.pause_changed_at(), T0 + 4, "left");
        market.status_at(STATUS_PAUSED, T0 + 5);
        market.status_at(STATUS_REDUCE_ONLY, T0 + 6);
        assert_eq!(market.pause_changed_at(), T0 + 6);

        let unlisted = Market::new(false);
        unlisted.status_at(STATUS_PAUSED, T0);
        assert_eq!(unlisted.pause_changed_at(), 0, "no extension is written");
    }

    /// The two calls that move a market into or out of PAUSED on the next layout record
    /// the time after the change; the wind-down pauses for good and takes no rise after.
    #[test]
    fn the_restriction_and_the_resume_record_a_pause_change() {
        let markets = include_str!("v4_markets.rs");
        for (handler, change) in [
            ("pub fn restrict_market_v4(", "restrict(&accounts.market"),
            ("pub fn resume_market_v4(", "resume(&mut market"),
        ] {
            let start = markets.find(handler).unwrap();
            let rest = &markets[start..];
            let body = &rest[..rest.find("\n}\n").unwrap()];
            let changed = body.find(change).unwrap_or_else(|| panic!("{handler}"));
            let recorded = body
                .find("record_market_pause(")
                .unwrap_or_else(|| panic!("{handler} records no pause change"));
            assert!(changed < recorded, "{handler}");
        }
    }

    #[test]
    fn a_listed_market_refuses_an_update_that_names_its_extension_read_only() {
        let market = Market::new(true);
        assert_eq!(market.margin(RISEN, T0), None);
        let mut read_only = market.ext.clone();
        read_only.is_writable = false;
        let accounts = AdministerMarketV4 {
            market_ext: unchecked(&read_only),
            ..market.accounts()
        };
        for (mm_bps, what) in [(RISEN, "the application"), (MM, "a take-back")] {
            assert_eq!(
                code(update_market(&accounts, &[], 0, limits(mm_bps), T0 + DAY)),
                refused(OrderbookError::MarketExtMissing),
                "{what}"
            );
        }
        assert_eq!((market.mm(), market.announced()), (MM, (RISEN, T0)));
    }

    #[test]
    fn a_market_with_no_extension_takes_no_rise_and_any_fall() {
        let market = Market::new(false);
        assert_eq!(
            market.margin(RISEN, T0),
            refused(OrderbookError::MarginRiseNeedsExt)
        );
        assert_eq!(market.mm(), MM);
        assert_eq!(market.margin(MM - 50, T0), None);
        assert_eq!(market.mm(), MM - 50);
    }

    #[test]
    fn maintenance_never_rises_while_the_exchange_is_paused() {
        let refused = Some(6000 + OrderbookError::MarginRiseWhilePaused as u32);
        assert_eq!(code(require_rise_admitted(true, 500, 600)), refused);
        assert_eq!(code(require_rise_admitted(true, 500, 501)), refused);
        assert_eq!(code(require_rise_admitted(false, 500, 600)), None);
        assert_eq!(
            code(require_rise_admitted(true, 600, 500)),
            None,
            "a fall makes no seat liquidatable"
        );
        assert_eq!(
            code(require_rise_admitted(true, 500, 500)),
            None,
            "no change of maintenance"
        );
    }
}
