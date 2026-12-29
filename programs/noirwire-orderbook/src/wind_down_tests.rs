//! The dead-feed wind-down in the program: the start and the settlements refuse in their
//! order and change nothing when they do, a start then settlements move cross and
//! isolated seats by exactly their position's value at the price, a range is the single
//! calls in order with one group room shared by them, every call that would move a
//! wound-down market refuses it, and with bit 14 clear nothing runs. The cores that take
//! the clock as an argument run on in-memory accounts; the calls refused before the clock
//! is read run through `entry`.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    deposit as engine_deposit, init_risk_page, move_isolated, place_order_under, risk_row,
    set_margin_mode, start_clock, take_seat, wait_bits_of, Asset, BookHeader, Fills, FundingClock,
    GroupWaits, Journal, JournalEntry, MinimumNotional, NewOrder, OrderType, Pool, Price, RiskRow,
    Side, Trader, Trading, WindDown, GROUPS, MAX_FILLS, ORACLE_DISLOCATED, ORACLE_HEALTHY,
    ORACLE_SETTLING, PLACE_JOURNAL_EXTRA_ENTRIES, SESSION_CLOSED, SESSION_OPEN, STATUS_PAUSED,
};

use crate::errors::OrderbookError;
use crate::growth_tests::{
    account, bytes_of, exchange_account, ledger_of, live_exchange, refused_with, run, signer, write,
};
use crate::instructions::price_source::rebind_to_feed;
use crate::instructions::v4_funding::{update_market_ext, MarketExtData, MarketExtSettings};
use crate::instructions::v4_sessions::{set_session, SetSessionV4};
use crate::instructions::v4_wind_down::{
    settle_wound_down, settle_wound_down_range, start_wind_down, SettleWoundDownV4, StartWindDownV4,
};
use crate::instructions::UpdateMarketExtV4;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::magicblock_oracle::{
    feed_account, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, PRICE_UPDATE_DISCRIMINATOR,
};
use crate::market::{env, MarketAccounts};
use crate::pool::{
    pool_page_len, sidecar_len, write_page_number, PoolAccounts, PoolPageData, SidecarData,
    HOME_PAGES_ON, POOL_SEED, SIDECAR_SEED,
};
use crate::risk::RiskTable;
use crate::state::{
    BookData, Exchange, MarketData, PriceData, RollupAccount, HEADER_LEN, LAYOUT_V4, MIN_SEATS,
};
use crate::trigger_tests::{global, market_stamped, perp_params, stamped};
use crate::v4::{
    put_row, refresh_row, with_prerequisites, PageStamp, RiskPageData, Root4Data, Stats4Data,
    GROUP_CAPS, NEW_FUNDING, PROFIT_WAIT, SESSIONS, SIZING, WIND_DOWN,
};
use crate::withdraw_tests::read_only;

const ID: u8 = 0;
/// When the mark was last published, a multiple of the funding interval.
const NOW: i64 = 278 * 3_600;
/// The stock asset class.
const STOCK: u8 = 1;
const DEAD_AFTER: u32 = 3_600;
/// The first second at which a feed last heard from at `NOW` is silent.
const DEAD: i64 = NOW + DEAD_AFTER as i64;
const MARK: u64 = 1_000;
/// Inside the market's 300 bps of `MARK`.
const PRICE: u64 = 1_020;
const LOTS: u64 = 10;
const FUNDS: u64 = 100_000;
const SLOTS: u32 = 64;
const ADMIN: Pubkey = Pubkey::new_from_array([0xAD; 32]);
const ORACLE: Pubkey = Pubkey::new_from_array([0x0C; 32]);

fn leak(info: AccountInfo<'static>) -> &'static AccountInfo<'static> {
    Box::leak(Box::new(info))
}

fn unchecked(info: &AccountInfo<'static>) -> UncheckedAccount<'static> {
    UncheckedAccount::try_from(leak(info.clone()))
}

fn owner(key: u8) -> [u8; 32] {
    [key; 32]
}

/// The oracle account at `key` holding an observation published at `publish_time`.
fn observation(key: Pubkey, publish_time: i64) -> AccountInfo<'static> {
    let info = account(key, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false);
    write(&info, 0, &PRICE_UPDATE_DISCRIMINATOR);
    write(&info, 40, &[1]);
    write(&info, 41, &key.to_bytes());
    write(&info, 73, &100_000_000_000i64.to_le_bytes());
    write(&info, 89, &8i32.to_le_bytes());
    write(&info, 93, &publish_time.to_le_bytes());
    info
}

/// The bound oracle account holding an observation published at `publish_time`.
fn observed(publish_time: i64) -> AccountInfo<'static> {
    observation(ORACLE, publish_time)
}

/// Pool page `page`, ready, of `SLOTS` slots.
fn pool_page(page: u32) -> AccountInfo<'static> {
    let len = pool_page_len(SLOTS).unwrap();
    let info = stamped(PoolPageData::TAG, POOL_SEED, &page.to_le_bytes(), 0, len);
    write_page_number(&info, page).unwrap();
    {
        let mut data = info.try_borrow_mut_data().unwrap();
        let mut pool = Pool::from_bytes(&mut data[HEADER_LEN..]).unwrap();
        pool.grow(SLOTS).unwrap();
        pool.set_limits(u32::MAX, u32::MAX);
    }
    info
}

/// The sidecar, ready for a ledger of `MIN_SEATS` seats.
fn sidecar() -> AccountInfo<'static> {
    let info = stamped(
        SidecarData::TAG,
        SIDECAR_SEED,
        &[],
        0,
        sidecar_len(MIN_SEATS).unwrap(),
    );
    let seats = u32::try_from(MIN_SEATS).unwrap().to_le_bytes();
    write(&info, HEADER_LEN, &seats);
    write(&info, HEADER_LEN + 4, &seats);
    info
}

/// Perp market 0 on the next layout with an extension and its row on risk page 0, its mark
/// `MARK` taken from an observation published at `NOW`, which the oracle account `ORACLE`
/// it is bound to still holds. Bit 14 is set and the dead feed limit is `DEAD_AFTER`. With
/// `pool` the pool is on, and the sidecar and the eight pages follow the risk page.
struct Desk {
    exchange: Exchange,
    root4: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    market: AccountInfo<'static>,
    book: AccountInfo<'static>,
    price: AccountInfo<'static>,
    oracle: AccountInfo<'static>,
    ext: AccountInfo<'static>,
    page: AccountInfo<'static>,
    stats: AccountInfo<'static>,
    pool: Vec<AccountInfo<'static>>,
}

impl Desk {
    fn new(pool: bool) -> Desk {
        let mut exchange = Exchange {
            layout: LAYOUT_V4,
            perp_markets: 1,
            ..live_exchange(ADMIN)
        };
        exchange.quote.ok_until = i64::MAX;
        let root4 = global::<Root4Data>();
        {
            let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
            root.gates = WIND_DOWN;
            root.dead_after = DEAD_AFTER;
            root.created_mask = 1;
            root.perp_mask = 1;
            root.market_ext_mask = 1;
            root.home_pages = if pool { HOME_PAGES_ON } else { 0 };
        }
        let market = market_stamped::<MarketData>(ID, MarketData::LEN);
        {
            let mut data = load_mut::<MarketData>(&market, Scope::Market(ID)).unwrap();
            data.params = perp_params(ID);
            data.capacity = 8;
        }
        let book = market_stamped::<BookData>(ID, BookData::LEN);
        load_mut::<BookData>(&book, Scope::Market(ID))
            .unwrap()
            .book
            .header = BookHeader {
            market_id: ID,
            last_funding_time: NOW,
            ..BookHeader::zeroed()
        };
        let price = market_stamped::<PriceData>(ID, PriceData::LEN);
        {
            let mut feed = load_mut::<PriceData>(&price, Scope::Market(ID)).unwrap();
            feed.price = Price {
                price: MARK,
                publish_time: NOW,
                accepted_at: NOW,
            };
            feed.source.publish_time = NOW;
            feed.binding.account = ORACLE.to_bytes();
            feed.binding.expo = -8;
        }
        let page = market_stamped::<RiskPageData>(0, RiskPageData::LEN);
        init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
        let row = RiskRow::default()
            .mirrored(
                &perp_params(ID),
                &Price {
                    price: MARK,
                    publish_time: NOW,
                    accepted_at: NOW,
                },
                &BookHeader::zeroed(),
            )
            .unwrap();
        put_row(&page, ID, &row, 0, PageStamp::Off).unwrap();
        let pool = if pool {
            core::iter::once(sidecar())
                .chain((1..=8).map(pool_page))
                .collect()
        } else {
            Vec::new()
        };
        Desk {
            exchange,
            root4,
            ledger: ledger_of(MIN_SEATS),
            market,
            book,
            price,
            oracle: observed(NOW),
            ext: market_stamped::<MarketExtData>(ID, MarketExtData::LEN),
            page,
            stats: global::<Stats4Data>(),
            pool,
        }
    }

