//! What `withdraw_v4` and `withdraw_by_key_v4` value a position at whose mark is not
//! fresh (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5, "Withdrawals,
//! as built"). While bit 9 `sessions` is clear a closed position whose feed is silent
//! refuses every withdrawal, as before. While it is set the seat takes out exactly what
//! the rule allows, at the frozen mark or at the settlement price its wound-down market's
//! risk row holds, with no byte written by a refusal. No account beyond the risk pages and
//! the pool's is ever named, so one naming an extension is refused. Both instructions
//! share `withdraw_next`; its cores run here on in-memory accounts, and the clock and the
//! token transfer stay the instructions' own.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    deposit as engine_deposit, group_of, init_risk_page, place_order_under,
    principal_after_deposit, principal_after_withdrawal, principal_of, risk_page_header, risk_row,
    set_principal, set_wait_bits, take_seat, wait_bits_of, Asset, BookHeader, DebtMarks, Fills,
    Hold, Journal, JournalEntry, MinimumNotional, NewOrder, OrderType, Price, ProfitWait, RiskRow,
    Side, Trader, Trading, CLOSED_VALUATION_MAX, GROUPS, MAX_FILLS, ORACLE_SETTLING, OWING_LAPSE,
    PLACE_JOURNAL_EXTRA_ENTRIES, SESSION_CLOSED, SESSION_OPEN, STATUS_PAUSED,
};

use crate::errors::OrderbookError;
use crate::growth_tests::{
    account, bytes_of, exchange_account, ledger_of, live_exchange, refused_with, run, signer, write,
};
use crate::instructions::trader::{credit_view, debit_view_held, AssetKind, SeatPool};
use crate::instructions::trading::TransferInput;
use crate::instructions::v4_exits::{perp_rows, transfer_next, valued_hold};
use crate::instructions::v4_features::require_group_wait_may_open;
use crate::instructions::v4_funding::MarketExtData;
use crate::instructions::v4_liquidation::mark_debts;
use crate::instructions::v4_loss::{
    clear_insurance_spent, withdraw_loss, write_principal, WithdrawLoss, MIN_PROFIT_WAIT,
};
use crate::instructions::v4_seats::close_next_seat;
use crate::instructions::v4_treasury::require_fees_free;
use crate::instructions::v4_wind_down::wound_down_row;
use crate::loader::{load, load_mut, load_next_ledger_mut, Scope};
use crate::market::{env, MarketAccounts};
use crate::pool::{
    read_sidecar, sidecar_len, sidecar_rows, SidecarData, HOME_PAGES_ON, SIDECAR_SEED,
};
use crate::state::{
    BookData, Exchange, MarketData, PriceData, RollupAccount, TokenInfo, ViewData, LAYOUT_V4,
    MIN_SEATS, NO_SEAT, RELEASE_SEATS_PER_CALL, VIEW_SEED,
};
use crate::trigger_tests::{global, market_stamped, perp_params, stamped};
use crate::v4::{
    gates_allowed, put_row, refresh_row, with_prerequisites, PageStamp, RiskPageData, Root4Data,
    CORE4, GROUP_WAIT, PROFIT_WAIT, SESSIONS, WIND_DOWN,
};
use crate::view::{record_seat, unseat};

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
/// Every group's planned gap: the long is valued at `floor(1,100 * 7,500 / 10,000) = 825`.
const GAP: u16 = 2_500;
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
            root.gap_bps = [GAP; GROUPS];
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
        put_row(&self.page, ID, &change(closed), 0, PageStamp::Off).unwrap();
    }

    /// Market 0 wound down at `price` as `start_wind_down_v4` leaves it: its record holds
    /// the price, and its row the price as its mark, `wound_down` 1 and the seat's long
    /// still settling.
    fn wind_down(&self, price: u64) {
        load_mut::<MarketExtData>(&self.ext, Scope::Market(ID))
            .unwrap()
            .wind_down
            .price = price;
        self.put_row(|row| {
            wound_down_row(
                RiskRow {
                    oracle_health: ORACLE_SETTLING,
                    incident_open: 1,
                    ..row
                },
                price,
            )
        });
    }

    /// `withdraw_next`'s valuation and seat debit at `now`, under `base` as the loss
    /// bounds' hold with each market's group and planned gap as `withdraw_loss` reads them,
    /// the accounts named in `pages` read as the risk pages. The pool is off, so the loss
    /// bounds read neither the sidecar nor the view, and the ledger stands in for both.
    fn withdraw(
        &mut self,
        now: i64,
        amount: u64,
        pages: &[AccountInfo<'static>],
        base: Hold<'_>,
    ) -> Result<()> {
        let root = *load::<Root4Data>(&self.root4, Scope::Global)?;
        let sessions = root.require_open(SESSIONS).is_ok();
        let owner = Pubkey::new_from_array(OWNER);
        let loss = withdraw_loss(
            &root,
            pages,
            &self.ledger,
            &self.exchange,
            &self.ledger,
            &self.ledger,
            &owner,
            now,
        )?;
        let planned = loss.hold();
        let hold = Hold {
            groups: planned.groups,
            gap_bps: planned.gap_bps,
            ..base
        };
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
            &valued_hold(hold, sessions),
        )
    }

    /// `withdraw`, which must be refused with `error` and write no byte.
    fn refused(
        &mut self,
        now: i64,
        amount: u64,
        pages: &[AccountInfo<'static>],
        base: Hold<'_>,
        error: OrderbookError,
    ) {
        let before = (bytes_of(&self.ledger), self.view);
        let result = self.withdraw(now, amount, pages, base);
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
            scope: None,
        }),
        ..Hold::default()
    }
}

/// With bit 9 clear every position needs a fresh mark: a closed one whose feed is silent
/// refuses every withdrawal, and so does one on a wound-down market, whose settlement
/// price only bit 9 lets a withdrawal read.
#[test]
fn with_bit_9_clear_a_closed_silent_or_wound_down_position_blocks_every_withdrawal() {
    let mut desk = Desk::new(WIND_DOWN);
    let page = [desk.page.clone()];
    desk.refused(LATER, 1, &page, Hold::default(), OrderbookError::StalePrice);
    desk.refused(LATER, 1, &page, waiting(LATER), OrderbookError::StalePrice);
    desk.wind_down(SETTLEMENT);
    desk.refused(LATER, 1, &page, waiting(LATER), OrderbookError::StalePrice);
    assert_eq!(desk.collateral(), FUNDS as i64);
}

/// The seat bought 10 at 1,000 with 10,000 and the market closed at 1,100: valued at the
/// lower edge of its group's planned gap, 825, it loses 1,750 there, its profit counts as
/// zero and its initial margin is 10% of 11,000, so 7,150 may leave, with the sizing bit
/// and the group caps clear.
#[test]
fn with_bit_9_set_a_closed_silent_position_lets_out_what_survives_its_groups_planned_gap() {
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
        7_151,
        &page,
        Hold::default(),
        OrderbookError::InsufficientMargin,
    );
    desk.withdraw(last_second, 7_150, &page, Hold::default())
        .unwrap();
    assert_eq!(desk.collateral(), 2_850);
    desk.assert_view_mirrors_seat();
    desk.refused(
        LATER,
        1,
        &page,
        Hold::default(),
        OrderbookError::InsufficientMargin,
    );
}

