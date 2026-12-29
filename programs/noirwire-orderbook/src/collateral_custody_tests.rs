//! A move between collateral and a spot balance moves no token, so it is taken only for a
//! token kept in the collateral's custody account. For any other token both directions are
//! refused and every balance stands, on the current layout and on the next.
//!
//! What runs is everything the two instructions do once the order key is used, since the
//! key's expiry reads the clock.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{deposit as engine_deposit, take_seat, Asset};

use crate::errors::OrderbookError;
use crate::growth_tests::{bytes_of, ledger_of, live_exchange};
use crate::instructions::trading::{move_between_balances, TransferInput};
use crate::instructions::v4_exits::transfer_next;
use crate::loader::active::load_ledger_mut;
use crate::loader::{load_mut, load_next_ledger_mut, Scope};
use crate::risk::RiskTable;
use crate::state::{Exchange, TokenInfo, ViewData, LAYOUT_V4, MIN_SEATS};
use crate::trigger_tests::global;
use crate::v4::{Root4Data, CORE4};
use crate::view::record_seat;

const NOW: i64 = 1_000_000;
const COLLATERAL: u8 = 0;
const OTHER_TOKEN: u8 = 1;
const FUNDS: u64 = 1_000;
const OWNER: [u8; 32] = [7; 32];

#[derive(Clone, Copy, Debug)]
enum Layout {
    Current,
    Next,
}

/// A seat holding `FUNDS` of collateral and `FUNDS` of the spot balance of a second token.
struct Books {
    layout: Layout,
    exchange: Exchange,
    root4: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    view: ViewData,
}

impl Books {
    /// The second token shares the collateral's mint, and its custody account too when
    /// `same_custody`.
    fn new(layout: Layout, same_custody: bool) -> Books {
        let mut exchange = live_exchange(Pubkey::new_unique());
        if matches!(layout, Layout::Next) {
            exchange.layout = LAYOUT_V4;
        }
        let collateral = TokenInfo {
            mint: Pubkey::new_unique(),
            custody: Pubkey::new_unique(),
            ..TokenInfo::default()
        };
        exchange.tokens[usize::from(COLLATERAL)] = collateral;
        exchange.tokens[usize::from(OTHER_TOKEN)] = TokenInfo {
            custody: if same_custody {
                collateral.custody
            } else {
                Pubkey::new_unique()
            },
            ..collateral
        };
        exchange.collateral_token = COLLATERAL;
        let root4 = global::<Root4Data>();
        load_mut::<Root4Data>(&root4, Scope::Global).unwrap().gates = CORE4;
        let mut books = Books {
            layout,
            exchange,
            root4,
            ledger: ledger_of(MIN_SEATS),
            view: ViewData::zeroed(),
        };
        books.view.owner = OWNER;
        books.fund();
        books
    }

    fn fund(&mut self) {
        let mut ledger = match self.layout {
            Layout::Current => load_ledger_mut(&self.ledger).unwrap(),
            Layout::Next => load_next_ledger_mut(&self.exchange, &self.ledger).unwrap(),
        };
        let seat = take_seat(&mut ledger.engine(), &OWNER).unwrap();
        for asset in [Asset::Collateral, Asset::Spot(OTHER_TOKEN)] {
            engine_deposit(&mut ledger.engine(), seat, asset, FUNDS).unwrap();
        }
        record_seat(&mut self.view, seat, &ledger.seats[seat as usize]);
    }

    fn transfer(&mut self, to_collateral: bool) -> Result<()> {
        let transfer = TransferInput {
            to_collateral,
            spot_token: OTHER_TOKEN,
            amount: FUNDS / 2,
        };
        match self.layout {
            Layout::Current => move_between_balances(
                &self.exchange,
                &mut load_ledger_mut(&self.ledger).unwrap(),
                &mut self.view,
                &OWNER,
                NOW,
                || Ok(RiskTable::new()),
                None,
                0,
                transfer,
            ),
            Layout::Next => transfer_next(
                &self.exchange,
                &self.root4,
                &self.ledger,
                &mut self.view,
                &OWNER,
                NOW,
                &[],
                0,
                transfer,
            ),
        }
    }
}

#[test]
fn a_move_to_or_from_a_token_in_another_custody_is_refused_and_moves_nothing() {
    for layout in [Layout::Current, Layout::Next] {
        for to_collateral in [false, true] {
            let mut books = Books::new(layout, false);
            let before = (bytes_of(&books.ledger), books.view);
            assert_eq!(
                books.transfer(to_collateral).unwrap_err(),
                error!(OrderbookError::WrongCustody),
                "{layout:?}, to collateral {to_collateral}"
            );
            assert_eq!(bytes_of(&books.ledger), before.0, "{layout:?}");
            assert_eq!(
                bytemuck::bytes_of(&books.view),
                bytemuck::bytes_of(&before.1),
                "{layout:?}"
            );
        }
    }
}

#[test]
fn the_same_move_is_taken_for_a_token_in_the_collaterals_custody() {
    for layout in [Layout::Current, Layout::Next] {
        for to_collateral in [false, true] {
            let mut books = Books::new(layout, true);
            let before = bytes_of(&books.ledger);
            books.transfer(to_collateral).unwrap();
            assert_ne!(bytes_of(&books.ledger), before, "{layout:?}");
        }
    }
}