    fn root(&self, change: impl FnOnce(&mut Root4Data)) {
        change(&mut load_mut::<Root4Data>(&self.root4, Scope::Global).unwrap());
    }

    fn mark(&self, price: u64) {
        self.feed(|feed| feed.price.price = price);
    }

    fn feed(&self, change: impl FnOnce(&mut PriceData)) {
        change(&mut load_mut::<PriceData>(&self.price, Scope::Market(ID)).unwrap());
    }

    /// The admin pauses the market and binds it to oracle feed `feed` at `now`.
    fn rebind(&self, feed: u32, now: i64) {
        let scope = Scope::Market(ID);
        let mut market = load_mut::<MarketData>(&self.market, scope).unwrap();
        market.params.status = STATUS_PAUSED;
        rebind_to_feed(
            &mut market,
            &mut load_mut::<BookData>(&self.book, scope).unwrap(),
            &self.price,
            ID,
            feed,
            now,
        )
        .unwrap();
    }

    fn start_accounts(
        &self,
        starter: Pubkey,
        oracle: &AccountInfo<'static>,
    ) -> StartWindDownV4<'static> {
        StartWindDownV4 {
            starter: Signer::try_from(leak(signer(starter))).unwrap(),
            exchange: Account::try_from(leak(exchange_account(self.exchange.clone()))).unwrap(),
            root4: unchecked(&self.root4),
            market: unchecked(&self.market),
            book: unchecked(&self.book),
            price_feed: unchecked(&self.price),
            oracle_price: unchecked(oracle),
            market_ext: unchecked(&self.ext),
            risk_page: unchecked(&self.page),
        }
    }

    fn start_by(
        &self,
        starter: Pubkey,
        oracle: &AccountInfo<'static>,
        price: u64,
        now: i64,
    ) -> Result<()> {
        start_wind_down(&self.start_accounts(starter, oracle), ID, price, now)
    }

    fn start(&self, price: u64, now: i64) -> Result<()> {
        self.start_by(ADMIN, &self.oracle, price, now)
    }

    fn settle_accounts(&self) -> SettleWoundDownV4<'static> {
        SettleWoundDownV4 {
            exchange: Account::try_from(leak(exchange_account(self.exchange.clone()))).unwrap(),
            root4: unchecked(&self.root4),
            ledger: unchecked(&self.ledger),
            market: unchecked(&self.market),
            book: unchecked(&self.book),
            price_feed: unchecked(&self.price),
            market_ext: unchecked(&self.ext),
            stats4: unchecked(&self.stats),
        }
    }

    /// The open interest the public statistics publish for the market.
    fn published_open_interest(&self) -> u64 {
        load::<Stats4Data>(&self.stats, Scope::Global)
            .unwrap()
            .open_interest[usize::from(ID)]
    }

    fn publish_open_interest(&self, lots: u64) {
        load_mut::<Stats4Data>(&self.stats, Scope::Global)
            .unwrap()
            .open_interest[usize::from(ID)] = lots;
    }

    fn remaining(&self) -> Vec<AccountInfo<'static>> {
        core::iter::once(self.page.clone())
            .chain(self.pool.iter().cloned())
            .collect()
    }

    fn settle(&self, seat: u32) -> Result<()> {
        settle_wound_down(&self.settle_accounts(), &self.remaining(), ID, seat, DEAD)
    }

    fn settle_range(&self, start: u32, count: u16) -> Result<()> {
        self.settle_range_passing(start, count).map(drop)
    }

    /// A range settlement and the seats it passed over.
    fn settle_range_passing(&self, start: u32, count: u16) -> Result<Vec<u32>> {
        settle_wound_down_range(
            &self.settle_accounts(),
            &self.remaining(),
            ID,
            start,
            count,
            DEAD,
        )
    }

    /// Writes `amount` as `seat`'s collateral, as no call could.
    fn force_collateral(&self, seat: u32, amount: i64) {
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        ledger.seats[seat as usize].collateral = amount;
    }

    fn pool_accounts(&self) -> Option<PoolAccounts<'_, 'static>> {
        let (sidecar, pages) = self.pool.split_first()?;
        Some(PoolAccounts::load_apart(sidecar, pages, MIN_SEATS).unwrap())
    }

    /// The group wait bits of `seat`, which the sidecar holds.
    fn wait_bits(&self, seat: u32) -> u8 {
        let sidecar = bytes_of(&self.pool[0]);
        wait_bits_of(&sidecar[SidecarData::LEN..], seat).unwrap()
    }

    /// A seat of owner `key` holding `amount` of collateral.
    fn funded(&self, key: u8, amount: u64) -> u32 {
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let mut engine = ledger.engine();
        let seat = take_seat(&mut engine, &owner(key)).unwrap();
        engine_deposit(&mut engine, seat, Asset::Collateral, amount).unwrap();
        seat
    }

    fn pay_insurance(&self, amount: u64) {
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        engine_deposit(&mut ledger.engine(), 1, Asset::Collateral, amount).unwrap();
    }

    /// Seat `seat` of owner `key` keeps market 0 in isolated margin with `bucket` in it.
    fn isolate(&self, seat: u32, key: u8, bucket: u64) {
        let key = owner(key);
        let trader = || Trader { seat, owner: &key };
        let mut pool = self.pool_accounts().unwrap();
        let mut store = pool.store().unwrap();
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        set_margin_mode(&mut ledger.engine(), Some(&mut store), trader(), ID, true).unwrap();
        let loaded = MarketAccounts::load(&self.market, &self.book, &self.price, ID).unwrap();
        let mut risk = RiskTable::next_layout();
        risk.set(ID, loaded.risk()).unwrap();
        let env = env(&self.exchange, NOW, &risk.markets);
        move_isolated(
            &mut ledger.engine(),
            Some(&mut store),
            &env,
            trader(),
            ID,
            i64::try_from(bucket).unwrap(),
            true,
        )
        .unwrap();
    }

    fn place(&self, seat: u32, key: u8, side: Side, order_type: OrderType, lots: u64) -> u64 {
        let key = owner(key);
        let mut pool = self.pool_accounts();
        let mut store = pool.as_mut().map(|pool| pool.store().unwrap());
        if let Some(store) = store.as_mut() {
            store.set_group_waits(GroupWaits::known(0));
        }
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let mut loaded = MarketAccounts::load(&self.market, &self.book, &self.price, ID).unwrap();
        let mut risk = RiskTable::next_layout();
        risk.set(ID, loaded.risk()).unwrap();
        let env = env(&self.exchange, NOW, &risk.markets);
        let mut entries = vec![JournalEntry::zeroed(); MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES];
        let mut journal = Journal::new(&mut entries);
        let mut fills = Fills::new();
        place_order_under(
            &mut ledger.engine(),
            &mut loaded.as_engine(),
            &mut journal,
            store.as_mut(),
            &env,
            Trader { seat, owner: &key },
            &NewOrder {
                side,
                order_type,
                price: MARK,
                size: lots,
                secret: [3; 16],
                reduce_only: false,
                expiry: 0,
            },
            MinimumNotional::EveryOrderAtItsPrice,
            Trading::Open,
            &mut fills,
        )
        .unwrap()
        .filled
    }

    /// `buyer` takes `lots` at `MARK` from `seller`'s ask.
    fn trade(&self, buyer: (u32, u8), seller: (u32, u8), lots: u64) {
        self.place(seller.0, seller.1, Side::Ask, OrderType::Limit, lots);
        let filled = self.place(
            buyer.0,
            buyer.1,
            Side::Bid,
            OrderType::ImmediateOrCancel,
            lots,
        );
        assert_eq!(filled, lots);
    }

    fn collateral(&self, seat: u32) -> i64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[seat as usize]
            .collateral
    }

    fn base(&self, seat: u32) -> i64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[seat as usize]
            .slot(usize::from(ID))
            .unwrap()
            .base
    }

    fn record(&self) -> WindDown {
        load::<MarketExtData>(&self.ext, Scope::Market(ID))
            .unwrap()
            .wind_down
    }

    fn ext_data(&self) -> MarketExtData {
        *load::<MarketExtData>(&self.ext, Scope::Market(ID)).unwrap()
    }

    fn open_interest(&self) -> u64 {
        load::<BookData>(&self.book, Scope::Market(ID))
            .unwrap()
            .book
            .header
            .open_interest
    }

    fn status(&self) -> (u8, u8) {
        let params = load::<MarketData>(&self.market, Scope::Market(ID))
            .unwrap()
            .params;
        (params.status, params.oracle_health)
    }

    fn row(&self) -> RiskRow {
        let mut seen = RiskRow::default();
        refresh_row(&self.page, ID, 0, PageStamp::Off, |row| {
            seen = row;
            Ok(row)
        })
        .unwrap();
        seen
    }

    /// Every account a wind-down call may write, byte for byte.
    fn snapshot(&self) -> Vec<Vec<u8>> {
        [
            &self.root4,
            &self.ledger,
            &self.market,
            &self.book,
            &self.price,
            &self.ext,
            &self.page,
            &self.stats,
        ]
        .into_iter()
        .chain(self.pool.iter())
        .map(bytes_of)
        .collect()
    }
}