/// Under `gates`, market 0 wound down at `price` and named by nothing but its risk page:
/// the settling market's hold refuses every withdrawal, and once it is lifted exactly
/// `most` may leave.
fn lets_out_at_its_settlement_price(gates: u32, price: u64, most: u64) {
    let mut desk = Desk::new(gates);
    desk.wind_down(price);
    let page = [desk.page.clone()];
    desk.refused(
        LATER,
        1,
        &page,
        Hold::default(),
        OrderbookError::OracleIncident,
    );
    desk.refused(
        LATER,
        most + 1,
        &page,
        waiting(LATER),
        OrderbookError::InsufficientMargin,
    );
    desk.withdraw(LATER, most, &page, waiting(LATER)).unwrap();
    assert_eq!(desk.collateral(), (FUNDS - most) as i64);
    desk.assert_view_mirrors_seat();
}

/// Wound down at 1,020: the profit of 200 counts as zero and the initial margin is 10% of
/// 10,200, so 8,980 may leave, and only once the hold of the settling market is lifted.
#[test]
fn with_bit_9_set_a_wound_down_winner_is_valued_at_its_settlement_price() {
    lets_out_at_its_settlement_price(SESSIONS, SETTLEMENT, 8_980);
}

/// The price a market is wound down at below the 1,000 the seat paid: a loss of 1,000.
const LOSING: u64 = 900;

/// Wound down at 900, with bits 9 and 12 set: the row's settlement price values the long,
/// its loss of 1,000 counted in full, and its initial margin is 10% of 9,000, so 8,100 may
/// leave once the settling market's hold is lifted.
#[test]
fn a_withdrawal_naming_no_extension_values_a_wound_down_leg_at_its_settlement_price() {
    lets_out_at_its_settlement_price(SESSIONS | WAITING, LOSING, 8_100);
}

/// The settlement price is read from the row, never from a named account: a withdrawal
/// that names the wound-down market's extension after its risk page, or before it, is
/// refused by the risk page loader whatever bit 9 says, and writes nothing.
#[test]
fn a_withdrawal_naming_an_extension_is_refused() {
    for gates in [WIND_DOWN, SESSIONS] {
        let mut desk = Desk::new(gates);
        desk.wind_down(SETTLEMENT);
        let (page, ext) = (desk.page.clone(), desk.ext.clone());
        desk.refused(
            LATER,
            1,
            &[page.clone(), ext.clone()],
            waiting(LATER),
            OrderbookError::DuplicateMarket,
        );
        desk.refused(
            LATER,
            1,
            &[ext, page],
            waiting(LATER),
            OrderbookError::WrongKind,
        );
        assert_eq!(desk.collateral(), FUNDS as i64, "gates {gates:#x}");
    }
}

/// Wound down inside the price age its row holds, the mark is still never fresh: with bit 9
/// clear a seat holding the leg takes nothing out, and nothing is written.
#[test]
fn a_wound_down_leg_inside_its_price_age_still_blocks_a_bit_9_clear_withdrawal() {
    let mut desk = Desk::new(WIND_DOWN | WAITING);
    desk.put_row(|row| {
        wound_down_row(
            RiskRow {
                max_price_age: 86_400,
                oracle_health: ORACLE_SETTLING,
                incident_open: 1,
                ..row
            },
            SETTLEMENT,
        )
    });
    let page = [desk.page.clone()];
    desk.refused(
        LATER,
        9_180,
        &page,
        waiting(LATER),
        OrderbookError::StalePrice,
    );
}

/// What each move between balances moves.
const MOVED: u64 = 4_000;
/// The spot token of the collateral mint.
const SPOT: u8 = 0;
/// What the profit wait needs, with the core switch.
const WAITING: u32 = CORE4 | with_prerequisites(PROFIT_WAIT);

impl Desk {
    /// Turns the pool on, registers the collateral mint as spot token `SPOT`, and returns
    /// the sidecar, writable, with the seat's principal at `FUNDS`, all it paid in.
    fn pool_on(&mut self) -> AccountInfo<'static> {
        load_mut::<Root4Data>(&self.root4, Scope::Global)
            .unwrap()
            .home_pages = HOME_PAGES_ON;
        self.register_spot();
        let sidecar = stamped(
            SidecarData::TAG,
            SIDECAR_SEED,
            &[],
            0,
            sidecar_len(MIN_SEATS).unwrap(),
        );
        let seats = u32::try_from(MIN_SEATS).unwrap();
        write(&sidecar, 16, &seats.to_le_bytes());
        write(&sidecar, 20, &seats.to_le_bytes());
        let mut data = sidecar.try_borrow_mut_data().unwrap();
        set_principal(&mut data[SidecarData::LEN..], self.view.seat, FUNDS).unwrap();
        drop(data);
        sidecar
    }

    fn principal(&self, sidecar: &AccountInfo) -> u64 {
        principal_of(&bytes_of(sidecar)[SidecarData::LEN..], self.view.seat).unwrap()
    }

    fn spot(&self) -> u64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[self.view.seat as usize]
            .spot[usize::from(SPOT)]
        .available
    }

    /// `transfer_next` at `now`, the risk pages and pool accounts named in `remaining`.
    fn transfer(
        &mut self,
        now: i64,
        to_collateral: bool,
        amount: u64,
        remaining: &[AccountInfo<'static>],
    ) -> Result<()> {
        transfer_next(
            &self.exchange,
            &self.root4,
            &self.ledger,
            &mut self.view,
            &OWNER,
            now,
            remaining,
            0,
            TransferInput {
                to_collateral,
                spot_token: SPOT,
                amount,
            },
        )
    }

    /// `transfer`, which must be refused with `error` and write no byte.
    fn transfer_refused(
        &mut self,
        to_collateral: bool,
        remaining: &[AccountInfo<'static>],
        error: OrderbookError,
    ) {
        let sidecar = remaining.last().map(bytes_of);
        let before = (bytes_of(&self.ledger), self.view);
        let result = self.transfer(NOW, to_collateral, MOVED, remaining);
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
        assert_eq!(
            remaining.last().map(bytes_of),
            sidecar,
            "a refusal wrote the sidecar"
        );
    }

    /// Profit waits: market 0 was last seen unsettled at `NOW`.
    fn open_the_wait(&self) {
        self.put_row(|row| RiskRow {
            settled_at: NOW,
            ..row
        });
    }
}

pub(crate) fn read_only(account: &AccountInfo<'static>) -> AccountInfo<'static> {
    let mut named = account.clone();
    named.is_writable = false;
    named
}

/// A seat that moves collateral to its spot balance, where nothing holds it, takes that
/// much off what it has paid in, exactly as a collateral withdrawal would, so a later wait
/// holds every atom above what is left; while profit waits the move is refused.
#[test]
fn a_move_from_collateral_to_spot_lowers_the_principal_the_wait_reads() {
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let page = desk.page.clone();
    desk.transfer_refused(
        false,
        core::slice::from_ref(&page),
        OrderbookError::PrincipalUnnamed,
    );
    desk.transfer_refused(
        false,
        &[page.clone(), read_only(&sidecar)],
        OrderbookError::PrincipalUnnamed,
    );

    desk.transfer(NOW, false, MOVED, &[page.clone(), sidecar.clone()])
        .unwrap();
    assert_eq!(desk.collateral(), (FUNDS - MOVED) as i64);
    assert_eq!(desk.spot(), MOVED);
    assert_eq!(
        desk.principal(&sidecar),
        principal_after_withdrawal(FUNDS, FUNDS as i64, MOVED)
    );
    assert_eq!(desk.principal(&sidecar), FUNDS - MOVED);
    desk.assert_view_mirrors_seat();

    desk.open_the_wait();
    desk.transfer_refused(
        false,
        &[page, sidecar.clone()],
        OrderbookError::ProfitWaiting,
    );
}

/// A move back into collateral is a spot withdrawal, never held, then a collateral deposit:
/// it raises the principal as that deposit would, profit wait or not.
#[test]
fn a_move_from_spot_to_collateral_raises_the_principal_as_a_deposit_does() {
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let page = desk.page.clone();
    desk.transfer(NOW, false, MOVED, &[page.clone(), sidecar.clone()])
        .unwrap();
    desk.open_the_wait();
    desk.transfer_refused(
        true,
        core::slice::from_ref(&page),
        OrderbookError::PrincipalUnnamed,
    );

    desk.transfer(NOW, true, MOVED, &[page, sidecar.clone()])
        .unwrap();
    assert_eq!(desk.collateral(), FUNDS as i64);
    assert_eq!(desk.spot(), 0);
    assert_eq!(
        desk.principal(&sidecar),
        principal_after_deposit(FUNDS - MOVED, (FUNDS - MOVED) as i64, MOVED)
    );
    assert_eq!(desk.principal(&sidecar), FUNDS);
    desk.assert_view_mirrors_seat();
}

impl Desk {
    /// Registers the collateral mint as spot token `SPOT`, as a move between balances needs.
    fn register_spot(&mut self) {
        self.exchange.tokens[usize::from(SPOT)] = TokenInfo {
            mint: Pubkey::new_unique(),
            custody: Pubkey::new_unique(),
            ..TokenInfo::default()
        };
        self.exchange.collateral_token = SPOT;
    }
}

/// Before the pool is on there is no principal: a move names no sidecar and writes none.
#[test]
fn before_the_pool_is_on_a_move_names_no_sidecar() {
    let mut desk = Desk::new(WAITING);
    desk.register_spot();
    let page = [desk.page.clone()];
    desk.transfer(NOW, false, MOVED, &page).unwrap();
    desk.transfer(NOW, true, MOVED, &page).unwrap();
    assert_eq!(desk.collateral(), FUNDS as i64);
}

/// A move out of collateral values no frozen mark, whatever bit 9 says: with the closed
/// market's feed silent it is refused as stale, where a withdrawal of the same amount
/// passes at the edge of the group's planned gap.
#[test]
fn with_bit_9_set_a_move_out_of_collateral_still_needs_every_mark_fresh() {
    let mut desk = Desk::new(SESSIONS);
    desk.register_spot();
    let page = [desk.page.clone()];
    let before = bytes_of(&desk.ledger);
    assert_eq!(
        desk.transfer(LATER, false, MOVED, &page)
            .map_err(ProgramError::from),
        refused_with(OrderbookError::StalePrice)
    );
    assert_eq!(bytes_of(&desk.ledger), before);
    desk.withdraw(LATER, MOVED, &page, Hold::default()).unwrap();
}

impl Desk {
    /// The seat's view as the account a withdrawal names.
    fn view_account(&self) -> AccountInfo<'static> {
        view_account_of(&self.view)
    }
}

/// `view` as the account a withdrawal names, at the address its owner derives.
fn view_account_of(view: &ViewData) -> AccountInfo<'static> {
    let owner = Pubkey::new_from_array(view.owner);
    let info = stamped(ViewData::TAG, VIEW_SEED, owner.as_ref(), 0, ViewData::LEN);
    *load_mut::<ViewData>(&info, Scope::Owner(&owner)).unwrap() = *view;
    info
}

