//! The funding clock of a market with an extension: every call that changes a position,
//! the mark or a setting the clock reads settles it first, with the extension checked.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{start_clock, FundingClock, MarketParams, PauseRecord, Price};

use crate::errors::OrderbookError;
use crate::growth_tests::{account, at, live_exchange};
use crate::instructions::v4_funding::{
    check_ext_settings, move_house, named_ext, settle_market, MarketExtData, MarketExtSettings,
};
use crate::loader::{load, load_mut, Scope};
use crate::market::MarketAccounts;
use crate::state::{BookData, Exchange, MarketData, PriceData, RollupAccount, LAYOUT_V4};
use crate::trigger_tests::{global, market_stamped, perp_params};
use crate::v4::{clocks_saw_pause, Root4Data, NEW_FUNDING};

const HOUR: i64 = 3_600;
const START: i64 = 1_000 * HOUR;
const MARK: u64 = 1_000_000_000;

/// One hour at the cap, 50 basis points per eight hours, with no imbalance part.
fn at_the_cap() -> MarketExtSettings {
    MarketExtSettings {
        asset_class: 0,
        base_micro_bp: 50_000_000,
        skew_max_micro_bp: 0,
        scale_atoms: 10_000_000_000,
        mult_ppm: 1_000_000,
    }
}

fn params() -> MarketParams {
    MarketParams {
        funding_cap_bps: 50,
        taker_fee_bps: 5,
        max_price_age: 10 * HOUR,
        ..perp_params(0)
    }
}

/// Market 0 listed with an extension in the root record while `listed`, with the new
/// rule on, its mark fresh for ten hours from just before `START + HOUR`, and the
/// extension's clock started at `START`.
struct Market {
    root4: AccountInfo<'static>,
    market: AccountInfo<'static>,
    book: AccountInfo<'static>,
    price: AccountInfo<'static>,
    ext: AccountInfo<'static>,
    exchange: Exchange,
}

impl Market {
    fn new(listed: bool) -> Market {
        let root4 = global::<Root4Data>();
        {
            let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
            root.gates = NEW_FUNDING;
            root.market_ext_mask = u64::from(listed);
        }
        let market = market_stamped::<MarketData>(0, MarketData::LEN);
        load_mut::<MarketData>(&market, Scope::Market(0))
            .unwrap()
            .params = params();
        let price = market_stamped::<PriceData>(0, PriceData::LEN);
        load_mut::<PriceData>(&price, Scope::Market(0))
            .unwrap()
            .price = Price {
            price: MARK,
            publish_time: START + HOUR - 10,
            accepted_at: START + HOUR - 10,
        };
        let ext = market_stamped::<MarketExtData>(0, MarketExtData::LEN);
        {
            let settings = at_the_cap();
            let mut clock = FundingClock::zeroed();
            start_clock(&mut clock, HOUR, START).unwrap();
            *load_mut::<MarketExtData>(&ext, Scope::Market(0)).unwrap() = MarketExtData {
                asset_class: settings.asset_class,
                base_micro_bp: settings.base_micro_bp,
                skew_max_micro_bp: settings.skew_max_micro_bp,
                scale_atoms: settings.scale_atoms,
                mult_ppm: settings.mult_ppm,
                clock,
                ..MarketExtData::zeroed()
            };
        }
        Market {
            root4,
            market,
            book: market_stamped::<BookData>(0, BookData::LEN),
            price,
            ext,
            exchange: live_exchange(Pubkey::new_unique()),
        }
    }

    /// `settle_market` at `now`, naming `ext` in the extension's place and `book` as the
    /// book.
    fn settle_with(&self, ext: &AccountInfo, book: &AccountInfo, now: i64) -> Result<()> {
        let mut loaded = MarketAccounts::load(&self.market, &self.book, &self.price, 0)?;
        settle_market(&self.root4, ext, &self.exchange, book, 0, &mut loaded, now)
    }