fn refused(result: Result<()>, error: OrderbookError) {
    assert_eq!(result.map_err(ProgramError::from), refused_with(error));
}

#[test]
fn the_start_refuses_in_its_order_and_changes_nothing_when_it_does() {
    let mut desk = Desk::new(false);
    desk.root(|root| {
        root.gates = 0;
        root.market_ext_mask = 0;
    });
    let before = desk.snapshot();
    let stranger = Pubkey::new_from_array([0x55; 32]);
    let wrong_oracle = account(stranger, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false);
    let early = DEAD - 1;
    let outside = MARK + 31;

    refused(
        desk.start_by(stranger, &wrong_oracle, outside, early),
        OrderbookError::FeatureGateClosed,
    );
    desk.root(|root| root.gates = WIND_DOWN);
    desk.exchange.paused = true;
    refused(
        desk.start_by(stranger, &wrong_oracle, outside, early),
        OrderbookError::ExchangePaused,
    );
    desk.exchange.paused = false;
    let attempt =
        |admin, oracle: &AccountInfo<'static>, price, now| desk.start_by(admin, oracle, price, now);
    refused(
        attempt(ADMIN, &wrong_oracle, outside, early),
        OrderbookError::MarketExtMissing,
    );
    desk.root(|root| root.market_ext_mask = 1);
    let opened = desk.snapshot();
    refused(
        attempt(ADMIN, &wrong_oracle, outside, early),
        OrderbookError::WrongPriceAccount,
    );
    refused(
        attempt(ADMIN, &desk.oracle, outside, early),
        OrderbookError::WindDownEarly,
    );
    refused(
        attempt(ADMIN, &desk.oracle, outside, DEAD),
        OrderbookError::WindDownPrice,
    );
    refused(
        attempt(ADMIN, &desk.oracle, 0, DEAD),
        OrderbookError::WindDownPrice,
    );
    assert_eq!(desk.record(), WindDown::default());
    assert_eq!(desk.status(), (perp_params(ID).status, ORACLE_HEALTHY));
    assert_eq!(
        before[1..],
        opened[1..],
        "only the root record changed while the bits were set"
    );
    assert_eq!(opened, desk.snapshot(), "no refusal wrote a byte");

    desk.start(MARK + 30, DEAD).unwrap();
    let started = desk.snapshot();
    refused(desk.start(MARK, DEAD), OrderbookError::WindDownState);
    assert_eq!(started, desk.snapshot());
}

/// The silence limit is shorter than this market's price age: the start waits until the
/// mark is older than that age, and the row it then writes never reads fresh.
#[test]
fn a_start_is_refused_while_the_mark_is_inside_its_price_age() {
    let desk = Desk::new(false);
    let age = i64::from(DEAD_AFTER) + 600;
    load_mut::<MarketData>(&desk.market, Scope::Market(ID))
        .unwrap()
        .params
        .max_price_age = age;
    let before = desk.snapshot();
    refused(desk.start(PRICE, DEAD), OrderbookError::WindDownEarly);
    refused(desk.start(PRICE, NOW + age), OrderbookError::WindDownEarly);
    assert_eq!(before, desk.snapshot(), "no refusal wrote a byte");

    let started_at = NOW + age + 1;
    desk.start(PRICE, started_at).unwrap();
    let row = desk.row();
    for t in [started_at, NOW, started_at + age] {
        assert!(!row.market_risk().is_fresh(t), "fresh at {t}");
    }
}

#[test]
fn an_observation_the_bound_oracle_account_holds_keeps_the_feed_alive() {
    let desk = Desk::new(false);
    let fresh = observed(DEAD - 1);
    refused(
        desk.start_by(ADMIN, &fresh, PRICE, DEAD),
        OrderbookError::WindDownEarly,
    );
    desk.start_by(ADMIN, &observed(NOW), PRICE, DEAD).unwrap();
    assert_eq!(desk.record().price, PRICE);
}

#[test]
fn a_start_reads_the_bound_account_and_a_read_that_fails_refuses_it() {
    let desk = Desk::new(false);
    let before = desk.snapshot();
    let long_after = DEAD + 100_000;
    let not_the_oracles = account(
        ORACLE,
        Pubkey::default(),
        ORIGINAL_PRICE_UPDATE_LEN,
        false,
        false,
    );
    refused(
        desk.start_by(ADMIN, &not_the_oracles, PRICE, long_after),
        OrderbookError::WrongPriceAccountOwner,
    );
    let empty = account(ORACLE, ORACLE_ID, 0, false, false);
    refused(
        desk.start_by(ADMIN, &empty, PRICE, long_after),
        OrderbookError::WrongPriceAccountSize,
    );
    let holds_nothing = account(ORACLE, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false);
    refused(
        desk.start_by(ADMIN, &holds_nothing, PRICE, long_after),
        OrderbookError::WrongPriceAccountKind,
    );
    assert_eq!(before, desk.snapshot(), "no refusal wrote a byte");
    desk.start(PRICE, long_after).unwrap();
}

#[test]
fn a_source_the_market_took_no_observation_from_refuses_the_start() {
    let desk = Desk::new(false);
    desk.feed(|feed| feed.source.publish_time = 0);
    let before = desk.snapshot();
    refused(
        desk.start(PRICE, DEAD + 100_000),
        OrderbookError::WindDownEarly,
    );
    assert_eq!(before, desk.snapshot(), "the refusal wrote no byte");
}