/// A spot withdrawal that keeps its seat never reads the principal and writes nothing to
/// the sidecar, so under the profit wait the hold is read and the principal written back
/// with the sidecar named read only; the collateral withdrawal that lowers the principal
/// after it still needs it writable.
#[test]
fn a_spot_withdrawal_under_the_profit_wait_reads_the_sidecar_read_only() {
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let named = read_only(&sidecar);
    let root = *load::<Root4Data>(&desk.root4, Scope::Global).unwrap();
    let owner = Pubkey::new_from_array(OWNER);
    let before = bytes_of(&sidecar);
    let loss = withdraw_loss(
        &root,
        &[desk.page.clone()],
        &named,
        &desk.exchange,
        &desk.ledger,
        &desk.view_account(),
        &owner,
        NOW,
    )
    .unwrap();
    assert!(loss.hold().profit_wait.is_some(), "the wait is read");
    loss.after_payout(&named, &desk.ledger, &desk.exchange, SPOT_ASSET, 1)
        .unwrap();
    assert_eq!(
        loss.after_payout(
            &named,
            &desk.ledger,
            &desk.exchange,
            AssetKind::Collateral,
            1
        )
        .map_err(ProgramError::from),
        refused_with(OrderbookError::PrincipalUnnamed)
    );
    assert_eq!(bytes_of(&sidecar), before);
}

/// Spot token `SPOT` as a withdrawal names it.
const SPOT_ASSET: AssetKind = AssetKind::Spot { token: SPOT };

/// The engine's account of `PrincipalUnnamed` says what the program's message says.
#[test]
fn the_engine_describes_the_unnamed_principal_as_the_program_states_it() {
    let program = include_str!("errors.rs");
    let engine = include_str!("../../../crates/engine/src/error.rs");
    let described = |source: &str, before: &str| {
        let line = source[..source.find(before).unwrap()]
            .lines()
            .last()
            .unwrap();
        let line = line.trim();
        line.trim_start_matches("#[msg(\"")
            .trim_start_matches("/// ")
            .trim_end_matches("\")]")
            .trim_end_matches('.')
            .to_owned()
    };
    assert_eq!(
        described(engine, "    PrincipalUnnamed = 313,"),
        described(program, "    PrincipalUnnamed = 313,")
    );
}

