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
    deposit as engine_deposit, init_risk_page, move_isolated, place_order_under, set_margin_mode,
    start_clock, take_seat, Asset, BookHeader, Fills, FundingClock, Journal, JournalEntry,
    MinimumNotional, NewOrder, OrderType, Pool, Price, RiskRow, Side, Trader, Trading, WindDown,
    MAX_FILLS, ORACLE_HEALTHY, ORACLE_SETTLING, PLACE_JOURNAL_EXTRA_ENTRIES, STATUS_PAUSED,
};

use crate::errors::OrderbookError;
use crate::growth_tests::{
    account, bytes_of, exchange_account, ledger_of, live_exchange, refused_with, run, signer, write,
};
use crate::instructions::v4_funding::{update_market_ext, MarketExtData, MarketExtSettings};
use crate::instructions::v4_wind_down::{
    settle_wound_down, settle_wound_down_range, start_wind_down, SettleWoundDownV4, StartWindDownV4,
};
use crate::instructions::UpdateMarketExtV4;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::magicblock_oracle::{ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, PRICE_UPDATE_DISCRIMINATOR};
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
    put_row, refresh_row, RiskPageData, Root4Data, GROUP_CAPS, NEW_FUNDING, SESSIONS, SIZING,
    WIND_DOWN,
};

const ID: u8 = 0;
/// When the mark was last published, a multiple of the funding interval.
const NOW: i64 = 278 * 3_600;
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

