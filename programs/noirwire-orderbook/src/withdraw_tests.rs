//! What `withdraw_v4` and `withdraw_by_key_v4` value a position at whose mark is not
//! fresh (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5, "Withdrawals,
//! as built"). While bit 9 `sessions` is clear no account is read for it and a closed
//! position whose feed is silent refuses every withdrawal, as before. While it is set the
//! market extensions named last are split off and checked by the loader, and the seat
//! takes out exactly what the rule allows, at the frozen mark or at the settlement price
//! of a wound-down market, with no byte written by a refusal. Both instructions share
//! `withdraw_next`; its cores run here on in-memory accounts, and the clock and the token
//! transfer stay the instructions' own.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    deposit as engine_deposit, init_risk_page, place_order_under, take_seat, Asset, BookHeader,
    Fills, Hold, Journal, JournalEntry, MinimumNotional, NewOrder, OrderType, Price, ProfitWait,
    RiskRow, Side, Trader, Trading, CLOSED_VALUATION_MAX, MAX_FILLS, ORACLE_SETTLING,
    PLACE_JOURNAL_EXTRA_ENTRIES, SESSION_CLOSED,
};

use crate::errors::OrderbookError;
use crate::growth_tests::{account, bytes_of, ledger_of, live_exchange, refused_with, write};
use crate::instructions::trader::{credit_view, debit_view_held, SeatPool};
use crate::instructions::v4_exits::{perp_rows, valued_hold, withdrawal_valuation};
use crate::instructions::v4_funding::MarketExtData;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::market::{env, MarketAccounts};
use crate::state::{BookData, Exchange, MarketData, PriceData, RollupAccount, ViewData, LAYOUT_V4};
use crate::trigger_tests::{global, market_stamped, perp_params, stamped};
use crate::v4::{put_row, RiskPageData, Root4Data, SESSIONS, WIND_DOWN};
use crate::view::unseat;

const ID: u8 = 0;
/// When the mark was last published, a multiple of the funding interval.
const NOW: i64 = 278 * 3_600;
/// The market closes 30 seconds after its last price, inside its 60 second price age.
const CLOSE: i64 = NOW + 30;
/// Ten minutes after the last price: the feed is silent.
const LATER: i64 = NOW + 600;
const ENTRY: u64 = 1_000;
/// The mark the market closed at.
const FROZEN: u64 = 1_100;
/// The price the market is wound down at.
const SETTLEMENT: u64 = 1_020;
const LOTS: u64 = 10;
const FUNDS: u64 = 10_000;
const ADMIN: Pubkey = Pubkey::new_from_array([0xAD; 32]);
const OWNER: [u8; 32] = [7; 32];
const OTHER: [u8; 32] = [9; 32];

/// Perp market 0 on the next layout, `perp_params` (initial margin 1,000 bps), with an
/// extension and its row on risk page 0. The view's seat holds `FUNDS` and bought `LOTS`
/// at `ENTRY`; the row then holds the mark `FROZEN` published at `NOW` and the session
/// closed at `CLOSE`.
struct Desk {
    exchange: Exchange,
    root4: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    page: AccountInfo<'static>,
    ext: AccountInfo<'static>,
    view: ViewData,
}

impl Desk {
    fn new(gates: u32) -> Desk {
        let mut exchange = Exchange {
            layout: LAYOUT_V4,
            perp_markets: 1,
            ..live_exchange(ADMIN)
        };
        exchange.quote.ok_until = i64::MAX;
        let root4 = global::<Root4Data>();
        {
            let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
            root.gates = gates;
            root.created_mask = 1;
            root.perp_mask = 1;
            root.market_ext_mask = 1;
        }
        let mut desk = Desk {
            exchange,
            root4,
            ledger: ledger_of(crate::state::MIN_SEATS),
            page: market_stamped::<RiskPageData>(0, RiskPageData::LEN),
            ext: market_stamped::<MarketExtData>(ID, MarketExtData::LEN),
            view: ViewData::zeroed(),
        };
        desk.view.owner = OWNER;
        unseat(&mut desk.view);
        desk.buy();
        init_risk_page(&mut desk.page.try_borrow_mut_data().unwrap(), 0).unwrap();
        desk.put_row(|row| row);
        desk
    }