/// Both instructions go through `withdraw_next`, which splits the remaining accounts it is
/// given, all of them, into the risk pages and the pool accounts, reads the loss bounds'
/// hold, and only then turns the valuation marks on as bit 9 says.
#[test]
fn both_withdrawals_split_every_account_named_before_the_hold() {
    let source = include_str!("instructions/v4_exits.rs");
    for name in ["pub fn withdraw_v4<", "pub fn withdraw_by_key_v4<"] {
        let body = &source[source.find(name).unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert!(body.contains("withdraw_next("), "{name}");
    }
    let next = &source[source.find("fn withdraw_next<").unwrap()..];
    let next = &next[..next.find("\n}\n").unwrap()];
    let at = |call: &str| next.find(call).unwrap_or_else(|| panic!("{call}"));
    assert!(at("split_remaining(remaining, home_pages)") < at("withdraw_loss("));
    assert!(at("withdraw_loss(") < at("valued_hold(loss.hold(), sessions)"));
    assert!(at("withdraw_core(") < at("loss.after_payout("));
    assert!(!next.contains("MarketExtData"), "no extension is read");
}

/// The owner who pays in, loses everything and gives the seat back.
const LEAVER: [u8; 32] = [5; 32];
/// The owner the seat goes to next.
const NEXT: [u8; 32] = [6; 32];
/// What reaches the next owner's collateral with no payment, as a vault claim credits it.
const CLAIMED: u64 = 3_000;

impl Desk {
    /// A seat for `LEAVER` that paid `FUNDS` into collateral, which raised its principal,
    /// and then lost all of it.
    fn ruined_seat(&self, sidecar: &AccountInfo<'static>) -> u32 {
        let mut view = ViewData::zeroed();
        view.owner = LEAVER;
        unseat(&mut view);
        {
            let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
            credit_view(0, &mut view, &mut ledger.engine(), Asset::Collateral, FUNDS).unwrap();
        }
        write_principal(
            sidecar,
            &self.exchange,
            &self.ledger,
            view.seat,
            FUNDS,
            true,
        )
        .unwrap();
        assert_eq!(
            principal_of(&bytes_of(sidecar)[SidecarData::LEN..], view.seat),
            Ok(FUNDS)
        );
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[view.seat as usize]
            .collateral = 0;
        view.seat
    }

    /// `close_trader_v4`'s work on `LEAVER`'s seat, the sidecar named as `sidecar`.
    fn close_ruined(&self, seat: u32, sidecar: &AccountInfo<'static>) -> Result<()> {
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
        close_next_seat(
            true,
            sidecar,
            &mut ledger.engine(),
            Trader {
                seat,
                owner: &LEAVER,
            },
        )
    }

    /// `release_empty_seats_v4` over the whole table, run as the instruction.
    fn sweep(&self, sidecar: &AccountInfo<'static>) {
        let caller = account(
            Pubkey::new_unique(),
            anchor_lang::system_program::ID,
            0,
            true,
            true,
        );
        let accounts = vec![
            caller,
            exchange_account(self.exchange.clone()),
            self.root4.clone(),
            self.ledger.clone(),
            sidecar.clone(),
        ];
        let data = crate::instruction::ReleaseEmptySeatsV4 {
            start: 0,
            count: RELEASE_SEATS_PER_CALL,
        }
        .data();
        assert_eq!(run(accounts, data), Ok(()));
    }

    /// `NEXT` takes the free seat with no payment, as `set_seat_access_v4` takes one, and
    /// `CLAIMED` reaches its collateral with no principal written, as `vault_claim_v4`
    /// credits it. Returns its view.
    fn next_owner_without_a_payment(&self) -> ViewData {
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let mut seats = ledger.engine();
        let seat = take_seat(&mut seats, &NEXT).unwrap();
        engine_deposit(&mut seats, seat, Asset::Collateral, CLAIMED).unwrap();
        let mut view = ViewData::zeroed();
        view.owner = NEXT;
        record_seat(&mut view, seat, &seats.seats[seat as usize]);
        view
    }

    /// The next owner's collateral withdrawal of `amount` at `now`, under the hold
    /// `withdraw_loss` reads from the sidecar and the risk page.
    fn next_withdrawal(
        &self,
        view: &mut ViewData,
        sidecar: &AccountInfo<'static>,
        amount: u64,
        now: i64,
    ) -> Result<()> {
        self.next_debit(view, sidecar, amount, now).map(drop)
    }

    /// `next_withdrawal` with the principal and the wait bits written back after it, as
    /// `withdraw_next` writes them.
    fn next_payout(
        &self,
        view: &mut ViewData,
        sidecar: &AccountInfo<'static>,
        amount: u64,
        now: i64,
    ) -> Result<()> {
        self.next_debit(view, sidecar, amount, now)?.after_payout(
            sidecar,
            &self.ledger,
            &self.exchange,
            AssetKind::Collateral,
            amount,
        )
    }

    /// `next_withdrawal`, answering the loss bounds it read.
    fn next_debit(
        &self,
        view: &mut ViewData,
        sidecar: &AccountInfo<'static>,
        amount: u64,
        now: i64,
    ) -> Result<WithdrawLoss> {
        let root = *load::<Root4Data>(&self.root4, Scope::Global)?;
        let pages = [self.page.clone()];
        let loss = withdraw_loss(
            &root,
            &pages,
            sidecar,
            &self.exchange,
            &self.ledger,
            &view_account_of(view),
            &Pubkey::new_from_array(NEXT),
            now,
        )?;
        let risk = perp_rows(&self.root4, &pages)?;
        let env = env(&self.exchange, now, &risk.markets);
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
        debit_view_held(
            &env,
            view,
            &mut ledger.engine(),
            Asset::Collateral,
            amount,
            SeatPool::Off,
            &loss.hold(),
        )?;
        Ok(loss)
    }
}

/// The calls of the next layout that give a seat back, and no other does: the engine's
/// release is reached only through `close_seat` and `release_if_empty`, and the program
/// reaches those only from these, the withdrawal's two instructions sharing one path.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GiveBack {
    Close,
    Sweep,
    CollateralWithdrawal,
    SpotWithdrawal,
}

/// What `LEAVER` keeps in the seat, and takes out of it, to give it back by a withdrawal.
const LEFT: u64 = 1_000;

impl Desk {
    /// `LEAVER`'s ruined seat, holding `LEFT` of collateral or of spot token `SPOT` for a
    /// withdrawal that gives it back, a spot payment writing no principal.
    fn leaving_seat(&self, way: GiveBack, sidecar: &AccountInfo<'static>) -> u32 {
        let seat = self.ruined_seat(sidecar);
        let left = match way {
            GiveBack::Close | GiveBack::Sweep => return seat,
            GiveBack::CollateralWithdrawal => Asset::Collateral,
            GiveBack::SpotWithdrawal => Asset::Spot(SPOT),
        };
        let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        engine_deposit(&mut ledger.engine(), seat, left, LEFT).unwrap();
        seat
    }

    /// `LEAVER`'s seat given back `way`, the sidecar named as `sidecar`.
    fn give_back(&self, way: GiveBack, seat: u32, sidecar: &AccountInfo<'static>) -> Result<()> {
        match way {
            GiveBack::Close => self.close_ruined(seat, sidecar),
            GiveBack::Sweep => {
                self.sweep(sidecar);
                Ok(())
            }
            GiveBack::CollateralWithdrawal => {
                self.leaver_withdrawal(seat, sidecar, AssetKind::Collateral)
            }
            GiveBack::SpotWithdrawal => self.leaver_withdrawal(seat, sidecar, SPOT_ASSET),
        }
    }

    /// `withdraw_next`'s work on `LEAVER`'s seat at `NOW` once the pool is on, naming no
    /// pool page: all `LEFT` of `asset` taken out, the seat's lists read from `sidecar`,
    /// then the principal written back as the instruction writes it.
    fn leaver_withdrawal(
        &self,
        seat: u32,
        sidecar: &AccountInfo<'static>,
        asset: AssetKind,
    ) -> Result<()> {
        let mut view = ViewData::zeroed();
        view.owner = LEAVER;
        {
            let ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
            record_seat(&mut view, seat, &ledger.seats[seat as usize]);
        }
        let root = *load::<Root4Data>(&self.root4, Scope::Global)?;
        let pages = [self.page.clone()];
        let loss = withdraw_loss(
            &root,
            &pages,
            sidecar,
            &self.exchange,
            &self.ledger,
            &view_account_of(&view),
            &Pubkey::new_from_array(LEAVER),
            NOW,
        )?;
        let risk = perp_rows(&self.root4, &pages)?;
        let env = env(&self.exchange, NOW, &risk.markets);
        {
            let data = read_sidecar(sidecar, MIN_SEATS)?;
            let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
            debit_view_held(
                &env,
                &mut view,
                &mut ledger.engine(),
                asset.resolve(&self.exchange).1,
                LEFT,
                SeatPool::Lists(sidecar_rows(&data)?),
                &loss.hold(),
            )?;
        }
        assert_eq!(view.seat, NO_SEAT, "the withdrawal gave the seat back");
        loss.after_payout(sidecar, &self.ledger, &self.exchange, asset, LEFT)
    }
}