#[test]
fn a_change_of_source_is_never_counted_as_silence() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    let new_feed = 4_242;
    let changed_at = NOW + 600;
    desk.rebind(new_feed, changed_at);
    let bound = feed_account(new_feed);
    let long_after = changed_at + 100_000;

    let no_oracle_account = account(bound, Pubkey::default(), 0, false, false);
    refused(
        desk.start_by(ADMIN, &no_oracle_account, PRICE, long_after),
        OrderbookError::WrongPriceAccountOwner,
    );
    let last_published = changed_at - 30;
    let holding = observation(bound, last_published);
    refused(
        desk.start_by(ADMIN, &holding, PRICE, long_after),
        OrderbookError::WindDownEarly,
    );
    desk.feed(|feed| {
        feed.source.publish_time = last_published;
        feed.price.publish_time = last_published;
    });
    let before = desk.snapshot();
    let silent_since_the_change = changed_at + i64::from(DEAD_AFTER);
    refused(
        desk.start_by(ADMIN, &holding, PRICE, silent_since_the_change - 1),
        OrderbookError::WindDownEarly,
    );
    assert_eq!(before, desk.snapshot(), "no refusal wrote a byte");
    desk.start_by(ADMIN, &holding, PRICE, silent_since_the_change)
        .unwrap();
    assert_eq!(desk.record().price, PRICE);
}

#[test]
fn a_closed_session_refuses_the_start_and_silence_counts_from_the_last_opening() {
    let desk = Desk::new(false);
    let stored = |session: u8, changed_at: i64| {
        refresh_row(&desk.page, ID, 0, PageStamp::Off, |row| {
            Ok(RiskRow {
                session,
                session_changed_at: changed_at,
                ..row
            })
        })
        .unwrap();
    };
    stored(SESSION_CLOSED, NOW - 10 * i64::from(DEAD_AFTER));
    let closed = desk.snapshot();
    refused(
        desk.start(PRICE, DEAD + 100_000),
        OrderbookError::WindDownEarly,
    );
    assert_eq!(closed, desk.snapshot(), "the refusal wrote no byte");

    let opened_at = DEAD;
    stored(SESSION_OPEN, opened_at);
    let opened = desk.snapshot();
    refused(
        desk.start(PRICE, opened_at + i64::from(DEAD_AFTER) - 1),
        OrderbookError::WindDownEarly,
    );
    assert_eq!(opened, desk.snapshot(), "the refusal wrote no byte");
    desk.start(PRICE, opened_at + i64::from(DEAD_AFTER))
        .unwrap();
    assert_eq!(desk.record().price, PRICE);
}

/// A stock market's close sent after its mark went stale is recorded, so outside its hours
/// the market reads closed, and a closed session is never silent.
#[test]
fn a_market_closed_late_is_never_silent_outside_its_hours() {
    let desk = Desk::new(false);
    desk.root(|root| root.gates = WIND_DOWN | SESSIONS);
    load_mut::<MarketExtData>(&desk.ext, Scope::Market(ID))
        .unwrap()
        .asset_class = STOCK;
    refresh_row(&desk.page, ID, 0, PageStamp::Off, |row| {
        Ok(RiskRow {
            asset_class: STOCK,
            ..row
        })
    })
    .unwrap();
    let late = NOW + perp_params(ID).max_price_age + 1;
    let accounts = SetSessionV4 {
        authority: Signer::try_from(leak(signer(ADMIN))).unwrap(),
        exchange: Account::try_from(leak(exchange_account(desk.exchange.clone()))).unwrap(),
        root4: unchecked(&desk.root4),
        market: unchecked(&desk.market),
        book: unchecked(&desk.book),
        price_feed: unchecked(&desk.price),
        market_ext: unchecked(&desk.ext),
        risk_page: unchecked(&desk.page),
    };
    set_session(&accounts, ID, SESSION_CLOSED, late).unwrap();
    let closed = desk.snapshot();
    for now in [DEAD, NOW + 100_000] {
        refused(desk.start(PRICE, now), OrderbookError::WindDownEarly);
    }
    assert_eq!(closed, desk.snapshot(), "no refusal wrote a byte");
}

/// The market bound to no source, as a test network's build alone creates it, named by
/// the start with the account its binding holds, the zero address.
fn bound_to_nothing(desk: &Desk) -> AccountInfo<'static> {
    desk.feed(|feed| {
        feed.source.publish_time = 0;
        feed.binding.account = [0; 32];
    });
    account(Pubkey::default(), Pubkey::default(), 0, false, false)
}

#[cfg(feature = "test-oracle")]
#[test]
fn a_market_bound_to_no_source_counts_silence_from_its_mark_and_its_incident() {
    let desk = Desk::new(false);
    let nothing = bound_to_nothing(&desk);
    desk.feed(|feed| feed.incident.since = NOW + 1);
    refused(
        desk.start_by(ADMIN, &nothing, PRICE, DEAD),
        OrderbookError::WindDownEarly,
    );
    desk.start_by(ADMIN, &nothing, PRICE, DEAD + 1).unwrap();
    assert_eq!(desk.record().price, PRICE);
}

#[cfg(not(feature = "test-oracle"))]
#[test]
fn a_mainnet_build_never_winds_down_a_market_bound_to_no_source() {
    let desk = Desk::new(false);
    let nothing = bound_to_nothing(&desk);
    refused(
        desk.start_by(ADMIN, &nothing, PRICE, DEAD + 100_000),
        OrderbookError::WrongPriceAccountOwner,
    );
}

#[test]
fn the_start_settles_a_running_funding_clock_before_it_pauses_the_market() {
    let desk = Desk::new(false);
    desk.root(|root| root.gates = WIND_DOWN | NEW_FUNDING);
    {
        let mut clock = FundingClock::zeroed();
        start_clock(&mut clock, 3_600, NOW).unwrap();
        load_mut::<MarketExtData>(&desk.ext, Scope::Market(ID))
            .unwrap()
            .clock = clock;
    }
    let before = desk.ext_data().clock;
    desk.start(PRICE, DEAD).unwrap();
    let after = desk.ext_data().clock;
    assert!(
        after.stepped_at > before.stepped_at && after.stepped_at <= DEAD,
        "the clock was settled up to the start"
    );
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_HEALTHY));
}

#[test]
fn the_settlements_refuse_in_their_order_and_change_nothing_when_they_do() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.root(|root| root.market_ext_mask = 0);
    let before = desk.snapshot();
    let both = |desk: &Desk, error: OrderbookError| {
        refused(desk.settle(long), error);
        refused(desk.settle_range(0, u16::MAX), error);
    };
    both(&desk, OrderbookError::MarketExtMissing);
    desk.root(|root| root.market_ext_mask = 1);
    both(&desk, OrderbookError::WindDownState);
    assert_eq!(before[1..], desk.snapshot()[1..], "no refusal wrote a byte");
}

#[test]
fn the_settlements_run_while_the_exchange_is_paused_as_a_liquidation_does() {
    let mut desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.start(PRICE, DEAD).unwrap();
    desk.exchange.paused = true;
    desk.settle(long).unwrap();
    assert_eq!(desk.base(long), 0);
    desk.settle_range(0, u16::MAX).unwrap();
    assert_eq!(desk.base(short), 0);
    assert_eq!((desk.open_interest(), desk.record().short_lots), (0, 0));
}

#[test]
fn a_settlement_publishes_the_markets_open_interest() {
    for range in [false, true] {
        let desk = Desk::new(false);
        let long = desk.funded(1, FUNDS);
        let short = desk.funded(2, FUNDS);
        desk.trade((long, 1), (short, 2), LOTS);
        desk.publish_open_interest(LOTS);
        desk.start(PRICE, DEAD).unwrap();
        assert_eq!(desk.published_open_interest(), LOTS);
        if range {
            desk.settle_range(0, u16::MAX).unwrap();
        } else {
            desk.settle(long).unwrap();
        }
        assert_eq!(desk.published_open_interest(), desk.open_interest());
        assert_eq!(desk.published_open_interest(), 0);
    }
}