    fn settle(&self, now: i64) -> Result<()> {
        self.settle_with(&self.ext, &self.book, now)
    }

    fn index(&self) -> i64 {
        load::<BookData>(&self.book, Scope::Market(0))
            .unwrap()
            .book
            .header
            .funding_index
    }

    fn ext(&self) -> MarketExtData {
        *load::<MarketExtData>(&self.ext, Scope::Market(0)).unwrap()
    }
}

fn read_only(info: &AccountInfo<'static>) -> AccountInfo<'static> {
    let mut copy = info.clone();
    copy.is_writable = false;
    copy
}

#[test]
fn a_listed_market_is_settled_before_the_call_and_publishes_its_index_on_the_extension() {
    let market = Market::new(true);
    market.settle(START + HOUR).unwrap();
    let index = market.index();
    assert_ne!(index, 0, "the hour that ended at the cap is written");
    assert_eq!(market.ext().funding_index, index);
    assert_eq!(market.ext().clock.stepped_at, START + HOUR);
    market.settle(START + HOUR).unwrap();
    assert_eq!(
        market.index(),
        index,
        "a second settle at once changes nothing"
    );
}

#[test]
fn a_market_with_no_extension_is_left_as_it_was_whatever_the_call_names() {
    let market = Market::new(false);
    let elsewhere = at(Pubkey::new_unique());
    market
        .settle_with(&elsewhere, &read_only(&market.book), START + HOUR)
        .unwrap();
    assert_eq!(market.index(), 0);
    assert_eq!(market.ext().clock.stepped_at, START, "never read");
}

#[test]
fn a_listed_market_refuses_a_call_that_names_its_extension_read_only_or_not_at_all() {
    let market = Market::new(true);
    let missing = refusal(market.settle_with(&read_only(&market.ext), &market.book, START + HOUR));
    assert_eq!(missing, error!(OrderbookError::MarketExtMissing));
    let forged = account(
        *market.ext.key,
        Pubkey::new_unique(),
        MarketExtData::LEN,
        false,
        true,
    );
    assert!(market
        .settle_with(&forged, &market.book, START + HOUR)
        .is_err());
    let other = market_stamped::<MarketExtData>(1, MarketExtData::LEN);
    assert!(
        market
            .settle_with(&other, &market.book, START + HOUR)
            .is_err(),
        "another market's extension"
    );
    assert_eq!(market.index(), 0);
}

#[test]
fn a_price_sync_names_a_listed_markets_extension_writable_and_an_unlisted_market_none() {
    let market = Market::new(true);
    let root = *load::<Root4Data>(&market.root4, Scope::Global).unwrap();
    for named in [None, Some(&read_only(&market.ext))] {
        assert_eq!(
            named_ext(&root, named, 0).map(|ext| ext.is_some()),
            Err(error!(OrderbookError::MarketExtMissing))
        );
    }
    assert_eq!(
        named_ext(&root, Some(&market.ext), 0).map(|ext| ext.is_some()),
        Ok(true)
    );
    assert_eq!(
        named_ext(&root, None, 1).map(|ext| ext.is_some()),
        Ok(false)
    );
}

#[test]
fn a_listed_market_refuses_a_call_whose_book_is_read_only() {
    let market = Market::new(true);
    let refused = refusal(market.settle_with(&market.ext, &read_only(&market.book), START + HOUR));
    assert_eq!(
        refused,
        error!(anchor_lang::error::ErrorCode::ConstraintMut)
    );
}

#[test]
fn an_exchange_pause_a_settle_lands_in_is_charged_nothing() {
    let mut market = Market::new(true);
    market.exchange.paused = true;
    market.settle(START + HOUR).unwrap();
    assert_eq!(market.index(), 0);
    assert_eq!(market.ext().clock.exchange_paused, 1);
    market.exchange.paused = false;
    market.settle(START + 2 * HOUR).unwrap();
    assert_eq!(
        market.index(),
        0,
        "the span the pause reached into is not counted"
    );
}

#[test]
fn an_exchange_pause_no_settle_lands_in_is_charged_nothing_on_the_next_layout() {
    let mut market = Market::new(true);
    market.exchange.layout = LAYOUT_V4;
    market.exchange.set_paused_at(true, START + 600).unwrap();
    market.exchange.set_paused_at(true, START + 700).unwrap();
    market
        .exchange
        .set_paused_at(false, START + HOUR - 600)
        .unwrap();
    assert_eq!(
        market.exchange.pause_record(),
        PauseRecord {
            changes: 2,
            last_change: START + HOUR - 600,
            previous_change: START + 600,
        },
        "a call that does not change the flag records nothing"
    );
    market.settle(START + HOUR - 1).unwrap();
    let clock = market.ext().clock;
    assert_eq!(
        clock.open_seconds, 1_199,
        "the 600 s before the pause and the 599 s after the unpause"
    );
    assert_eq!((clock.pauses_seen, clock.exchange_paused), (2, 0));
}

#[test]
fn the_next_layout_resumes_only_once_every_running_clock_has_settled_since_the_pause() {
    let mut market = Market::new(true);
    market.exchange.layout = LAYOUT_V4;
    market.exchange.set_paused_at(true, START + 600).unwrap();
    let named = [market.root4.clone(), read_only(&market.ext)];
    assert_eq!(
        refusal(clocks_saw_pause(&market.exchange, &named)),
        error!(OrderbookError::PauseNotSettled),
        "no call settled the clock in the pause"
    );
    assert_eq!(
        refusal(clocks_saw_pause(&market.exchange, &named[..1])),
        error!(OrderbookError::MarketExtMissing),
        "a listed market's extension left out"
    );
    let other = market_stamped::<MarketExtData>(1, MarketExtData::LEN);
    assert!(
        clocks_saw_pause(&market.exchange, &[market.root4.clone(), other]).is_err(),
        "another market's extension"
    );
    assert!(
        clocks_saw_pause(&market.exchange, &[]).is_err(),
        "no root record"
    );
    market.settle(START + 601).unwrap();
    clocks_saw_pause(&market.exchange, &named).unwrap();
    let mut unlisted = Market::new(false);
    unlisted.exchange.layout = LAYOUT_V4;
    unlisted.exchange.set_paused_at(true, START + 600).unwrap();
    clocks_saw_pause(&unlisted.exchange, &[unlisted.root4.clone()]).unwrap();
}

#[test]
fn the_current_layout_records_no_pause_change() {
    let mut exchange = live_exchange(Pubkey::new_unique());
    exchange.set_paused_at(true, START).unwrap();
    exchange.set_paused_at(false, START + HOUR).unwrap();
    assert!(!exchange.paused);
    assert_eq!(exchange.pause_record(), PauseRecord::default());
}

#[test]
fn the_house_moves_from_the_settle_on_and_a_market_with_no_extension_keeps_nothing() {
    let market = Market::new(true);
    let mut loaded = MarketAccounts::load(&market.market, &market.book, &market.price, 0).unwrap();
    settle_market(
        &market.root4,
        &market.ext,
        &market.exchange,
        &market.book,
        0,
        &mut loaded,
        START + 10,
    )
    .unwrap();
    move_house(
        &market.root4,
        &market.ext,
        &market.exchange,
        0,
        &mut loaded,
        START + 10,
        -7,
    )
    .unwrap();
    drop(loaded);
    let ext = market.ext();
    assert_eq!(
        (ext.clock.house_net_lots, ext.clock.touch),
        (-7, START + 10)
    );
    assert_eq!(
        ext.clock.open_seconds, 10,
        "the ten seconds before the fill"
    );
    let unlisted = Market::new(false);
    let mut loaded =
        MarketAccounts::load(&unlisted.market, &unlisted.book, &unlisted.price, 0).unwrap();
    move_house(
        &unlisted.root4,
        &unlisted.ext,
        &unlisted.exchange,
        0,
        &mut loaded,
        START + 10,
        -7,
    )
    .unwrap();
    drop(loaded);
    assert_eq!(unlisted.ext().clock.house_net_lots, 0);
}

#[test]
fn an_extensions_settings_stay_within_the_markets_cap() {
    assert_eq!(check_ext_settings(&at_the_cap(), &params()), Ok(()));
    let above = MarketExtSettings {
        base_micro_bp: 50_000_001,
        ..at_the_cap()
    };
    assert_eq!(
        check_ext_settings(&above, &params()),
        Err(error!(OrderbookError::FundingSettingsInvalid))
    );
    let multiplied = MarketExtSettings {
        mult_ppm: 1_000_001,
        ..at_the_cap()
    };
    assert_eq!(
        check_ext_settings(&multiplied, &params()),
        Err(error!(OrderbookError::FundingSettingsInvalid))
    );
}

fn refusal(result: Result<()>) -> Error {
    match result {
        Ok(()) => panic!("expected a refusal"),
        Err(error) => error,
    }
}

/// The body of the function `name` in `source`, up to the next item.
fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(name)
        .unwrap_or_else(|| panic!("{name} is missing"));
    let rest = &source[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

/// `first` comes before `then` in the body of `name` in `source`.
fn settles_before(source: &str, name: &str, first: &str, then: &str) {
    let body = body_of(source, name);
    let settled = body
        .find(first)
        .unwrap_or_else(|| panic!("{name} never calls {first}"));
    let written = body
        .find(then)
        .unwrap_or_else(|| panic!("{name} never calls {then}"));
    assert!(settled < written, "{name} calls {then} before {first}");
}

#[test]
fn every_call_that_changes_a_position_the_mark_or_a_clock_setting_settles_the_clock_first() {
    let trading = include_str!("instructions/v4_trading.rs");
    settles_before(
        trading,
        "pub fn place_order_v4(",
        "settle_market(",
        "risk.set(",
    );
    settles_before(trading, "pub fn place_order_v4(", "matched(", "move_house(");
    let vault = include_str!("instructions/v4_vault.rs");
    settles_before(
        vault,
        "pub fn vault_place_v4(",
        "settle_market(",
        "risk.set(",
    );
    settles_before(
        vault,
        "pub fn vault_place_v4(",
        "place_for_vault(",
        "move_house(",
    );
    let shared = include_str!("instructions/v4_shared.rs");
    settles_before(
        shared,
        "pub fn place_shared_order_v4(",
        "settle_market(",
        "risk.set(",
    );
    let liquidation = include_str!("instructions/v4_liquidation.rs");
    settles_before(
        liquidation,
        "fn liquidated_v4(",
        "settle_market(",
        "liquidation_table(",
    );
    assert!(
        body_of(liquidation, "fn liquidation_table(").contains("risk.set(market_id, traded)"),
        "liquidation_table sets the liquidated market's row from what its caller settled"
    );
    let triggers = include_str!("instructions/v4_triggers.rs");
    let fire = "pub fn fire_triggers_v4(";
    settles_before(triggers, fire, "settle_market(", "exit_call_accounts(");
    settles_before(triggers, fire, "session_trading(", "fired_exits(");
    let prices = include_str!("instructions/v4_prices.rs");
    settles_before(
        prices,
        "pub fn sync_price_v4(",
        "settle_ext(",
        "sync_observed(",
    );
    settles_before(
        prices,
        "pub fn set_price_source_v4(",
        "settle_named(",
        "rebind_to_feed(",
    );
    settles_before(prices, "pub fn reset_price_v4(", "settle_named(", "reset(");
    let markets = include_str!("instructions/v4_markets.rs");
    settles_before(
        markets,
        "pub fn publish_price_v4(",
        "settle_named(",
        "engine_publish(",
    );
    settles_before(
        markets,
        "pub fn restrict_market_v4(",
        "settle_named(",
        "restrict(",
    );
    settles_before(
        markets,
        "pub fn resume_market_v4(",
        "settle_named(",
        "resume(",
    );
    let settings = include_str!("instructions/v4_settings.rs");
    settles_before(
        settings,
        "pub fn update_market_v4(",
        "settle_named(",
        "update_market(",
    );
    assert!(body_of(settings, "pub(crate) fn update_market(").contains("change_leverage("));
    let funding = include_str!("instructions/v4_funding.rs");
    settles_before(
        funding,
        "pub(crate) fn update_market_ext(",
        "settle_ext(",
        "check_settings_change(",
    );
}

/// Every call of the next layout whose engine work can move a base, the matching and the
/// liquidation, reads the house seat's base before it and after it and moves the clock by
/// the difference, so `house_net_lots` stays the house seat's position whatever order,
/// fire or liquidation moved it.
#[test]
fn every_call_that_can_move_a_position_counts_the_house_seat_around_its_engine_work() {
    for (source, name, work) in [
        (
            include_str!("instructions/v4_trading.rs"),
            "pub fn place_order_v4(",
            "matched(",
        ),
        (
            include_str!("instructions/v4_vault.rs"),
            "pub fn vault_place_v4(",
            "place_for_vault(",
        ),
        (
            include_str!("instructions/v4_shared.rs"),
            "pub fn place_shared_order_v4(",
            "engine_api::place_shared_order(",
        ),
        (
            include_str!("instructions/v4_liquidation.rs"),
            "fn liquidated_v4(",
            "liquidate(&mut liquidation)",
        ),
        (
            include_str!("instructions/v4_triggers.rs"),
            "pub fn fire_triggers_v4(",
            "fired_exits(",
        ),
    ] {
        settles_before(source, name, "settle_market(", "HouseCount::before(");
        settles_before(source, name, "HouseCount::before(", work);
        settles_before(source, name, work, "house.moved(");
        settles_before(source, name, "house.moved(", "move_house(");
    }
    let shared = include_str!("instructions/v4_shared.rs");
    for name in ["pub fn enable_shared_budget_v4(", "pub fn close_budget_v4("] {
        assert!(body_of(shared, name).contains("root.set_house("), "{name}");
    }
    let funding = include_str!("instructions/v4_funding.rs");
    settles_before(
        funding,
        "pub fn attach_market_ext_v4(",
        "clock.house_net_lots = ",
        "create_account::<MarketExtData>(",
    );
}

#[test]
fn every_account_list_that_settles_the_clock_names_the_extension_and_the_root_record() {
    for (source, name) in [
        (
            include_str!("instructions/v4_trading.rs"),
            "pub struct PlaceOrderV4<",
        ),
        (
            include_str!("instructions/v4_triggers.rs"),
            "pub struct FireTriggersV4<",
        ),
        (
            include_str!("instructions/v4_shared.rs"),
            "pub struct PlaceSharedOrderV4<",
        ),
        (
            include_str!("instructions/v4_prices.rs"),
            "pub struct SetPriceSourceV4<",
        ),
        (
            include_str!("instructions/v4_prices.rs"),
            "pub struct ResetPriceV4<",
        ),
        (
            include_str!("instructions/v4_markets.rs"),
            "pub struct PublishPriceV4<",
        ),
        (
            include_str!("instructions/v4_markets.rs"),
            "pub struct AdministerMarketV4<",
        ),
        (
            include_str!("instructions/v4_markets.rs"),
            "pub struct ResumeMarketV4<",
        ),
    ] {
        let accounts = body_of(source, name);
        assert!(
            accounts.contains("pub market_ext: UncheckedAccount"),
            "{name}"
        );
        assert!(accounts.contains("pub root4: UncheckedAccount"), "{name}");
    }
}