/// A seat whose collateral a loss took to zero once kept the principal its owner paid in
/// when given back, and an owner who took it next with no payment, credited by a call that
/// writes no principal, could take that much out while profit waits. However the seat is
/// given back, by `close_trader_v4`, by `release_empty_seats_v4` or by a withdrawal of
/// either asset that empties it, it now starts from nothing: the next owner's profit waits
/// for every atom. A call that gives a seat back with the sidecar named read only is
/// refused.
#[test]
fn a_seat_given_back_leaves_its_next_owner_no_principal_to_take_while_profit_waits() {
    for way in [
        GiveBack::Close,
        GiveBack::Sweep,
        GiveBack::CollateralWithdrawal,
        GiveBack::SpotWithdrawal,
    ] {
        if way != GiveBack::Sweep {
            let mut desk = Desk::new(WAITING);
            let sidecar = desk.pool_on();
            let seat = desk.leaving_seat(way, &sidecar);
            let before = (bytes_of(&desk.ledger), bytes_of(&sidecar));
            assert_eq!(
                desk.give_back(way, seat, &read_only(&sidecar))
                    .map_err(ProgramError::from),
                refused_with(OrderbookError::PrincipalUnnamed),
                "{way:?}"
            );
            assert_eq!(bytes_of(&sidecar), before.1, "{way:?} wrote the sidecar");
            if way == GiveBack::Close {
                assert_eq!(bytes_of(&desk.ledger), before.0, "a refused close wrote");
            }
        }

        let mut desk = Desk::new(WAITING);
        let sidecar = desk.pool_on();
        let seat = desk.leaving_seat(way, &sidecar);
        desk.give_back(way, seat, &sidecar).unwrap();
        assert_eq!(
            principal_of(&bytes_of(&sidecar)[SidecarData::LEN..], seat),
            Ok(0),
            "given back: {way:?}"
        );
        assert_eq!(
            desk.principal(&sidecar),
            FUNDS,
            "a seat kept keeps its principal"
        );

        let mut next = desk.next_owner_without_a_payment();
        assert_eq!(next.seat, seat, "the seat given back is the next one taken");
        desk.open_the_wait();
        assert_eq!(
            desk.next_withdrawal(&mut next, &sidecar, 1, NOW)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "given back: {way:?}"
        );
    }
}

/// The marks of a takeover that left a debt on market 0 where its mark may not act.
const DEBT_WAITING: DebtMarks = DebtMarks {
    debt_waits: 1,
    owing: 0,
};

/// A takeover left a debt on market 0 while it could still take a leg there.
const OWED: DebtMarks = DebtMarks {
    debt_waits: 0,
    owing: 1,
};

impl Desk {
    /// Market 0's row as it stands.
    fn row(&self) -> RiskRow {
        risk_row(&bytes_of(&self.page), ID).unwrap()
    }

    /// The row's feed published at `publish_time` and nothing else, written without the
    /// stamp, as the syncs of an acting market leave it.
    fn published(&self, publish_time: i64) {
        let row = RiskRow {
            publish_time,
            ..self.row()
        };
        put_row(&self.page, ID, &row, publish_time, PageStamp::Off).unwrap();
    }
}

/// A takeover took part of a bankrupt target's position just before the market closed: the
/// row holds `owing`, which holds profit while the mark may not act, read at the moment
/// with no write, through the close and until the wait has run from the open. Once the
/// market has acted for `OWING_LAPSE` the flag lapses and profit leaves. A mark whose page
/// is named read only is refused and writes nothing.
#[test]
fn a_partial_takeover_then_a_close_still_holds_profit_until_the_rest_is_taken() {
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    const CLOSE_AT: i64 = LATER + WAIT + 100;
    const OPEN: i64 = CLOSE_AT + 2 * 86_400;
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let mut next = desk.next_owner_without_a_payment();
    let waits = |desk: &Desk, next: &mut ViewData, now: i64| {
        assert_eq!(
            desk.next_withdrawal(next, &sidecar, 1, now)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "at {now}"
        );
    };
    desk.put_row(|row| RiskRow {
        session: SESSION_OPEN,
        publish_time: LATER,
        ..row
    });
    desk.next_withdrawal(&mut next, &sidecar, 1, LATER).unwrap();

    let before = bytes_of(&desk.page);
    assert_eq!(
        mark_debts(&[read_only(&desk.page)], LATER, PageStamp::Off, OWED)
            .map_err(ProgramError::from),
        refused_with(OrderbookError::DebtMarkUnnamed)
    );
    assert_eq!(
        bytes_of(&desk.page),
        before,
        "a refused mark wrote the page"
    );
    mark_debts(
        core::slice::from_ref(&desk.page),
        LATER,
        PageStamp::Off,
        OWED,
    )
    .unwrap();
    assert_eq!((desk.row().owing, desk.row().settled_at), (1, LATER));

    desk.published(LATER + WAIT - 10);
    waits(&desk, &mut next, LATER + WAIT + 61);

    refresh_row(&desk.page, ID, CLOSE_AT, PageStamp::Off, |row| {
        Ok(RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: CLOSE_AT,
            ..row
        })
    })
    .unwrap();
    assert_eq!((desk.row().owing, desk.row().settled_at), (1, CLOSE_AT));
    waits(&desk, &mut next, CLOSE_AT + WAIT + 86_400);

    refresh_row(&desk.page, ID, OPEN, PageStamp::Off, |row| {
        Ok(RiskRow {
            session: SESSION_OPEN,
            session_changed_at: OPEN,
            publish_time: OPEN,
            ..row
        })
    })
    .unwrap();
    assert_eq!((desk.row().owing, desk.row().settled_at), (1, OPEN));
    waits(&desk, &mut next, OPEN + 30);

    desk.published(OPEN + OWING_LAPSE - 10);
    refresh_row(&desk.page, ID, OPEN + OWING_LAPSE, PageStamp::Off, |row| {
        Ok(RiskRow {
            publish_time: OPEN + OWING_LAPSE,
            ..row
        })
    })
    .unwrap();
    assert_eq!((desk.row().owing, desk.row().settled_at), (0, OPEN));
    desk.next_withdrawal(&mut next, &sidecar, 1, OPEN + WAIT)
        .unwrap();
}

/// A takeover left a debt on market 0 while it is closed, which no liquidation records
/// before a takeover may act: `mark_debts` marks its row, and a seat whose collateral is
/// all profit cannot take any of it out, however long the market stays closed. An open
/// while the feed is still silent keeps the mark, since no takeover may act yet. The first
/// fresh price turns it into `owing`: the profit waits the wait from that price, and while
/// the feed is silent again it still waits, then leaves once the feed publishes. A mark
/// whose page is named read only is refused and writes nothing.
#[test]
fn a_debt_left_on_a_closed_market_holds_profit_until_the_wait_after_its_first_fresh_mark() {
    const WEEK_LATER: i64 = CLOSE + 8 * 24 * 3_600;
    const FRESH: i64 = WEEK_LATER + 3_600;
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let mut next = desk.next_owner_without_a_payment();
    desk.next_withdrawal(&mut next, &sidecar, 1, LATER).unwrap();

    let before = bytes_of(&desk.page);
    assert_eq!(
        mark_debts(
            &[read_only(&desk.page)],
            LATER,
            PageStamp::Off,
            DEBT_WAITING
        )
        .map_err(ProgramError::from),
        refused_with(OrderbookError::DebtMarkUnnamed)
    );
    assert_eq!(
        bytes_of(&desk.page),
        before,
        "a refused mark wrote the page"
    );
    mark_debts(
        core::slice::from_ref(&desk.page),
        LATER,
        PageStamp::Off,
        DEBT_WAITING,
    )
    .unwrap();
    let marked = risk_row(&bytes_of(&desk.page), ID).unwrap();
    assert_eq!((marked.debt_waits, marked.settled_at), (1, LATER));
    for now in [LATER, WEEK_LATER] {
        assert_eq!(
            desk.next_withdrawal(&mut next, &sidecar, 1, now)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "at {now}"
        );
    }

    refresh_row(&desk.page, ID, WEEK_LATER, PageStamp::Off, |row| {
        Ok(RiskRow {
            session: SESSION_OPEN,
            session_changed_at: WEEK_LATER,
            ..row
        })
    })
    .unwrap();
    let opened = risk_row(&bytes_of(&desk.page), ID).unwrap();
    assert_eq!(
        (opened.debt_waits, opened.settled_at),
        (1, WEEK_LATER),
        "an open with the feed silent keeps the mark"
    );
    assert_eq!(
        desk.next_withdrawal(&mut next, &sidecar, 1, WEEK_LATER + WAIT)
            .map_err(ProgramError::from),
        refused_with(OrderbookError::ProfitWaiting)
    );

    refresh_row(&desk.page, ID, FRESH, PageStamp::Off, |row| {
        Ok(RiskRow {
            publish_time: FRESH,
            ..row
        })
    })
    .unwrap();
    let priced = risk_row(&bytes_of(&desk.page), ID).unwrap();
    assert_eq!(
        (priced.debt_waits, priced.owing, priced.settled_at),
        (0, 1, FRESH)
    );
    for now in [FRESH + WAIT - 1, FRESH + WAIT] {
        assert_eq!(
            desk.next_withdrawal(&mut next, &sidecar, 1, now)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "at {now}"
        );
    }
    desk.published(FRESH + WAIT - 10);
    desk.next_withdrawal(&mut next, &sidecar, 1, FRESH + WAIT)
        .unwrap();
}