    /// The view's seat takes `LOTS` at `ENTRY` from a seat that rests them.
    fn buy(&mut self) {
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
        load_mut::<PriceData>(&price, Scope::Market(ID))
            .unwrap()
            .price = Price {
            price: ENTRY,
            publish_time: NOW,
            accepted_at: NOW,
        };
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        credit_view(
            0,
            &mut self.view,
            &mut ledger.engine(),
            Asset::Collateral,
            FUNDS,
        )
        .unwrap();
        let other = take_seat(&mut ledger.engine(), &OTHER).unwrap();
        engine_deposit(&mut ledger.engine(), other, Asset::Collateral, 1_000_000).unwrap();
        let mut loaded = MarketAccounts::load(&market, &book, &price, ID).unwrap();
        let mut risk = crate::risk::RiskTable::next_layout();
        risk.set(ID, loaded.risk()).unwrap();
        let env = env(&self.exchange, NOW, &risk.markets);
        let mut place = |seat, owner: &[u8; 32], side, order_type| {
            let mut entries = vec![JournalEntry::zeroed(); MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES];
            place_order_under(
                &mut ledger.engine(),
                &mut loaded.as_engine(),
                &mut Journal::new(&mut entries),
                None,
                &env,
                Trader { seat, owner },
                &NewOrder {
                    side,
                    order_type,
                    price: ENTRY,
                    size: LOTS,
                    secret: [3; 16],
                    reduce_only: false,
                    expiry: 0,
                },
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                &mut Fills::new(),
            )
            .unwrap()
            .filled
        };
        place(other, &OTHER, Side::Ask, OrderType::Limit);
        let filled = place(
            self.view.seat,
            &OWNER,
            Side::Bid,
            OrderType::ImmediateOrCancel,
        );
        assert_eq!(filled, LOTS);
    }

    /// Writes market 0's row: the mark `FROZEN` published at `NOW` and the session closed
    /// at `CLOSE`, then `change`.
    fn put_row(&self, change: impl FnOnce(RiskRow) -> RiskRow) {
        let row = RiskRow::default()
            .mirrored(
                &perp_params(ID),
                &Price {
                    price: FROZEN,
                    publish_time: NOW,
                    accepted_at: NOW,
                },
                &BookHeader::zeroed(),
            )
            .unwrap();
        let closed = RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: CLOSE,
            ..row
        };
        put_row(&self.page, ID, &change(closed), 0).unwrap();
    }

    fn wind_down(&self) {
        load_mut::<MarketExtData>(&self.ext, Scope::Market(ID))
            .unwrap()
            .wind_down
            .price = SETTLEMENT;
        self.put_row(|row| RiskRow {
            oracle_health: ORACLE_SETTLING,
            incident_open: 1,
            ..row
        });
    }

    /// `withdraw_next`'s valuation and seat debit at `now`, under `base` as the loss
    /// bounds' hold, the risk pages and extensions named in `remaining`.
    fn withdraw(
        &mut self,
        now: i64,
        amount: u64,
        remaining: &[AccountInfo<'static>],
        base: Hold<'_>,
    ) -> Result<()> {
        let root = *load::<Root4Data>(&self.root4, Scope::Global)?;
        let (prices, pages) = withdrawal_valuation(&root, remaining)?;
        let risk = perp_rows(&self.root4, pages)?;
        let env = env(&self.exchange, now, &risk.markets);
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
        debit_view_held(
            &env,
            &mut self.view,
            &mut ledger.engine(),
            Asset::Collateral,
            amount,
            SeatPool::Off,
            &valued_hold(base, prices.as_deref()),
        )
    }

    /// `withdraw`, which must be refused with `error` and write no byte.
    fn refused(
        &mut self,
        now: i64,
        amount: u64,
        remaining: &[AccountInfo<'static>],
        base: Hold<'_>,
        error: OrderbookError,
    ) {
        let before = (bytes_of(&self.ledger), self.view);
        let result = self.withdraw(now, amount, remaining, base);
        assert_eq!(result.map_err(ProgramError::from), refused_with(error));
        assert_eq!(
            bytes_of(&self.ledger),
            before.0,
            "a refusal wrote the ledger"
        );
        assert_eq!(
            bytemuck::bytes_of(&self.view),
            bytemuck::bytes_of(&before.1),
            "a refusal wrote the view"
        );
    }

    fn collateral(&self) -> i64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[self.view.seat as usize]
            .collateral
    }

    /// The view's snapshot holds the seat as the ledger holds it.
    fn assert_view_mirrors_seat(&self) {
        let ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let seat = ledger.seats[self.view.seat as usize];
        assert_eq!(
            bytemuck::bytes_of(&self.view.snapshot.seat),
            bytemuck::bytes_of(&seat)
        );
    }
}