/// The bound oracle account holding an observation published at `publish_time`.
fn observed(publish_time: i64) -> AccountInfo<'static> {
    let info = account(ORACLE, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false);
    write(&info, 0, &PRICE_UPDATE_DISCRIMINATOR);
    write(&info, 40, &[1]);
    write(&info, 41, &ORACLE.to_bytes());
    write(&info, 73, &100_000_000_000i64.to_le_bytes());
    write(&info, 89, &8i32.to_le_bytes());
    write(&info, 93, &publish_time.to_le_bytes());
    info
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
/// `MARK` published at `NOW`, bound to the oracle account `ORACLE`, which holds nothing
/// that can be read. Bit 14 is set and the dead feed limit is `DEAD_AFTER`. With `pool`
/// the pool is on, and the sidecar and the eight pages follow the risk page.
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
        put_row(&page, ID, &row, 0).unwrap();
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
            oracle: account(ORACLE, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false),
            ext: market_stamped::<MarketExtData>(ID, MarketExtData::LEN),
            page,
            pool,
        }
    }

    fn root(&self, change: impl FnOnce(&mut Root4Data)) {
        change(&mut load_mut::<Root4Data>(&self.root4, Scope::Global).unwrap());
    }

    fn mark(&self, price: u64) {
        load_mut::<PriceData>(&self.price, Scope::Market(ID))
            .unwrap()
            .price
            .price = price;
    }

    fn start_accounts(
        &self,
        admin: Pubkey,
        oracle: &AccountInfo<'static>,
    ) -> StartWindDownV4<'static> {
        StartWindDownV4 {
            admin: Signer::try_from(leak(signer(admin))).unwrap(),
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
        admin: Pubkey,
        oracle: &AccountInfo<'static>,
        price: u64,
        now: i64,
    ) -> Result<()> {
        start_wind_down(&self.start_accounts(admin, oracle), ID, price, now)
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
        }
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
        settle_wound_down_range(
            &self.settle_accounts(),
            &self.remaining(),
            ID,
            start,
            count,
            DEAD,
        )
    }

    fn pool_accounts(&self) -> Option<PoolAccounts<'_, 'static>> {
        let (sidecar, pages) = self.pool.split_first()?;
        Some(PoolAccounts::load_apart(sidecar, pages, MIN_SEATS).unwrap())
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
        refresh_row(&self.page, ID, 0, |row| {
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
    let desk = Desk::new(false);
    desk.root(|root| {
        root.gates = 0;
        root.market_ext_mask = 0;
    });
    let before = desk.snapshot();
    let stranger = Pubkey::new_from_array([0x55; 32]);
    let wrong_oracle = account(stranger, ORACLE_ID, ORIGINAL_PRICE_UPDATE_LEN, false, false);
    let early = DEAD - 1;
    let outside = MARK + 31;

    let attempt =
        |admin, oracle: &AccountInfo<'static>, price, now| desk.start_by(admin, oracle, price, now);
    refused(
        attempt(stranger, &wrong_oracle, outside, early),
        OrderbookError::FeatureGateClosed,
    );
    desk.root(|root| root.gates = WIND_DOWN);
    refused(
        attempt(stranger, &wrong_oracle, outside, early),
        OrderbookError::NotAdmin,
    );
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
    let mut desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.exchange.paused = true;
    desk.root(|root| {
        root.gates = 0;
        root.market_ext_mask = 0;
    });
    let before = desk.snapshot();
    let both = |desk: &Desk, error: OrderbookError| {
        refused(desk.settle(long), error);
        refused(desk.settle_range(0, u16::MAX), error);
    };
    both(&desk, OrderbookError::ExchangePaused);
    desk.exchange.paused = false;
    both(&desk, OrderbookError::FeatureGateClosed);
    desk.root(|root| root.gates = WIND_DOWN);
    both(&desk, OrderbookError::MarketExtMissing);
    desk.root(|root| root.market_ext_mask = 1);
    both(&desk, OrderbookError::WindDownState);
    assert_eq!(before[1..], desk.snapshot()[1..], "no refusal wrote a byte");

    desk.start(PRICE, DEAD).unwrap();
    desk.exchange.paused = true;
    let started = desk.snapshot();
    both(&desk, OrderbookError::ExchangePaused);
    assert_eq!(started, desk.snapshot());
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
    let accounts = UpdateMarketExtV4 {
        admin: Signer::try_from(leak(signer(ADMIN))).unwrap(),
        exchange: Account::try_from(leak(exchange())).unwrap(),
        root4: unchecked(&desk.root4),
        market: unchecked(&desk.market),
        book: unchecked(&desk.book),
        price_feed: unchecked(&desk.price),
        market_ext: unchecked(&desk.ext),
        risk_page: unchecked(&desk.page),
    };
    let settings = MarketExtSettings {
        asset_class: 0,
        base_micro_bp: 0,
        skew_max_micro_bp: 0,
        scale_atoms: 1_000_000_000,
        mult_ppm: 0,
    };
    refused(
        update_market_ext(&accounts, ID, settings, DEAD),
        OrderbookError::WindDownState,
    );
    assert_eq!(opened, desk.snapshot());
    assert_eq!(before[1..], opened[1..], "no refusal wrote a byte");
}

#[test]
fn with_bit_14_clear_no_wind_down_call_runs_or_writes_a_byte() {
    let desk = Desk::new(false);
    let long = desk.funded(1, FUNDS);
    let short = desk.funded(2, FUNDS);
    desk.trade((long, 1), (short, 2), LOTS);
    desk.root(|root| root.gates = 0);
    let before = desk.snapshot();
    refused(desk.start(PRICE, DEAD), OrderbookError::FeatureGateClosed);
    refused(desk.settle(long), OrderbookError::FeatureGateClosed);
    refused(
        desk.settle_range(0, u16::MAX),
        OrderbookError::FeatureGateClosed,
    );
    assert_eq!(before, desk.snapshot());

    desk.root(|root| root.gates = WIND_DOWN);
    desk.start(PRICE, DEAD).unwrap();
    desk.root(|root| root.gates = 0);
    let started = desk.snapshot();
    refused(desk.settle(long), OrderbookError::FeatureGateClosed);
    refused(
        desk.settle_range(0, u16::MAX),
        OrderbookError::FeatureGateClosed,
    );
    assert_eq!(started, desk.snapshot());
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