/// Every instruction that fills an order, takes a position over or settles one moves a
/// market's open interest, which the public statistics publish, so it names them.
#[test]
fn every_instruction_that_moves_open_interest_names_stats4() {
    let moves = [
        "matched(",
        "place_order_within(",
        "place_shared_order(",
        "fire_exits(",
        "liquidate(&mut",
        "engine_settle_wound_down(",
    ];
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/instructions");
    let mut moving = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("v4_") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        if moves.iter().any(|call| source.contains(call)) {
            let named = ["pub stats4: UncheckedAccount", "accounts.stats4"];
            assert!(named.iter().any(|use_| source.contains(use_)), "{name}");
            moving.push(name);
        }
    }
    moving.sort();
    assert_eq!(
        moving,
        [
            "v4_liquidation.rs",
            "v4_shared.rs",
            "v4_trading.rs",
            "v4_triggers.rs",
            "v4_vault.rs",
            "v4_wind_down.rs",
        ]
    );
}

/// Anyone but the admin starts a wind-down after twice the silence, at the last accepted
/// mark, and never while the exchange is paused.
#[test]
fn anyone_starts_after_twice_dead_after_at_the_last_mark() {
    let desk = Desk::new(false);
    let stranger = Pubkey::new_from_array([0x55; 32]);
    let twice = NOW + 2 * i64::from(DEAD_AFTER);
    let before = desk.snapshot();
    refused(
        desk.start_by(stranger, &desk.oracle, MARK, twice - 1),
        OrderbookError::WindDownEarly,
    );
    refused(
        desk.start_by(stranger, &desk.oracle, MARK + 1, twice),
        OrderbookError::WindDownPrice,
    );
    assert_eq!(before, desk.snapshot(), "no refusal wrote a byte");
    desk.start_by(stranger, &desk.oracle, MARK, twice).unwrap();
    assert_eq!(desk.record().price, MARK);
}

#[test]
fn anyone_is_refused_while_the_exchange_is_paused() {
    let mut desk = Desk::new(false);
    desk.exchange.paused = true;
    let stranger = Pubkey::new_from_array([0x55; 32]);
    let twice = NOW + 2 * i64::from(DEAD_AFTER);
    let before = desk.snapshot();
    refused(
        desk.start_by(stranger, &desk.oracle, MARK, twice),
        OrderbookError::ExchangePaused,
    );
    assert_eq!(before, desk.snapshot(), "the refusal wrote no byte");
}

#[test]
fn the_admin_starts_while_the_exchange_is_paused() {
    let mut desk = Desk::new(false);
    desk.exchange.paused = true;
    desk.start(PRICE, DEAD).unwrap();
    assert_eq!(desk.record().price, PRICE);
}

/// The wait bits a settlement writes into the seat it settles: the settling market's group,
/// read from every perp market's row, and every group while the call does not name them.
#[test]
fn a_settlement_binds_the_settled_seat_to_the_waiting_groups() {
    for (gates, bits) in [(WIND_DOWN | SIZING | GROUP_CAPS, 0b001), (WIND_DOWN, 0b111)] {
        for range in [false, true] {
            let desk = Desk::new(true);
            desk.root(|root| root.gates = gates);
            let long = desk.funded(1, FUNDS);
            let short = desk.funded(2, FUNDS);
            desk.trade((long, 1), (short, 2), LOTS);
            desk.start(PRICE, DEAD).unwrap();
            assert_eq!(desk.wait_bits(long), 0);
            if range {
                desk.settle_range(0, u16::MAX).unwrap();
            } else {
                desk.settle(long).unwrap();
            }
            assert_eq!(
                desk.wait_bits(long),
                bits,
                "gates {gates:#x}, range {range}"
            );
        }
    }
}

#[test]
fn a_cross_long_and_short_settle_at_the_price_to_the_atom() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.start(PRICE, DEAD).unwrap();
    assert_eq!(
        desk.record(),
        WindDown {
            price: PRICE,
            short_lots: LOTS
        }
    );
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_SETTLING));
    assert_eq!(desk.row().status, STATUS_PAUSED);

    desk.settle(long).unwrap();
    let gain = i64::try_from(LOTS * (PRICE - MARK)).unwrap();
    let funds = i64::try_from(FUNDS).unwrap();
    assert_eq!(desk.collateral(long), funds + gain);
    assert_eq!(desk.base(long), 0);
    assert_eq!(desk.open_interest(), 0);
    assert_eq!(desk.record().short_lots, LOTS);
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_SETTLING));

    let settled = desk.snapshot();
    desk.settle(long).unwrap();
    assert_eq!(
        settled,
        desk.snapshot(),
        "a second settlement changes nothing"
    );

    desk.settle(short).unwrap();
    assert_eq!(desk.collateral(short), funds - gain);
    assert_eq!(desk.base(short), 0);
    assert_eq!(desk.record().short_lots, 0);
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_HEALTHY));
    let row = desk.row();
    assert_eq!(
        (
            row.status,
            row.oracle_health,
            row.insurance_spent,
            row.loss_capped
        ),
        (STATUS_PAUSED, ORACLE_HEALTHY, 0, 0)
    );
}

/// The start writes the settlement price into its market's risk row as the mark, with
/// `wound_down` 1 and the publish time of the dead feed, so the mark is never fresh, and a
/// settlement's later write of the row keeps all three.
#[test]
fn the_start_writes_the_settlement_price_and_the_flag_into_the_row() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    let pinned = |row: RiskRow| (row.mark, row.wound_down, row.publish_time);
    assert_eq!(pinned(desk.row()), (MARK, 0, NOW));

    desk.start(PRICE, DEAD).unwrap();
    assert_eq!(pinned(desk.row()), (PRICE, 1, NOW));
    desk.settle(long).unwrap();
    assert_eq!(
        pinned(desk.row()),
        (PRICE, 1, NOW),
        "a settlement's write keeps them"
    );
}

#[test]
fn an_isolated_long_settles_into_its_bucket_and_the_bucket_returns_to_collateral() {
    let desk = Desk::new(true);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.isolate(long, 1, 5_000);
    desk.trade((long, 1), (short, 2), LOTS);
    assert_eq!(desk.collateral(long), i64::try_from(FUNDS - 5_000).unwrap());
    desk.start(PRICE, DEAD).unwrap();

    desk.settle(long).unwrap();
    desk.settle(short).unwrap();
    let gain = i64::try_from(LOTS * (PRICE - MARK)).unwrap();
    let funds = i64::try_from(FUNDS).unwrap();
    assert_eq!(desk.collateral(long), funds + gain);
    assert_eq!(desk.collateral(short), funds - gain);
    assert_eq!(desk.open_interest(), 0);
    assert_eq!(desk.record().short_lots, 0);
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_HEALTHY));
}

/// Two longs and a short on one desk, started at `PRICE`; the seats, lowest first.
fn three_seats(desk: &Desk) -> [u32; 3] {
    let first = desk.funded(1, FUNDS);
    let second = desk.funded(2, FUNDS);
    let short = desk.funded(3, FUNDS);
    desk.trade((first, 1), (short, 3), LOTS);
    desk.trade((second, 2), (short, 3), 2 * LOTS);
    desk.start(PRICE, DEAD).unwrap();
    let mut seats = [first, second, short];
    seats.sort_unstable();
    seats
}