/// The profit wait with no principal limit and no wait: a hold that refuses nothing a
/// seat's collateral covers, so a settling market does not hold the withdrawal.
fn waiting(now: i64) -> Hold<'static> {
    Hold {
        profit_wait: Some(ProfitWait {
            principal: u64::MAX,
            wait: 0,
            last_unsettled: now,
        }),
        ..Hold::default()
    }
}

fn names(accounts: &[AccountInfo<'static>]) -> Vec<Pubkey> {
    accounts.iter().map(|account| *account.key).collect()
}

/// With bit 9 clear an extension named after the risk page stays among the risk pages,
/// and their loader refuses it as it refuses any account that is not the page it needs.
#[test]
fn with_bit_9_clear_no_extension_is_read_and_a_closed_silent_position_blocks_every_withdrawal() {
    let mut desk = Desk::new(WIND_DOWN);
    let named = [desk.page.clone(), desk.ext.clone()];
    let root = *load::<Root4Data>(&desk.root4, Scope::Global).unwrap();
    let (prices, rest) = withdrawal_valuation(&root, &named).unwrap();
    assert_eq!(prices, None);
    assert_eq!(
        names(rest),
        names(&named),
        "every account stays a risk page"
    );

    let page = [desk.page.clone()];
    desk.refused(LATER, 1, &page, Hold::default(), OrderbookError::StalePrice);
    desk.refused(LATER, 1, &page, waiting(LATER), OrderbookError::StalePrice);
    desk.wind_down();
    desk.refused(
        LATER,
        1,
        &named,
        waiting(LATER),
        OrderbookError::DuplicateMarket,
    );
    assert_eq!(desk.collateral(), FUNDS as i64);
}

#[test]
fn with_bit_9_set_the_extensions_named_last_are_split_off_and_checked_by_the_loader() {
    let desk = Desk::new(SESSIONS);
    let root = *load::<Root4Data>(&desk.root4, Scope::Global).unwrap();
    let read = |accounts: &[AccountInfo<'static>]| {
        withdrawal_valuation(&root, accounts)
            .map(|(prices, rest)| (prices, names(rest)))
            .map_err(ProgramError::from)
    };
    let page = desk.page.clone();
    let ext = desk.ext.clone();
    let pages = vec![*page.key];

    assert_eq!(
        read(core::slice::from_ref(&page)),
        Ok((Some(vec![]), pages.clone()))
    );
    assert_eq!(
        read(&[page.clone(), ext.clone()]),
        Ok((Some(vec![0]), pages.clone())),
        "a market not wound down gives no settlement price"
    );
    desk.wind_down();
    assert_eq!(
        read(&[page.clone(), ext.clone(), ext.clone()]),
        Ok((Some(vec![SETTLEMENT]), pages.clone()))
    );
    assert_eq!(
        read(&[ext.clone(), page.clone()]),
        Ok((Some(vec![]), vec![*ext.key, *page.key])),
        "an extension before a risk page is left for the risk page loader to refuse"
    );

    let elsewhere = stamped(
        MarketExtData::TAG,
        MarketExtData::SEED,
        &[1],
        ID,
        MarketExtData::LEN,
    );
    assert_eq!(
        read(&[page.clone(), elsewhere]).map(|_| ()),
        refused_with(OrderbookError::WrongDerivation)
    );
    let foreign = account(
        *ext.key,
        Pubkey::new_unique(),
        MarketExtData::LEN,
        false,
        false,
    );
    write(&foreign, 0, &bytes_of(&ext));
    assert_eq!(
        read(&[page, foreign]).map(|_| ()),
        refused_with(OrderbookError::WrongOwner)
    );
}

/// The seat bought 10 at 1,000 with 10,000 and the market closed at 1,100: its profit of
/// 1,000 counts as zero and its initial margin is 10% of 11,000, so 8,900 may leave.
#[test]
fn with_bit_9_set_a_closed_silent_position_lets_out_the_collateral_above_initial_margin_at_its_frozen_mark(
) {
    let mut desk = Desk::new(SESSIONS);
    let page = [desk.page.clone()];
    let last_second = CLOSE + CLOSED_VALUATION_MAX;
    desk.refused(
        last_second + 1,
        1,
        &page,
        Hold::default(),
        OrderbookError::StalePrice,
    );
    desk.refused(
        LATER,
        8_901,
        &page,
        Hold::default(),
        OrderbookError::InsufficientMargin,
    );
    desk.withdraw(last_second, 8_900, &page, Hold::default())
        .unwrap();
    assert_eq!(desk.collateral(), 1_100);
    desk.assert_view_mirrors_seat();
    desk.refused(
        LATER,
        1,
        &page,
        Hold::default(),
        OrderbookError::InsufficientMargin,
    );
}

/// Wound down at 1,020: the profit of 200 counts as zero and the initial margin is 10% of
/// 10,200, so 8,980 may leave, and only once the hold of the settling market is lifted.
#[test]
fn with_bit_9_set_a_wound_down_position_named_by_its_extension_is_valued_at_its_settlement_price() {
    let mut desk = Desk::new(SESSIONS);
    desk.wind_down();
    let page = [desk.page.clone()];
    let named = [desk.page.clone(), desk.ext.clone()];
    desk.refused(
        LATER,
        1,
        &named,
        Hold::default(),
        OrderbookError::OracleIncident,
    );
    desk.refused(LATER, 1, &page, waiting(LATER), OrderbookError::StalePrice);
    desk.refused(
        LATER,
        8_981,
        &named,
        waiting(LATER),
        OrderbookError::InsufficientMargin,
    );
    desk.withdraw(LATER, 8_980, &named, waiting(LATER)).unwrap();
    assert_eq!(desk.collateral(), 1_020);
    desk.assert_view_mirrors_seat();
}

/// Both instructions go through `withdraw_next`, which reads the valuation, and so checks
/// every extension named, before it splits the risk pages from the pool accounts and
/// before the loss bounds' hold is read.
#[test]
fn both_withdrawals_read_the_valuation_before_the_pages_and_the_hold() {
    let source = include_str!("instructions/v4_exits.rs");
    for name in ["pub fn withdraw_v4<", "pub fn withdraw_by_key_v4<"] {
        let body = &source[source.find(name).unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert!(body.contains("withdraw_next("), "{name}");
    }
    let next = &source[source.find("fn withdraw_next<").unwrap()..];
    let at = |call: &str| next.find(call).unwrap_or_else(|| panic!("{call}"));
    assert!(at("withdrawal_valuation(&root, remaining)") < at("split_remaining("));
    assert!(at("split_remaining(") < at("withdraw_loss("));
    assert!(at("withdraw_loss(") < at("valued_hold(loss.hold()"));
}