/// A takeover left a debt on market 0 while it was paused, open and healthy at a fresh
/// mark, a leg no liquidation takes: `mark_debts` marks its row, and a seat whose
/// collateral is all profit cannot take any of it out while the market stays paused,
/// however fresh its mark. The resume, at a fresh mark, clears it, and the profit waits
/// the wait from then, then leaves.
#[test]
fn a_debt_left_on_a_paused_market_holds_profit_until_the_wait_after_its_resume() {
    const PAUSED_AT: i64 = LATER;
    const STILL_PAUSED: i64 = PAUSED_AT + 3_600;
    const RESUMED: i64 = STILL_PAUSED + 3_600;
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    let mut desk = Desk::new(WAITING);
    let sidecar = desk.pool_on();
    let mut next = desk.next_owner_without_a_payment();
    let priced = |now: i64, status: u8| {
        refresh_row(&desk.page, ID, now, PageStamp::Off, |row| {
            Ok(RiskRow {
                session: SESSION_OPEN,
                session_changed_at: PAUSED_AT,
                status,
                publish_time: now,
                ..row
            })
        })
        .unwrap();
        risk_row(&bytes_of(&desk.page), ID).unwrap()
    };
    priced(PAUSED_AT, STATUS_PAUSED);
    desk.next_withdrawal(&mut next, &sidecar, 1, PAUSED_AT)
        .unwrap();

    mark_debts(
        core::slice::from_ref(&desk.page),
        PAUSED_AT,
        PageStamp::Off,
        DEBT_WAITING,
    )
    .unwrap();
    let kept = priced(STILL_PAUSED, STATUS_PAUSED);
    assert_eq!(
        (kept.debt_waits, kept.settled_at),
        (1, STILL_PAUSED),
        "a fresh mark while paused keeps the mark"
    );
    for now in [STILL_PAUSED, STILL_PAUSED + WAIT] {
        assert_eq!(
            desk.next_withdrawal(&mut next, &sidecar, 1, now)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "at {now}"
        );
    }

    let resumed = priced(RESUMED, perp_params(ID).status);
    assert_eq!(
        (resumed.debt_waits, resumed.owing, resumed.settled_at),
        (0, 1, RESUMED)
    );
    assert_eq!(
        desk.next_withdrawal(&mut next, &sidecar, 1, RESUMED + WAIT - 1)
            .map_err(ProgramError::from),
        refused_with(OrderbookError::ProfitWaiting)
    );
    desk.published(RESUMED + WAIT - 10);
    desk.next_withdrawal(&mut next, &sidecar, 1, RESUMED + WAIT)
        .unwrap();
}

impl Desk {
    /// Risk page 0's `wide_at`, page bytes 18 to 22.
    fn wide_at(&self) -> u32 {
        risk_page_header(&bytes_of(&self.page)).unwrap().wide_at
    }
}

/// A row write stamps its page's `wide_at` with its time when the stamp is on and the
/// stored or the written row holds a record; with the stamp off no write moves those page
/// bytes, and a refresh that changes nothing writes nothing. `put_row` stamps by the same
/// rule against the row the page held.
#[test]
fn a_row_write_stamps_its_page_only_under_the_page_stamp() {
    let desk = Desk::new(WAITING);
    let shortfall = |stamp: PageStamp, now: i64, recorded: u64| {
        refresh_row(&desk.page, ID, now, stamp, |row| {
            Ok(RiskRow {
                uncovered_shortfall: recorded,
                ..row
            })
        })
        .unwrap();
    };
    shortfall(PageStamp::Off, LATER, 5);
    assert_eq!(desk.wide_at(), 0, "the stamp is off");
    shortfall(PageStamp::On, LATER + 10, 4);
    assert_eq!(desk.wide_at(), u32::try_from(LATER + 10).unwrap());
    shortfall(PageStamp::On, LATER + 20, 4);
    assert_eq!(
        desk.wide_at(),
        u32::try_from(LATER + 10).unwrap(),
        "a refresh that changes nothing writes nothing"
    );
    shortfall(PageStamp::On, LATER + 30, 0);
    assert_eq!(
        desk.wide_at(),
        u32::try_from(LATER + 30).unwrap(),
        "the write that clears a record stamps its page"
    );
    let row = desk.row();
    put_row(&desk.page, ID, &row, LATER + 50, PageStamp::On).unwrap();
    assert_eq!(
        desk.wide_at(),
        u32::try_from(LATER + 30).unwrap(),
        "no record, no stamp"
    );
    let recorded = RiskRow {
        uncovered_shortfall: 1,
        ..row
    };
    put_row(&desk.page, ID, &recorded, LATER + 60, PageStamp::Off).unwrap();
    assert_eq!(desk.wide_at(), u32::try_from(LATER + 30).unwrap());
    put_row(&desk.page, ID, &recorded, LATER + 70, PageStamp::On).unwrap();
    assert_eq!(desk.wide_at(), u32::try_from(LATER + 70).unwrap());
}

/// `clear_insurance_spent_v4` on a row that still records a shortfall zeroes its spend
/// and its capped mark and keeps the record, so its write stamps `settled_at` at the
/// moment and, under the group wait, the page with it; with bit 15 closed the page bytes
/// stay. A second clear changes nothing and writes nothing.
#[test]
fn clearing_the_insurance_spend_of_a_recorded_row_stamps_its_page_under_the_group_wait() {
    for (gates, stamped) in [(GROUPED, 120), (WAITING, 100)] {
        let desk = Desk::new(gates);
        let recorded = RiskRow {
            uncovered_shortfall: 7,
            insurance_spent: 5,
            loss_capped: 1,
            settled_at: 100,
            ..desk.row()
        };
        put_row(&desk.page, ID, &recorded, 100, PageStamp::On).unwrap();
        assert_eq!(desk.wide_at(), 100);

        clear_insurance_spent(&desk.root4, &desk.page, ID, 120).unwrap();
        let cleared = desk.row();
        assert_eq!(
            (
                cleared.insurance_spent,
                cleared.loss_capped,
                cleared.uncovered_shortfall,
                cleared.settled_at,
            ),
            (0, 0, 7, 120),
            "gates {gates:#x}"
        );
        assert_eq!(desk.wide_at(), stamped, "gates {gates:#x}");

        clear_insurance_spent(&desk.root4, &desk.page, ID, 130).unwrap();
        assert_eq!(desk.row(), cleared, "gates {gates:#x}");
        assert_eq!(desk.wide_at(), stamped, "gates {gates:#x}");
    }
}