#[test]
fn a_range_passes_over_a_seat_its_own_numbers_refuse_and_names_it() {
    let desk = Desk::new(false);
    let first = desk.funded(1, FUNDS);
    let second = desk.funded(2, FUNDS);
    let short = desk.funded(3, FUNDS);
    desk.trade((first, 1), (short, 3), LOTS);
    desk.trade((second, 2), (short, 3), 2 * LOTS);
    desk.start(PRICE, DEAD).unwrap();
    let near_cap = (1i64 << 62) - 100;
    desk.force_collateral(first, near_cap);
    let before = desk.collateral(first);

    refused(desk.settle(first), OrderbookError::BalanceCapExceeded);
    let start = first.min(second).min(short);
    let count = first.max(second).max(short) - start + 1;
    let passed_over = desk
        .settle_range_passing(start, u16::try_from(count).unwrap())
        .unwrap();
    assert_eq!(passed_over, vec![first]);
    assert_eq!(desk.collateral(first), before);
    assert_eq!(desk.base(first), i64::try_from(LOTS).unwrap());
    assert_eq!((desk.base(second), desk.base(short)), (0, 0));
    assert_eq!(desk.record().short_lots, 0);
    assert_eq!(
        desk.open_interest(),
        LOTS,
        "the long passed over still holds"
    );
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_SETTLING));
}

/// A settlement that finds its market's invariant broken, here a record holding no short
/// lots against a short still open, refuses the whole range: no seat's own numbers refuse
/// it, so it is never passed over as if they did.
#[test]
fn a_broken_invariant_fails_the_range() {
    let desk = Desk::new(false);
    let seats = three_seats(&desk);
    load_mut::<MarketExtData>(&desk.ext, Scope::Market(ID))
        .unwrap()
        .wind_down
        .short_lots = 0;
    let count = u16::try_from(seats[2] - seats[0] + 1).unwrap();
    refused(
        desk.settle_range(seats[0], count),
        OrderbookError::InvariantBroken,
    );
}

#[test]
fn a_range_is_the_single_calls_in_order() {
    let singles = Desk::new(false);
    let range = Desk::new(false);
    let seats = three_seats(&singles);
    assert_eq!(three_seats(&range), seats);
    let start = seats[0] - 1;
    let count = seats[2] - start + 2;
    for seat in start..start + count {
        singles.settle(seat).unwrap();
    }
    range
        .settle_range(start, u16::try_from(count).unwrap())
        .unwrap();
    assert_eq!(singles.snapshot(), range.snapshot());
    assert_eq!(range.record().short_lots, 0);
    assert_eq!(range.open_interest(), 0);

    let settled = range.snapshot();
    range.settle_range(0, u16::MAX).unwrap();
    assert_eq!(
        settled,
        range.snapshot(),
        "a range past the ledger's end stops at it"
    );
}

#[test]
fn one_group_room_is_lowered_across_a_range_and_a_shortfall_under_it_is_marked() {
    let desk = Desk::new(false);
    desk.root(|root| {
        root.gates = WIND_DOWN | SIZING | GROUP_CAPS;
        root.share_bps[0] = 2_500;
    });
    desk.pay_insurance(1_000);
    let first = desk.funded(1, 1_100);
    let second = desk.funded(2, 1_100);
    let short = desk.funded(3, 1_000_000);
    desk.trade((first, 1), (short, 3), LOTS);
    desk.trade((second, 2), (short, 3), LOTS);
    desk.mark(900);
    desk.start(873, DEAD).unwrap();

    let lowest = first.min(second);
    let highest = first.max(second).max(short);
    desk.settle_range(lowest, u16::try_from(highest - lowest + 1).unwrap())
        .unwrap();
    let (earlier, later) = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(desk.collateral(1), 750, "the room of 250 is all it paid");
    assert_eq!(desk.collateral(earlier), 0, "170 from the insurance seat");
    assert_eq!(
        desk.collateral(later),
        -90,
        "80 from it, then the room is gone"
    );
    assert_eq!(desk.collateral(short), 1_000_000 + 20 * 127);
    let row = desk.row();
    assert_eq!(
        (
            row.insurance_spent,
            row.loss_capped,
            row.uncovered_shortfall
        ),
        (250, 1, 90)
    );
}

/// A takeover marked market 0 while it was closed, and it opened with its feed silent, so
/// its mark stays, and no fresh price clears it once the feed is dead. The start clears
/// it: the market is settling while it holds lots, which keeps its row unsettled until
/// the last settlement, whose write stamps the moment the wait runs from.
#[test]
fn the_start_clears_the_mark_of_its_market_and_its_settling_holds_profit() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    let closed_at = NOW + 10;
    refresh_row(&desk.page, ID, closed_at, PageStamp::Off, |row| {
        Ok(RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: closed_at,
            debt_waits: 1,
            ..row
        }
        .owed(closed_at))
    })
    .unwrap();
    let opened_at = NOW + 600;
    refresh_row(&desk.page, ID, opened_at, PageStamp::Off, |row| {
        Ok(RiskRow {
            session: SESSION_OPEN,
            session_changed_at: opened_at,
            ..row
        })
    })
    .unwrap();
    let opened = desk.row();
    assert_eq!(
        (opened.debt_waits, opened.owing),
        (1, 1),
        "an open with the feed silent"
    );

    let started_at = opened_at + i64::from(DEAD_AFTER);
    desk.start(PRICE, started_at).unwrap();
    let row = desk.row();
    assert_eq!(
        (row.debt_waits, row.owing, row.incident_open, row.settled_at),
        (0, 0, 1, started_at)
    );
    assert!(row.is_unsettled(), "the settling market holds profit");

    let first = started_at + 60;
    settle_wound_down(&desk.settle_accounts(), &desk.remaining(), ID, long, first).unwrap();
    assert!(desk.row().is_unsettled(), "a short still holds");
    let last = first + 60;
    settle_wound_down(&desk.settle_accounts(), &desk.remaining(), ID, short, last).unwrap();
    let row = desk.row();
    assert!(!row.is_unsettled());
    assert_eq!(
        row.settled_at, last,
        "the wait runs from the last settlement"
    );
}

/// Perp market `OTHER` on risk page 1, whose last price was published at `NOW`.
const OTHER: u8 = 8;

impl Desk {
    /// Adds market `OTHER` beside market 0 under `gates`, its row on the page it returns as
    /// `state` makes it of a row last priced at `NOW`, with each group planned to gap 2,500
    /// bps, and gives seat `seat` a long of `LOTS` on it bought at `MARK`, as no call on
    /// this desk could.
    fn leg_beside(
        &self,
        gates: u32,
        seat: u32,
        state: impl FnOnce(RiskRow) -> RiskRow,
    ) -> AccountInfo<'static> {
        self.root(|root| {
            root.gates = gates;
            root.created_mask |= 1 << OTHER;
            root.perp_mask |= 1 << OTHER;
            root.share_bps[0] = 2_500;
            root.gap_bps = [2_500; GROUPS];
        });
        let page = market_stamped::<RiskPageData>(1, RiskPageData::LEN);
        init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 1).unwrap();
        let row = RiskRow::default()
            .mirrored(
                &perp_params(OTHER),
                &Price {
                    price: MARK,
                    publish_time: NOW,
                    accepted_at: NOW,
                },
                &BookHeader::zeroed(),
            )
            .unwrap();
        put_row(&page, OTHER, &state(row), 0, PageStamp::Off).unwrap();
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let held = &mut ledger.seats[seat as usize];
        let slot = held.slot_markets.iter().position(|id| *id == 0).unwrap();
        held.slot_markets[slot] = OTHER + 1;
        held.perp[slot].base = i64::try_from(LOTS).unwrap();
        held.perp[slot].quote = -i64::try_from(LOTS * MARK).unwrap();
        page
    }

    /// `leg_beside` with market `OTHER` closed 30 seconds after its last price.
    fn closed_leg(&self, gates: u32, seat: u32) -> AccountInfo<'static> {
        self.leg_beside(gates, seat, |row| RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: NOW + 30,
            ..row
        })
    }

    /// Every perp market's page, page 1 as `other_page`.
    fn pages_beside(&self, other_page: &AccountInfo<'static>) -> [AccountInfo<'static>; 2] {
        [self.page.clone(), other_page.clone()]
    }

    /// `settle_wound_down_v4` of `seat` at `DEAD`, every perp market's page named, page 1
    /// as `other_page`.
    fn settle_beside(&self, seat: u32, other_page: &AccountInfo<'static>) -> Result<()> {
        let pages = self.pages_beside(other_page);
        settle_wound_down(&self.settle_accounts(), &pages, ID, seat, DEAD)
    }

    /// `settle_wound_down_range_v4` at `DEAD` with the pages of `settle_beside`, and the
    /// seats it passed over.
    fn settle_range_beside(
        &self,
        start: u32,
        count: u16,
        other_page: &AccountInfo<'static>,
    ) -> Result<Vec<u32>> {
        let pages = self.pages_beside(other_page);
        settle_wound_down_range(&self.settle_accounts(), &pages, ID, start, count, DEAD)
    }
}