/// The group wait with every bit it needs.
const GROUPED: u32 = WAITING | GROUP_WAIT;

impl Desk {
    /// `set_features_v4` to `gates`, signed by the admin, naming `pages`.
    fn set_features(
        &self,
        gates: u32,
        pages: &[AccountInfo<'static>],
    ) -> core::result::Result<(), ProgramError> {
        let mut accounts = vec![
            signer(ADMIN),
            exchange_account(self.exchange.clone()),
            self.root4.clone(),
        ];
        accounts.extend_from_slice(pages);
        run(accounts, crate::instruction::SetFeaturesV4 { gates }.data())
    }

    fn gates(&self) -> u32 {
        load::<Root4Data>(&self.root4, Scope::Global).unwrap().gates
    }
}

/// Bit 15 opens only on top of the profit wait and every bit that one needs. Clearing the
/// profit wait closes the group wait without touching its bit, and with it every page
/// stamp; closing it reads no page.
#[test]
fn group_wait_needs_profit_wait() {
    assert!(gates_allowed(WAITING, GROUPED));
    let short = WAITING & !PROFIT_WAIT;
    assert!(!gates_allowed(short, short | GROUP_WAIT));
    assert!(!gates_allowed(CORE4, CORE4 | GROUP_WAIT));
    let desk = Desk::new(short);
    assert_eq!(
        desk.set_features(short | GROUP_WAIT, core::slice::from_ref(&desk.page)),
        refused_with(OrderbookError::InvalidSettings)
    );
    assert_eq!(desk.gates(), short, "a refusal writes nothing");
    let desk = Desk::new(GROUPED);
    assert_eq!(desk.set_features(WAITING, &[]), Ok(()));
    assert_eq!(desk.gates(), WAITING);
    let root = |gates| Root4Data {
        gates,
        ..Root4Data::zeroed()
    };
    assert_eq!(root(GROUPED).page_stamp(), PageStamp::On);
    assert_eq!(root(WAITING).page_stamp(), PageStamp::Off);
    let closed = root(GROUPED & !PROFIT_WAIT);
    assert_eq!(closed.page_stamp(), PageStamp::Off);
    assert_eq!(
        closed.require_open(GROUP_WAIT).map_err(ProgramError::from),
        refused_with(OrderbookError::FeatureGateClosed)
    );
}

/// A clock a call that opens nothing must never read.
fn unread_clock() -> Result<i64> {
    panic!("the clock was read")
}

/// No page is stamped while the group wait is closed, so it opens only while profit waits
/// nowhere across the exchange, read from every perp market's risk page at that moment:
/// not while a market records a loss, not inside the wait after the last unsettled one,
/// and not while an `owing` mark stands on a market whose mark may not act. An `owing`
/// mark on a market that acts does not hold it. Opening the profit wait again under a
/// stored bit 15 is the same opening. A change that opens nothing reads no page and no
/// clock.
#[test]
fn the_group_wait_opens_only_while_profit_waits_nowhere() {
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    let desk = Desk::new(WAITING);
    let pages = [desk.page.clone()];
    let root = || *load::<Root4Data>(&desk.root4, Scope::Global).unwrap();
    let opening = |stored: u32, now: i64, pages: &[AccountInfo<'static>]| {
        let root = Root4Data {
            gates: stored,
            ..root()
        };
        require_group_wait_may_open(&root, GROUPED, pages, || Ok(now)).map_err(ProgramError::from)
    };
    let unsettled = refused_with(OrderbookError::GroupWaitUnsettled);
    assert_eq!(opening(WAITING, LATER, &pages), Ok(()));
    assert_eq!(
        opening(WAITING, LATER, &[]),
        refused_with(OrderbookError::RiskPageMismatch),
        "every perp market's page is named"
    );

    desk.put_row(|row| RiskRow {
        uncovered_shortfall: 5,
        ..row
    });
    assert_eq!(opening(WAITING, LATER, &pages), unsettled);
    assert_eq!(
        opening(GROUPED & !PROFIT_WAIT, LATER, &pages),
        unsettled,
        "opening the profit wait again opens the group wait"
    );

    desk.put_row(|row| RiskRow {
        settled_at: LATER,
        ..row
    });
    assert_eq!(opening(WAITING, LATER + WAIT - 1, &pages), unsettled);
    assert_eq!(opening(WAITING, LATER + WAIT, &pages), Ok(()));

    desk.put_row(|row| RiskRow { owing: 1, ..row });
    assert_eq!(opening(WAITING, LATER, &pages), unsettled);
    desk.put_row(|row| RiskRow {
        owing: 1,
        session: SESSION_OPEN,
        publish_time: LATER,
        ..row
    });
    assert_eq!(opening(WAITING, LATER, &pages), Ok(()));

    desk.put_row(|row| RiskRow {
        uncovered_shortfall: 5,
        ..row
    });
    for (stored, gates) in [
        (WAITING, WAITING),
        (GROUPED, GROUPED),
        (GROUPED, WAITING),
        (WAITING, WAITING & !PROFIT_WAIT),
    ] {
        let root = Root4Data {
            gates: stored,
            ..root()
        };
        assert_eq!(
            require_group_wait_may_open(&root, gates, &[], unread_clock)
                .map_err(ProgramError::from),
            Ok(()),
            "{stored:#x} to {gates:#x}"
        );
    }
}

impl Desk {
    /// The fee wait of a collection of `asset` at `now`, market 0's page named.
    fn fees(&self, asset: AssetKind, now: i64) -> core::result::Result<(), ProgramError> {
        require_fees_free(
            &self.root4,
            core::slice::from_ref(&self.page),
            asset,
            || Ok(now),
        )
        .map_err(ProgramError::from)
    }
}

/// The fee seat is paid from every market and pays a capped record, so while the profit
/// wait is open a collateral collection waits as profit does across the exchange: while a
/// debt mark stands.
#[test]
fn collect_fees_v4_waits_on_a_debt_mark() {
    let desk = Desk::new(WAITING);
    desk.put_row(|row| RiskRow {
        debt_waits: 1,
        ..row
    });
    assert_eq!(
        desk.fees(AssetKind::Collateral, LATER),
        refused_with(OrderbookError::ProfitWaiting)
    );
}

/// A collateral collection waits the whole wait after the last market settles, and leaves
/// at its end.
#[test]
fn collect_fees_v4_waits_for_the_wait_after_an_incident_clears() {
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    let desk = Desk::new(WAITING);
    desk.put_row(|row| RiskRow {
        settled_at: LATER,
        ..row
    });
    assert_eq!(
        desk.fees(AssetKind::Collateral, LATER + WAIT - 1),
        refused_with(OrderbookError::ProfitWaiting)
    );
    assert_eq!(desk.fees(AssetKind::Collateral, LATER + WAIT), Ok(()));
}

/// Spot fees carry no perp profit and leave during any wait.
#[test]
fn collect_fees_v4_takes_spot_fees_during_a_wait() {
    let desk = Desk::new(WAITING);
    desk.put_row(|row| RiskRow {
        debt_waits: 1,
        ..row
    });
    assert_eq!(desk.fees(SPOT_ASSET, LATER), Ok(()));
}

/// With bit 12 clear a collection waits for nothing new, and reads no clock.
#[test]
fn collect_fees_v4_with_bit_12_clear_is_unchanged() {
    let desk = Desk::new(WAITING & !PROFIT_WAIT);
    desk.put_row(|row| RiskRow {
        debt_waits: 1,
        ..row
    });
    assert_eq!(
        require_fees_free(
            &desk.root4,
            core::slice::from_ref(&desk.page),
            AssetKind::Collateral,
            unread_clock
        )
        .map_err(ProgramError::from),
        Ok(())
    );
}

/// The instructions read the clock for these waits only through the checks above, before
/// any fee leaves and before any gate is stored.
#[test]
fn the_fee_and_gate_waits_run_before_their_instructions_write() {
    let body = |source: &'static str, name: &str| {
        let body = &source[source.find(name).unwrap()..];
        &body[..body.find("\n}\n").unwrap()]
    };
    let fees = body(
        include_str!("instructions/v4_treasury.rs"),
        "pub fn collect_fees_v4(",
    );
    let at = |body: &str, call: &str| body.find(call).unwrap_or_else(|| panic!("{call}"));
    assert!(at(fees, "require_fees_free(") < at(fees, "collect("));
    let features = body(
        include_str!("instructions/v4_features.rs"),
        "pub fn set_features_v4(",
    );
    assert!(at(features, "require_group_wait_may_open(") < at(features, "root.gates = gates"));
}

/// The wait bits of every group.
const EVERY_GROUP: u8 = 0b111;

impl Desk {
    /// The wait bit of market 0's group, as its row states it.
    fn market_group(&self) -> u8 {
        1 << group_of(self.row().asset_class).unwrap()
    }

    /// The wait bits of every group but market 0's.
    fn other_groups(&self) -> u8 {
        EVERY_GROUP & !self.market_group()
    }

    /// Seat `seat`'s wait bits in `sidecar`.
    fn bits(&self, sidecar: &AccountInfo, seat: u32) -> u8 {
        wait_bits_of(&bytes_of(sidecar)[SidecarData::LEN..], seat).unwrap()
    }

    /// Seat `seat` bound to the groups of `bits`, as a trade during their waits binds it.
    fn bind(&self, sidecar: &AccountInfo, seat: u32, bits: u8) {
        let mut data = sidecar.try_borrow_mut_data().unwrap();
        set_wait_bits(&mut data[SidecarData::LEN..], seat, bits).unwrap();
    }

    fn set_gates(&self, gates: u32) {
        load_mut::<Root4Data>(&self.root4, Scope::Global)
            .unwrap()
            .gates = gates;
    }
}

/// Under the group wait a seat's profit waits only while a group its seat is bound to
/// waits, and every seat's waits while a market has an incident open or records a loss,
/// and for the wait after a record clears. A withdrawal that pays clears the bits of the
/// groups that no longer wait, and a refusal writes no byte. With bit 15 clear the same
/// seat waits exchange-wide.
#[test]
fn under_the_group_wait_profit_waits_only_for_the_groups_its_seat_is_bound_to() {
    const WAIT: i64 = MIN_PROFIT_WAIT as i64;
    const CLEARED: i64 = LATER + 3 * WAIT;
    let mut desk = Desk::new(GROUPED);
    let sidecar = desk.pool_on();
    let mut next = desk.next_owner_without_a_payment();
    let seat = next.seat;
    let refused = |next: &mut ViewData, now: i64| {
        let before = bytes_of(&sidecar);
        assert_eq!(
            desk.next_payout(next, &sidecar, 1, now)
                .map_err(ProgramError::from),
            refused_with(OrderbookError::ProfitWaiting),
            "at {now}"
        );
        assert_eq!(bytes_of(&sidecar), before, "a refusal wrote the sidecar");
    };
    desk.open_the_wait();

    desk.bind(&sidecar, seat, desk.market_group());
    refused(&mut next, NOW + 10);
    desk.next_payout(&mut next, &sidecar, 1, NOW + WAIT)
        .unwrap();
    assert_eq!(desk.bits(&sidecar, seat), 0, "its group's wait has ended");

    desk.bind(&sidecar, seat, desk.other_groups());
    desk.next_payout(&mut next, &sidecar, 1, NOW + 10).unwrap();
    assert_eq!(
        desk.bits(&sidecar, seat),
        0,
        "the groups that do not wait are cleared"
    );

    desk.set_gates(WAITING);
    refused(&mut next, NOW + 10);
    desk.set_gates(GROUPED);

    desk.put_row(|row| RiskRow {
        oracle_health: ORACLE_SETTLING,
        incident_open: 1,
        ..row
    });
    refused(&mut next, CLEARED);
    desk.put_row(|row| RiskRow {
        uncovered_shortfall: 5,
        ..row
    });
    refused(&mut next, CLEARED);

    let cleared = RiskRow {
        uncovered_shortfall: 0,
        ..desk.row()
    };
    put_row(&desk.page, ID, &cleared, CLEARED, PageStamp::On).unwrap();
    refused(&mut next, CLEARED + WAIT - 1);
    desk.next_payout(&mut next, &sidecar, 1, CLEARED + WAIT)
        .unwrap();
}

/// Under the group wait a move from collateral to spot waits only for a seat bound to a
/// waiting group, and for every seat while a market records a loss; one that passes
/// clears the bits of the groups that no longer wait. With bit 15 clear it waits
/// exchange-wide.
#[test]
fn transfer_to_spot_waits_only_for_a_bound_seat() {
    let mut desk = Desk::new(GROUPED);
    let sidecar = desk.pool_on();
    let named = [desk.page.clone(), sidecar.clone()];
    let seat = desk.view.seat;
    desk.open_the_wait();

    desk.bind(&sidecar, seat, desk.market_group());
    desk.transfer_refused(false, &named, OrderbookError::ProfitWaiting);
    desk.bind(&sidecar, seat, desk.other_groups());
    desk.transfer(NOW, false, MOVED, &named).unwrap();
    assert_eq!(desk.spot(), MOVED);
    assert_eq!(desk.bits(&sidecar, seat), 0);

    desk.set_gates(WAITING);
    desk.transfer_refused(false, &named, OrderbookError::ProfitWaiting);
    desk.set_gates(GROUPED);
    desk.put_row(|row| RiskRow {
        uncovered_shortfall: 5,
        ..row
    });
    desk.transfer_refused(false, &named, OrderbookError::ProfitWaiting);
}

/// However a seat is given back, by `close_trader_v4`, by `release_empty_seats_v4` or by
/// a withdrawal of either asset that empties it, its next owner finds no wait bit, whatever
/// the gates; a seat kept keeps its bits.
#[test]
fn a_seat_given_back_has_no_wait_bits() {
    for way in [
        GiveBack::Close,
        GiveBack::Sweep,
        GiveBack::CollateralWithdrawal,
        GiveBack::SpotWithdrawal,
    ] {
        let mut desk = Desk::new(WAITING);
        let sidecar = desk.pool_on();
        let seat = desk.leaving_seat(way, &sidecar);
        desk.bind(&sidecar, seat, EVERY_GROUP);
        desk.bind(&sidecar, desk.view.seat, desk.market_group());
        desk.give_back(way, seat, &sidecar).unwrap();
        assert_eq!(desk.bits(&sidecar, seat), 0, "given back: {way:?}");
        assert_eq!(
            desk.bits(&sidecar, desk.view.seat),
            desk.market_group(),
            "a seat kept keeps its bits: {way:?}"
        );
    }
}