/// Three seats on the wound-down market, the lowest also long on market `OTHER`, whose
/// feed is dislocated, so no price values that leg. With bit 12 set the range settles all
/// three and passes none over: the leg reads as one whose mark may not act, never as an
/// error, so the seat left holding only it has an equity no withdrawal can compute, and
/// `OTHER`'s row takes the mark.
#[test]
fn a_range_with_a_seat_holding_a_dislocated_leg_settles_every_seat() {
    let desk = Desk::new(false);
    let seats = three_seats(&desk);
    let marking = WIND_DOWN | with_prerequisites(PROFIT_WAIT);
    let page = desk.leg_beside(marking, seats[0], |row| RiskRow {
        oracle_health: ORACLE_DISLOCATED,
        incident_open: 1,
        ..row
    });
    let count = u16::try_from(seats[2] - seats[0] + 1).unwrap();

    let passed_over = desk.settle_range_beside(seats[0], count, &page).unwrap();
    assert_eq!(passed_over, Vec::<u32>::new());
    assert_eq!(seats.map(|seat| desk.base(seat)), [0; 3]);
    assert_eq!((desk.open_interest(), desk.record().short_lots), (0, 0));
    let other = risk_row(&bytes_of(&page), OTHER).unwrap();
    assert_eq!((other.debt_waits, other.settled_at), (1, DEAD));
}

/// A cross seat long on market 0 and on market `OTHER`, which is closed with its feed
/// silent, settles a loss on market 0 that leaves it only the closed leg. Valued at its
/// group's planned gap, 750 a lot, that leg leaves it 1,730 - 2,500 below zero, a debt no
/// takeover can record before `OTHER` opens: with bit 12 set the settlement marks
/// `OTHER`'s row, as a takeover would, and needs its page writable. With bit 12 clear it
/// marks nothing.
#[test]
fn a_settlement_marks_the_closed_markets_it_leaves_a_debt_on() {
    let marking = WIND_DOWN | with_prerequisites(PROFIT_WAIT);
    let closed_row = |page: &AccountInfo<'static>| risk_row(&bytes_of(page), OTHER).unwrap();
    for (gates, marked) in [(marking, 1), (WIND_DOWN | SIZING | GROUP_CAPS, 0)] {
        let desk = Desk::new(false);
        let long = desk.funded(1, 3_000);
        let short = desk.funded(3, 1_000_000);
        desk.trade((long, 1), (short, 3), LOTS);
        let page = desk.closed_leg(gates, long);
        desk.mark(900);
        desk.start(873, DEAD).unwrap();

        desk.settle_beside(long, &page).unwrap();
        assert_eq!(desk.collateral(long), 3_000 - 1_270);
        let row = closed_row(&page);
        assert_eq!(row.debt_waits, marked, "gates {gates:#x}");
        assert_eq!(row.settled_at, if marked == 1 { DEAD } else { 0 });
        assert_eq!(risk_row(&bytes_of(&desk.page), ID).unwrap().debt_waits, 0);
    }

    let desk = Desk::new(false);
    let long = desk.funded(1, 3_000);
    let short = desk.funded(3, 1_000_000);
    desk.trade((long, 1), (short, 3), LOTS);
    let page = desk.closed_leg(marking, long);
    desk.mark(900);
    desk.start(873, DEAD).unwrap();
    let before = bytes_of(&page);
    refused(
        desk.settle_beside(long, &read_only(&page)),
        OrderbookError::DebtMarkUnnamed,
    );
    assert_eq!(bytes_of(&page), before, "a refused mark wrote the page");
}

/// With bit 12 set a settlement naming a risk page read only is refused before any seat is
/// valued, whatever the seat holds: the refusal depends on the accounts alone. With the bit
/// clear the same calls run.
#[test]
fn a_call_naming_a_risk_page_read_only_is_refused_before_any_seat_is_valued() {
    let marking = WIND_DOWN | with_prerequisites(PROFIT_WAIT);
    for (gates, refusal) in [(marking, true), (WIND_DOWN | SIZING | GROUP_CAPS, false)] {
        let desk = Desk::new(false);
        let long = desk.funded(1, FUNDS);
        let short = desk.funded(2, FUNDS);
        let bystander = desk.funded(3, FUNDS);
        desk.trade((long, 1), (short, 2), LOTS);
        let page = desk.leg_beside(gates, long, |row| row);
        desk.start(PRICE, DEAD).unwrap();
        let named = read_only(&page);
        let before = (bytes_of(&page), bytes_of(&desk.ledger));
        for seat in [bystander, long] {
            let single = desk.settle_beside(seat, &named);
            let range = desk.settle_range_beside(seat, 1, &named);
            if refusal {
                refused(single, OrderbookError::DebtMarkUnnamed);
                refused(range.map(drop), OrderbookError::DebtMarkUnnamed);
                assert_eq!(before, (bytes_of(&page), bytes_of(&desk.ledger)));
            } else {
                single.unwrap();
                range.unwrap();
            }
        }
    }
}

/// Both a liquidation and a wind-down's settlement check that their risk pages are writable
/// after the loss rules are read and before the engine values any seat.
#[test]
fn every_liquidation_checks_its_risk_pages_writable_before_valuing() {
    let cases = [
        (
            include_str!("instructions/v4_liquidation.rs"),
            "fn liquidated_v4(",
            "liquidate(&mut liquidation)",
        ),
        (
            include_str!("instructions/v4_wind_down.rs"),
            "fn settled<",
            "engine_settle_wound_down(",
        ),
    ];
    for (source, name, engine_call) in cases {
        let body = body_of(source, name);
        let order = ["liquidation_rules(", "require_markable_pages(", engine_call].map(|call| {
            body.find(call)
                .unwrap_or_else(|| panic!("{name} never calls {call}"))
        });
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{name}");
    }
}

#[test]
fn every_call_that_would_move_a_wound_down_market_refuses_it() {
    let desk = Desk::new(false);
    desk.start(PRICE, DEAD).unwrap();
    let before = desk.snapshot();
    let exchange = || exchange_account(desk.exchange.clone());
    let admin = || signer(ADMIN);
    let (market, book, price, page, root4, ext) = (
        desk.market.clone(),
        desk.book.clone(),
        desk.price.clone(),
        desk.page.clone(),
        desk.root4.clone(),
        desk.ext.clone(),
    );
    let administer = || {
        vec![
            admin(),
            exchange(),
            market.clone(),
            book.clone(),
            price.clone(),
            page.clone(),
            root4.clone(),
            ext.clone(),
        ]
    };
    let calls: Vec<(&str, Vec<AccountInfo<'static>>, Vec<u8>)> = vec![
        (
            "sync_price_v4",
            vec![
                exchange(),
                market.clone(),
                book.clone(),
                price.clone(),
                desk.oracle.clone(),
                page.clone(),
                root4.clone(),
                ext.clone(),
            ],
            crate::instruction::SyncPriceV4 { market_id: ID }.data(),
        ),
        (
            "set_price_source_v4",
            administer(),
            crate::instruction::SetPriceSourceV4 {
                market_id: ID,
                feed: 6,
            }
            .data(),
        ),
        (
            "resume_market_v4",
            vec![
                admin(),
                exchange(),
                root4.clone(),
                market.clone(),
                book.clone(),
                price.clone(),
                ext.clone(),
                page.clone(),
            ],
            crate::instruction::ResumeMarketV4 { market_id: ID }.data(),
        ),
        (
            "restrict_market_v4",
            administer(),
            crate::instruction::RestrictMarketV4 {
                market_id: ID,
                status: STATUS_PAUSED,
            }
            .data(),
        ),
        (
            "update_market_v4",
            administer(),
            crate::instruction::UpdateMarketV4 {
                market_id: ID,
                limits: crate::layout_tests::limits(),
            }
            .data(),
        ),
        (
            "set_session_v4",
            vec![
                admin(),
                exchange(),
                root4.clone(),
                market.clone(),
                book.clone(),
                price.clone(),
                ext.clone(),
                page.clone(),
            ],
            crate::instruction::SetSessionV4 {
                market_id: ID,
                session: 0,
            }
            .data(),
        ),
    ];
    for (name, accounts, data) in calls {
        assert_eq!(
            run(accounts, data),
            refused_with(OrderbookError::WindDownState),
            "{name}"
        );
    }
    #[cfg(feature = "test-oracle")]
    {
        let oracle = signer(desk.exchange.oracle);
        let published = vec![
            oracle,
            exchange(),
            root4.clone(),
            market.clone(),
            book.clone(),
            price.clone(),
            page.clone(),
            ext.clone(),
        ];
        assert_eq!(
            run(
                published,
                crate::instruction::PublishPriceV4 {
                    market_id: ID,
                    price: MARK,
                    publish_time: DEAD,
                }
                .data(),
            ),
            refused_with(OrderbookError::WindDownState),
            "publish_price_v4"
        );
        assert_eq!(
            run(
                administer(),
                crate::instruction::ResetPriceV4 {
                    market_id: ID,
                    price: MARK,
                    publish_time: DEAD,
                }
                .data(),
            ),
            refused_with(OrderbookError::WindDownState),
            "reset_price_v4"
        );
    }

    desk.root(|root| root.gates = WIND_DOWN | SESSIONS);
    let opened = desk.snapshot();
    refused(change_class(&desk, 0, DEAD), OrderbookError::WindDownState);
    assert_eq!(opened, desk.snapshot());
    assert_eq!(before[1..], opened[1..], "no refusal wrote a byte");
}

#[test]
fn with_bit_14_clear_no_start_runs_and_a_wind_down_already_started_still_settles() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.root(|root| root.gates = 0);
    let before = desk.snapshot();
    refused(desk.start(PRICE, DEAD), OrderbookError::FeatureGateClosed);
    refused(desk.settle(long), OrderbookError::WindDownState);
    refused(
        desk.settle_range(0, u16::MAX),
        OrderbookError::WindDownState,
    );
    assert_eq!(before, desk.snapshot());

    desk.root(|root| root.gates = WIND_DOWN);
    desk.start(PRICE, DEAD).unwrap();
    desk.root(|root| root.gates = 0);
    desk.settle(long).unwrap();
    assert_eq!(desk.base(long), 0);
    desk.settle_range(0, u16::MAX).unwrap();
    assert_eq!(desk.base(short), 0);
    assert_eq!((desk.open_interest(), desk.record().short_lots), (0, 0));
    assert_eq!(desk.status(), (STATUS_PAUSED, ORACLE_HEALTHY));
}

/// The exchange's own profit wait, which a zero setting waits.
const WAIT: i64 = 3_600;

/// `update_market_ext_v4` moving market 0 to `asset_class` at `now`.
fn change_class(desk: &Desk, asset_class: u8, now: i64) -> Result<()> {
    let accounts = UpdateMarketExtV4 {
        admin: Signer::try_from(leak(signer(ADMIN))).unwrap(),
        exchange: Account::try_from(leak(exchange_account(desk.exchange.clone()))).unwrap(),
        root4: unchecked(&desk.root4),
        market: unchecked(&desk.market),
        book: unchecked(&desk.book),
        price_feed: unchecked(&desk.price),
        market_ext: unchecked(&desk.ext),
        risk_page: unchecked(&desk.page),
    };
    let settings = MarketExtSettings {
        asset_class,
        base_micro_bp: 0,
        skew_max_micro_bp: 0,
        scale_atoms: 1_000_000_000,
        mult_ppm: 1_000_000,
    };
    update_market_ext(&accounts, ID, settings, now)
}

/// Writes market 0's row as `change` makes it, stamping nothing.
fn set_row(desk: &Desk, change: impl FnOnce(RiskRow) -> RiskRow) {
    put_row(&desk.page, ID, &change(desk.row()), 0, PageStamp::Off).unwrap();
}

#[test]
fn a_market_changes_group_only_while_its_row_has_no_incident_or_record() {
    let unsettled: [fn(RiskRow) -> RiskRow; 3] = [
        |row| RiskRow {
            oracle_health: ORACLE_DISLOCATED,
            incident_open: 1,
            ..row
        },
        |row| RiskRow {
            uncovered_shortfall: 1,
            ..row
        },
        |row| RiskRow {
            debt_waits: 1,
            ..row
        },
    ];
    for state in unsettled {
        let desk = Desk::new(false);
        desk.root(|root| root.gates = SESSIONS);
        set_row(&desk, state);
        let before = desk.snapshot();
        refused(
            change_class(&desk, STOCK, NOW + 10 * WAIT),
            OrderbookError::GroupChangeUnsettled,
        );
        assert_eq!(before, desk.snapshot(), "the refusal wrote no byte");
        change_class(&desk, 0, NOW).unwrap();
    }
}

#[test]
fn a_market_changes_group_once_its_profit_wait_has_passed() {
    let desk = Desk::new(false);
    desk.root(|root| root.gates = SESSIONS);
    let settled_at = NOW + 100;
    set_row(&desk, |row| RiskRow { settled_at, ..row });
    refused(
        change_class(&desk, STOCK, settled_at + WAIT - 1),
        OrderbookError::GroupChangeUnsettled,
    );
    change_class(&desk, STOCK, settled_at + WAIT).unwrap();
    assert_eq!(desk.row().asset_class, STOCK);
}

#[test]
fn group_change_is_refused_while_owing_is_set() {
    for session in [SESSION_CLOSED, SESSION_OPEN] {
        let desk = Desk::new(false);
        desk.root(|root| root.gates = SESSIONS);
        set_row(&desk, |row| RiskRow { session, ..row }.owed(NOW));
        let read_at = NOW + 1;
        assert_eq!(desk.row().may_act(read_at), session == SESSION_OPEN);
        refused(
            change_class(&desk, STOCK, NOW + 10 * WAIT),
            OrderbookError::GroupChangeUnsettled,
        );
        set_row(&desk, |row| RiskRow { owing: 0, ..row });
        change_class(&desk, STOCK, NOW + WAIT).unwrap();
    }
}

/// The body of `name` in `source`, up to the end of the item.
fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(name)
        .unwrap_or_else(|| panic!("{name} is missing"));
    let rest = &source[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

#[test]
fn the_settlements_settle_the_clock_first_and_count_the_house_seat_around_the_engine() {
    let source = include_str!("instructions/v4_wind_down.rs");
    let start = body_of(source, "pub(crate) fn start_wind_down(");
    assert!(start.find("settle_market(") < start.find("engine_start_wind_down("));
    let settled = body_of(source, "fn settled<");
    let order = [
        "settle_market(",
        "HouseCount::before(",
        "engine_settle_wound_down(",
        "house.moved(",
        "move_house(",
    ]
    .map(|call| {
        settled
            .find(call)
            .unwrap_or_else(|| panic!("settled never calls {call}"))
    });
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
}
