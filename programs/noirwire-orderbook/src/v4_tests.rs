//! The next layout's instructions through the program's own entry point, as far as a call
//! runs before it reaches the rollup: what activation, market creation and the feature
//! switch refuse, and the price source a market of the next layout is created with.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{KIND_PERP, RISK_PAGES, RISK_ROWS_PER_PAGE};

use crate::errors::OrderbookError;
use crate::growth_tests::{at, exchange_account, live_exchange, refused_with, run, signer};
use crate::instructions::setup::require_finalize_room;
use crate::instructions::v4_exits::require_cancel_limit;
use crate::instructions::v4_liquidation::ids_between;
use crate::instructions::v4_loss::{MAX_DEAD_AFTER, MIN_DEAD_AFTER};
use crate::layout_tests::settings;
use crate::loader::{load, load_mut, Scope};
use crate::state::{
    Exchange, BOOK_SEED, LAYOUT_V4, MARKET_SEED, MAX_STEPS_LIMIT, NEXT_LAYOUT_MAX_STEPS,
    PERMISSION_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::trigger_tests::global;
use crate::v4::{PageSupply, Root4Data, ATTACHED_EXITS, CORE4, NEW_CLAIMS, RISK_SEED, WIND_DOWN};

fn address(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &crate::ID).0
}

fn next_exchange(admin: Pubkey) -> Exchange {
    Exchange {
        layout: LAYOUT_V4,
        ..live_exchange(admin)
    }
}

/// A ready root record whose feature gates are `gates`.
fn root4(gates: u32) -> AccountInfo<'static> {
    let info = global::<Root4Data>();
    load_mut::<Root4Data>(&info, Scope::Global).unwrap().gates = gates;
    info
}

/// The accounts `create_market_v4` names for market `market_id`, none of which exists yet.
fn create_market_accounts(
    admin: Pubkey,
    root4: AccountInfo<'static>,
    market_id: u8,
) -> Vec<AccountInfo<'static>> {
    let id = [market_id];
    let book = address(&[BOOK_SEED, &id]);
    let permission =
        Pubkey::find_program_address(&[PERMISSION_SEED, book.as_ref()], &PERMISSION_PROGRAM_ID).0;
    vec![
        signer(admin),
        exchange_account(next_exchange(admin)),
        root4,
        at(address(&[MARKET_SEED, &id])),
        at(book),
        at(address(&[TAPE_SEED, &id])),
        at(address(&[PRICE_SEED, &id])),
        at(address(&[
            RISK_SEED,
            &[market_id / RISK_ROWS_PER_PAGE as u8],
        ])),
        at(permission),
        at(PERMISSION_PROGRAM_ID),
        at(EPHEMERAL_VAULT_ID),
        at(MAGIC_PROGRAM_ID),
    ]
}

fn create_market_v4(
    root4: AccountInfo<'static>,
    decimals: u8,
) -> core::result::Result<(), ProgramError> {
    let admin = Pubkey::new_unique();
    run(
        create_market_accounts(admin, root4, 7),
        crate::instruction::CreateMarketV4 {
            market_id: 7,
            settings: settings(KIND_PERP, 8),
            decimals,
        }
        .data(),
    )
}

#[test]
fn a_decimals_count_the_oracle_does_not_store_is_refused_by_its_own_name() {
    for decimals in [0, 1, 4, 6, 7, 9, u8::MAX] {
        assert_eq!(
            create_market_v4(root4(1), decimals),
            refused_with(OrderbookError::DecimalsInvalid),
            "{decimals} decimals"
        );
    }
}

#[test]
fn a_market_is_not_created_while_the_core_switch_is_off() {
    assert_eq!(
        create_market_v4(root4(0), 5),
        refused_with(OrderbookError::FeatureGateClosed)
    );
}

fn create_market_id(
    root4: AccountInfo<'static>,
    market_id: u8,
) -> core::result::Result<(), ProgramError> {
    let admin = Pubkey::new_unique();
    run(
        create_market_accounts(admin, root4, market_id),
        crate::instruction::CreateMarketV4 {
            market_id,
            settings: settings(KIND_PERP, 8),
            decimals: 5,
        }
        .data(),
    )
}

#[test]
fn a_market_id_past_55_is_refused_and_an_id_is_created_once() {
    for market_id in [56, 63, 64, u8::MAX] {
        assert_eq!(
            create_market_id(root4(CORE4), market_id),
            refused_with(OrderbookError::InvalidSettings),
            "id {market_id}"
        );
    }
    for market_id in [0, 7, 8, 55] {
        let root = root4(CORE4);
        load_mut::<Root4Data>(&root, Scope::Global)
            .unwrap()
            .created_mask = 1 << market_id;
        assert_eq!(
            create_market_id(root, market_id),
            refused_with(OrderbookError::AccountExists),
            "id {market_id}"
        );
    }
}

#[test]
fn a_seventh_perp_below_id_8_is_finalized_on_the_next_layout_and_refused_on_the_current_one() {
    let admin = Pubkey::new_unique();
    for perp_markets in [0b0011_1111, 0b0111_1110] {
        let current = Exchange {
            perp_markets,
            ..live_exchange(admin)
        };
        assert_eq!(
            require_finalize_room(&current).map_err(ProgramError::from),
            refused_with(OrderbookError::TooManyPerpMarkets),
            "{perp_markets:#010b} on the current layout"
        );
        let next = Exchange {
            perp_markets,
            ..next_exchange(admin)
        };
        assert_eq!(
            require_finalize_room(&next).map_err(ProgramError::from),
            Ok(()),
            "{perp_markets:#010b} on the next layout"
        );
    }
    let five = Exchange {
        perp_markets: 0b0001_1111,
        ..live_exchange(admin)
    };
    assert_eq!(
        require_finalize_room(&five).map_err(ProgramError::from),
        Ok(())
    );
    let source = include_str!("instructions/setup.rs");
    assert!(source.contains("require_finalize_room(&accounts.exchange)?;"));
}

#[test]
fn cancel_all_on_the_next_layout_takes_a_limit_of_1_to_32() {
    for max_cancels in [1, 2, 31, 32] {
        assert_eq!(
            require_cancel_limit(max_cancels).map_err(ProgramError::from),
            Ok(()),
            "{max_cancels}"
        );
    }
    for max_cancels in [0, 33, 64, u32::MAX] {
        assert_eq!(
            require_cancel_limit(max_cancels).map_err(ProgramError::from),
            refused_with(OrderbookError::CancelLimitInvalid),
            "{max_cancels}"
        );
    }
    let source = include_str!("instructions/v4_exits.rs");
    assert!(source.contains(
        "require_gate!(accounts.exchange, \"cancel_all_v4\")?;\n    require_cancel_limit(max_cancels)?;"
    ));
}

#[test]
fn a_reconcile_range_is_the_ids_from_its_first_to_its_last_and_lies_below_56() {
    let page = |p: u32| 0xFFu64 << (8 * p);
    assert_eq!(ids_between(0, 7).unwrap(), page(0));
    assert_eq!(ids_between(8, 15).unwrap(), page(1));
    assert_eq!(ids_between(48, 55).unwrap(), page(6));
    assert_eq!(ids_between(55, 55).unwrap(), 1 << 55);
    assert_eq!(ids_between(0, 55).unwrap(), (1 << 56) - 1);
    assert_eq!(ids_between(3, 9).unwrap(), 0b11_1111_1000);
    for (first, last) in [(8, 7), (0, 56), (56, 56), (55, 54), (0, u8::MAX)] {
        assert_eq!(
            ids_between(first, last)
                .map(|_| ())
                .map_err(ProgramError::from),
            refused_with(OrderbookError::InvalidSettings),
            "{first} to {last}"
        );
    }
}

#[test]
fn the_next_layouts_statistics_have_a_column_for_ids_0_to_55() {
    use crate::state::Statistics;
    use crate::v4::Stats4Data;
    let mut stats: Stats4Data = bytemuck::Zeroable::zeroed();
    for market_id in [0u8, 7, 8, 55] {
        assert_eq!(stats.count_fill(usize::from(market_id), 3, 4), Ok(()));
        assert_eq!(stats.volume[usize::from(market_id)], 12);
        *stats.open_interest_of(market_id).unwrap() = 5;
        assert_eq!(stats.open_interest[usize::from(market_id)], 5);
    }
    assert_eq!(stats.fills, 4);
    for market_id in [56u8, 63, 64] {
        assert_eq!(
            stats.count_fill(usize::from(market_id), 3, 4),
            Err(error!(OrderbookError::InvalidMarketParams)),
            "id {market_id}"
        );
        assert!(
            stats.open_interest_of(market_id).is_none(),
            "id {market_id}"
        );
    }
    assert_eq!(stats.fills, 4, "a refused fill counts nothing");
}

/// The risk pages as the calls of the next layout take them.
mod pages {
    use super::*;
    use bytemuck::Zeroable;
    use noirwire_orderbook_engine::{init_risk_page, BookHeader, EngineError, Price, RiskRow};

    use crate::errors::engine;
    use crate::growth_tests::{account, write};
    use crate::instructions::setup::require_created_perp;
    use crate::loader::stated_market_id;
    use crate::state::{MarketData, RollupAccount};
    use crate::trigger_tests::{market_stamped, perp_params};
    use crate::v4::{named_pages, page_of, put_row, PageStamp, RiskPageData};

    /// Risk page `page`, ready, with no row present.
    fn page(page: u8) -> AccountInfo<'static> {
        let info = market_stamped::<RiskPageData>(page, RiskPageData::LEN);
        init_risk_page(&mut info.try_borrow_mut_data().unwrap(), page).unwrap();
        info
    }

    fn every_page() -> Vec<AccountInfo<'static>> {
        (0..RISK_PAGES as u8).map(page).collect()
    }

    fn taken(pages: &[AccountInfo<'static>], markets: u64) -> Result<Vec<u8>> {
        named_pages(pages, markets).map(|held| held.iter().map(|(page, _)| *page).collect())
    }

    fn mismatch() -> Result<Vec<u8>> {
        Err(engine(EngineError::RiskPageMismatch))
    }

    #[test]
    fn page_of_finds_the_page_of_ids_0_to_55_and_no_page_past_them() {
        let pages = every_page();
        for (market_id, expected) in [(0, 0), (7, 0), (8, 1), (55, 6)] {
            let found = page_of(&pages, market_id).unwrap();
            assert_eq!(stated_market_id(found), Ok(expected), "id {market_id}");
        }
        for market_id in [56, 63, 64] {
            assert_eq!(
                page_of(&pages, market_id).map(|found| *found.key),
                Err(engine(EngineError::RiskRowMissing)),
                "id {market_id}"
            );
        }
        assert_eq!(
            page_of(&pages[..6], 55).map(|found| *found.key),
            Err(engine(EngineError::RiskPageMismatch)),
            "id 55 with page 6 left out"
        );
    }

    #[test]
    fn a_call_takes_exactly_the_pages_of_its_markets_by_rising_number() {
        let all = every_page();
        let pick = |numbers: &[usize]| -> Vec<AccountInfo<'static>> {
            numbers.iter().map(|number| all[*number].clone()).collect()
        };
        let markets: u64 = 1 << 0 | 1 << 8 | 1 << 17 | 1 << 55;
        assert_eq!(taken(&pick(&[0, 1, 2, 6]), markets), Ok(vec![0, 1, 2, 6]));
        for left_out in [0, 1, 2, 6] {
            let short: Vec<usize> = [0, 1, 2, 6]
                .into_iter()
                .filter(|number| *number != left_out)
                .collect();
            assert_eq!(
                taken(&pick(&short), markets),
                mismatch(),
                "page {left_out} left out"
            );
        }
        assert_eq!(
            taken(&pick(&[0, 1, 2, 2]), markets),
            Err(error!(OrderbookError::DuplicateMarket)),
            "page 2 twice in place of page 6"
        );
        assert_eq!(
            taken(&pick(&[0, 2, 1, 6]), markets),
            mismatch(),
            "pages out of order"
        );
        assert_eq!(
            taken(&pick(&[0, 1, 2, 3, 6]), markets),
            mismatch(),
            "a page none of the markets is on"
        );
        assert_eq!(taken(&[], 0), Ok(vec![]));
        assert_eq!(taken(&pick(&[0]), 0), mismatch(), "a page for no market");
    }

    #[test]
    fn no_account_stands_in_for_a_page() {
        let markets: u64 = 1 << 0 | 1 << 17;
        let restated = page(1);
        write(&restated, 9, &[2]);
        assert_eq!(
            taken(&[page(0), restated], markets),
            Err(error!(OrderbookError::WrongDerivation)),
            "page 1 stating itself page 2"
        );
        let other = Pubkey::new_unique();
        let elsewhere = account(
            Pubkey::find_program_address(&[RISK_SEED, &[2]], &other).0,
            other,
            RiskPageData::LEN,
            false,
            true,
        );
        elsewhere
            .try_borrow_mut_data()
            .unwrap()
            .copy_from_slice(&page(2).try_borrow_data().unwrap());
        assert_eq!(
            taken(&[page(0), elsewhere], markets),
            Err(error!(OrderbookError::WrongOwner)),
            "page 2 of another deployment"
        );
        assert_eq!(
            taken(
                &[page(0), market_stamped::<MarketData>(2, MarketData::LEN)],
                markets
            ),
            Err(error!(OrderbookError::WrongKind)),
            "market 2's own account"
        );
        assert_eq!(
            taken(
                &[
                    page(0),
                    market_stamped::<RiskPageData>(7, RiskPageData::LEN)
                ],
                markets
            ),
            mismatch(),
            "a page past the last"
        );
    }

    /// A perp the current layout created before activation and never finalized has no
    /// bit in the root record's created mask and no row: on the next layout it is not
    /// finalized, while the current layout reads neither account.
    #[test]
    fn a_perp_is_finalized_on_the_next_layout_only_once_its_id_is_created_with_a_row() {
        let admin = Pubkey::new_unique();
        let market_id = 3;
        let created = |exchange: &Exchange, rows: &[AccountInfo<'static>]| {
            require_created_perp(exchange, market_id, rows).map_err(ProgramError::from)
        };
        assert_eq!(
            created(&live_exchange(admin), &[]),
            Ok(()),
            "current layout"
        );

        let next = next_exchange(admin);
        let root = root4(CORE4);
        let unrowed = page(0);
        assert_eq!(
            created(&next, &[]),
            refused_with(OrderbookError::MalformedRemainingAccounts),
            "no root record and no page"
        );
        assert_eq!(
            created(&next, &[root.clone(), unrowed.clone()]),
            Err(engine(EngineError::RiskRowMissing).into()),
            "created on the current layout"
        );

        load_mut::<Root4Data>(&root, Scope::Global)
            .unwrap()
            .created_mask = 1 << market_id;
        assert_eq!(
            created(&next, &[root.clone(), unrowed]),
            Err(engine(EngineError::RiskPageMismatch).into()),
            "a created bit with no row on the page"
        );
        let rowed = page(0);
        let row = RiskRow::default()
            .mirrored(
                &perp_params(market_id),
                &Price::zeroed(),
                &BookHeader::zeroed(),
            )
            .unwrap();
        put_row(&rowed, market_id, &row, 0, PageStamp::Off).unwrap();
        assert_eq!(created(&next, &[root.clone(), rowed.clone()]), Ok(()));
        assert_eq!(
            created(&next, &[rowed, root]),
            Err(error!(OrderbookError::WrongKind).into()),
            "the two accounts swapped"
        );
        let source = include_str!("instructions/setup.rs");
        assert!(source.contains(
            "require_created_perp(&accounts.exchange, market_id, ctx.remaining_accounts)?;"
        ));
    }
}

fn set_features(
    admin: Pubkey,
    signed_by: Pubkey,
    root4: AccountInfo<'static>,
    gates: u32,
) -> core::result::Result<(), ProgramError> {
    run(
        vec![
            signer(signed_by),
            exchange_account(next_exchange(admin)),
            root4,
        ],
        crate::instruction::SetFeaturesV4 { gates }.data(),
    )
}

#[test]
fn the_admin_sets_and_clears_the_core_switch_and_no_other_bit() {
    let admin = Pubkey::new_unique();
    let root = root4(0);
    let gates = |root: &AccountInfo| load::<Root4Data>(root, Scope::Global).unwrap().gates;
    assert_eq!(set_features(admin, admin, root.clone(), CORE4), Ok(()));
    assert_eq!(gates(&root), CORE4);
    assert_eq!(set_features(admin, admin, root.clone(), 0), Ok(()));
    assert_eq!(gates(&root), 0);
    for bit in 1..32 {
        assert_eq!(
            set_features(admin, admin, root.clone(), CORE4 | (1 << bit)),
            refused_with(OrderbookError::InvalidSettings),
            "bit {bit}"
        );
    }
    assert_eq!(gates(&root), 0, "a refusal writes nothing");
    assert_eq!(
        set_features(admin, Pubkey::new_unique(), root.clone(), CORE4),
        refused_with(OrderbookError::NotAdmin)
    );
}

fn set_loss_settings(
    admin: Pubkey,
    root4: AccountInfo<'static>,
    profit_wait: u32,
    dead_after: u32,
) -> core::result::Result<(), ProgramError> {
    run(
        vec![signer(admin), exchange_account(next_exchange(admin)), root4],
        crate::instruction::SetLossSettingsV4 {
            profit_wait,
            dead_after,
        }
        .data(),
    )
}

#[test]
fn wind_down_cannot_open_while_dead_after_is_zero() {
    let admin = Pubkey::new_unique();
    let root = root4(0);
    assert_eq!(
        set_features(admin, admin, root.clone(), WIND_DOWN),
        refused_with(OrderbookError::LossSettingsInvalid)
    );
    let gates = |root: &AccountInfo| load::<Root4Data>(root, Scope::Global).unwrap().gates;
    assert_eq!(gates(&root), 0, "a refusal writes nothing");
    load_mut::<Root4Data>(&root, Scope::Global)
        .unwrap()
        .dead_after = MIN_DEAD_AFTER;
    assert_eq!(set_features(admin, admin, root.clone(), WIND_DOWN), Ok(()));
    assert_eq!(gates(&root), WIND_DOWN);
    load_mut::<Root4Data>(&root, Scope::Global)
        .unwrap()
        .dead_after = 0;
    assert_eq!(
        set_features(admin, admin, root.clone(), 0),
        Ok(()),
        "clearing the bit never needs the setting"
    );
}

#[test]
fn a_dead_after_of_zero_or_above_a_week_is_refused_at_the_setting() {
    let admin = Pubkey::new_unique();
    let stored = |root: &AccountInfo| {
        let root = load::<Root4Data>(root, Scope::Global).unwrap();
        (root.profit_wait, root.dead_after)
    };
    for dead_after in [MIN_DEAD_AFTER, 86_400, MAX_DEAD_AFTER] {
        let root = root4(0);
        assert_eq!(
            set_loss_settings(admin, root.clone(), 3_600, dead_after),
            Ok(()),
            "{dead_after}"
        );
        assert_eq!(stored(&root), (3_600, dead_after));
    }
    for dead_after in [0, 1, MIN_DEAD_AFTER - 1, MAX_DEAD_AFTER + 1, u32::MAX] {
        let root = root4(0);
        assert_eq!(
            set_loss_settings(admin, root.clone(), 3_600, dead_after),
            refused_with(OrderbookError::LossSettingsInvalid),
            "{dead_after}"
        );
        assert_eq!(stored(&root), (0, 0), "a refusal writes nothing");
    }
}

/// A close reads no price: it is recorded at any mark, and the mark it finds decides
/// whether the closed market has a frozen mark its holders can be valued at.
mod late_close {
    use super::*;
    use bytemuck::Zeroable;
    use noirwire_orderbook_engine::{
        deposit, init_risk_page, risk_row, take_seat, withdraw_held, Asset, BookHeader,
        EngineError, Hold, MarketParams, Price, ProfitWait, RiskRow, Trader, GROUPS, MARKET_IDS,
        ORACLE_DISLOCATED, SESSION_CLOSED, STATUS_PAUSED,
    };

    use crate::errors::engine;
    use crate::growth_tests::ledger_of;
    use crate::instructions::v4_exits::perp_rows;
    use crate::instructions::v4_funding::MarketExtData;
    use crate::instructions::v4_sessions::{set_session, SetSessionV4};
    use crate::loader::load_next_ledger_mut;
    use crate::market::env;
    use crate::state::{BookData, MarketData, PriceData, RollupAccount, MIN_SEATS};
    use crate::trigger_tests::{market_stamped, perp_params};
    use crate::v4::{put_row, PageStamp, RiskPageData, SESSIONS};

    const ID: u8 = 0;
    const PRINTED: i64 = 278 * 3_600;
    /// The market's `max_price_age`.
    const AGE: i64 = 60;
    const STOCK: u8 = 1;
    const MARK: u64 = 1_000;
    const OWNER: [u8; 32] = [7; 32];
    const ADMIN: Pubkey = Pubkey::new_from_array([0xAD; 32]);

    fn leak(info: AccountInfo<'static>) -> &'static AccountInfo<'static> {
        Box::leak(Box::new(info))
    }

    fn unchecked(info: &AccountInfo<'static>) -> UncheckedAccount<'static> {
        UncheckedAccount::try_from(leak(info.clone()))
    }

    /// A stock market with an extension, and a seat with collateral and a long of 10 lots
    /// bought at `MARK`.
    struct Desk {
        exchange: Exchange,
        root4: AccountInfo<'static>,
        ledger: AccountInfo<'static>,
        market: AccountInfo<'static>,
        book: AccountInfo<'static>,
        price: AccountInfo<'static>,
        ext: AccountInfo<'static>,
        page: AccountInfo<'static>,
        seat: u32,
    }

    impl Desk {
        /// The market's parameters after `change`, and `mark` published at `PRINTED`, in the
        /// market, its feed and its risk row.
        fn new(mark: u64, change: impl FnOnce(&mut MarketParams)) -> Desk {
            let mut exchange = next_exchange(ADMIN);
            exchange.quote.ok_until = i64::MAX;
            let root4 = global::<Root4Data>();
            {
                let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
                root.gates = SESSIONS;
                root.created_mask = 1;
                root.perp_mask = 1;
                root.market_ext_mask = 1;
            }
            let mut params = perp_params(ID);
            change(&mut params);
            assert_eq!(params.max_price_age, AGE);
            let market = market_stamped::<MarketData>(ID, MarketData::LEN);
            load_mut::<MarketData>(&market, Scope::Market(ID))
                .unwrap()
                .params = params;
            let book = market_stamped::<BookData>(ID, BookData::LEN);
            let header = BookHeader {
                market_id: ID,
                last_funding_time: PRINTED,
                ..BookHeader::zeroed()
            };
            load_mut::<BookData>(&book, Scope::Market(ID))
                .unwrap()
                .book
                .header = header;
            let observed = Price {
                price: mark,
                publish_time: PRINTED,
                accepted_at: PRINTED,
            };
            let price = market_stamped::<PriceData>(ID, PriceData::LEN);
            load_mut::<PriceData>(&price, Scope::Market(ID))
                .unwrap()
                .price = observed;
            let ext = market_stamped::<MarketExtData>(ID, MarketExtData::LEN);
            load_mut::<MarketExtData>(&ext, Scope::Market(ID))
                .unwrap()
                .asset_class = STOCK;
            let page = market_stamped::<RiskPageData>(0, RiskPageData::LEN);
            init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
            let row = RiskRow {
                asset_class: STOCK,
                ..RiskRow::default()
            }
            .mirrored(&params, &observed, &header)
            .unwrap();
            put_row(&page, ID, &row, 0, PageStamp::Off).unwrap();
            let ledger = ledger_of(MIN_SEATS);
            let seat = {
                let mut ledger = load_next_ledger_mut(&exchange, &ledger).unwrap();
                let seat = take_seat(&mut ledger.engine(), &OWNER).unwrap();
                deposit(&mut ledger.engine(), seat, Asset::Collateral, 100_000).unwrap();
                let held = &mut ledger.seats[seat as usize];
                held.slot_markets[0] = ID + 1;
                held.perp[0].base = 10;
                held.perp[0].quote = -10_000;
                seat
            };
            Desk {
                exchange,
                root4,
                ledger,
                market,
                book,
                price,
                ext,
                page,
                seat,
            }
        }

        fn close(&self, now: i64) -> Result<()> {
            let accounts = SetSessionV4 {
                authority: Signer::try_from(leak(signer(ADMIN))).unwrap(),
                exchange: Account::try_from(leak(exchange_account(self.exchange.clone()))).unwrap(),
                root4: unchecked(&self.root4),
                market: unchecked(&self.market),
                book: unchecked(&self.book),
                price_feed: unchecked(&self.price),
                market_ext: unchecked(&self.ext),
                risk_page: unchecked(&self.page),
            };
            set_session(&accounts, ID, SESSION_CLOSED, now)
        }

        fn row(&self) -> RiskRow {
            risk_row(&self.page.try_borrow_data().unwrap(), ID).unwrap()
        }

        /// A withdrawal of one atom of collateral at `now`, the seat's long valued from its
        /// risk row.
        fn withdraw(&self, now: i64) -> Result<()> {
            let risk = perp_rows(&self.root4, core::slice::from_ref(&self.page))?;
            let env = env(&self.exchange, now, &risk.markets);
            let hold = Hold {
                groups: &[STOCK; MARKET_IDS],
                gap_bps: [2_500; GROUPS],
                profit_wait: Some(ProfitWait {
                    principal: u64::MAX,
                    wait: 0,
                    last_unsettled: now,
                    scope: None,
                }),
                valuation_marks: true,
                ..Hold::default()
            };
            let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger)?;
            let trader = Trader {
                seat: self.seat,
                owner: &OWNER,
            };
            withdraw_held(
                &mut ledger.engine(),
                None,
                &env,
                trader,
                Asset::Collateral,
                1,
                &hold,
            )
            .map_err(engine)
        }
    }

    fn assert_closed_at(desk: &Desk, now: i64) {
        assert_eq!(desk.row().session, SESSION_CLOSED);
        assert_eq!(desk.row().session_changed_at, now);
    }

    fn stale_price() -> Result<()> {
        Err(engine(EngineError::StalePrice))
    }

    #[test]
    fn a_late_close_is_recorded_whatever_the_mark() {
        let late = PRINTED + AGE + 1;
        let stale = Desk::new(MARK, |_| {});
        assert_eq!(stale.close(late), Ok(()));
        assert_closed_at(&stale, late);
        assert_eq!(stale.withdraw(late + AGE + 1), stale_price());
        assert_eq!(
            stale.close(late + 1),
            Err(engine(EngineError::SessionTransitionInvalid))
        );

        let soon = PRINTED + AGE / 2;
        let read = soon + AGE + 1;
        let paused = Desk::new(MARK, |params| params.status = STATUS_PAUSED);
        assert_eq!(paused.close(soon), Ok(()));
        assert_closed_at(&paused, soon);
        assert_eq!(paused.withdraw(read), Ok(()), "the frozen mark");

        let dislocated = Desk::new(MARK, |params| params.oracle_health = ORACLE_DISLOCATED);
        assert_eq!(dislocated.close(soon), Ok(()));
        assert_closed_at(&dislocated, soon);
        assert_eq!(
            dislocated.withdraw(read),
            Err(engine(EngineError::OracleDislocated)),
            "no frozen mark"
        );

        let unpriced = Desk::new(0, |_| {});
        assert_eq!(unpriced.close(soon), Ok(()));
        assert_closed_at(&unpriced, soon);
        assert_eq!(
            unpriced.withdraw(read),
            Err(engine(EngineError::PriceUnavailable))
        );
    }
}

#[test]
fn the_core_switch_is_bit_zero_of_the_gates() {
    let open = Root4Data {
        gates: CORE4,
        ..bytemuck::Zeroable::zeroed()
    };
    assert_eq!(CORE4, 1);
    assert_eq!(open.require_core(), Ok(()));
    let closed = Root4Data {
        gates: u32::MAX & !CORE4,
        ..open
    };
    assert_eq!(
        closed.require_core(),
        Err(error!(OrderbookError::FeatureGateClosed))
    );
}

/// Whether the admin may go from `stored` to `gates`, stated case by case: bits 0 to 3
/// only, and at most one newly set bit, which is bit 0, or bit 1 beside bit 0, or bit 2
/// beside bits 0 and 1, or bit 3, which needs no other.
fn may_set(stored: u32, gates: u32) -> bool {
    let has = |bit: u32| gates & (1 << bit) != 0;
    let added = gates & !stored;
    gates < 16
        && match added {
            0 | 1 | 8 => true,
            2 => has(0),
            4 => has(0) && has(1),
            _ => false,
        }
}

#[test]
fn the_admin_opens_one_bit_at_a_time_and_each_only_beside_the_bits_it_needs() {
    let admin = Pubkey::new_unique();
    for stored in 0..8 {
        for gates in 0..16 {
            let root = root4(stored);
            let expected = if may_set(stored, gates) {
                Ok(())
            } else {
                refused_with(OrderbookError::InvalidSettings)
            };
            assert_eq!(
                set_features(admin, admin, root.clone(), gates),
                expected,
                "from {stored:#05b} to {gates:#06b}"
            );
            let now = load::<Root4Data>(&root, Scope::Global).unwrap().gates;
            let written = if expected.is_ok() { gates } else { stored };
            assert_eq!(now, written, "from {stored:#05b} to {gates:#06b}");
        }
    }
    for (stored, gates, what) in [
        (CORE4, CORE4 | ATTACHED_EXITS, "exits without new claims"),
        (0, NEW_CLAIMS, "new claims without the core switch"),
        (
            CORE4,
            CORE4 | NEW_CLAIMS | ATTACHED_EXITS,
            "two bits at once",
        ),
    ] {
        assert_eq!(
            set_features(admin, admin, root4(stored), gates),
            refused_with(OrderbookError::InvalidSettings),
            "{what}"
        );
    }
    let all = CORE4 | NEW_CLAIMS | ATTACHED_EXITS;
    assert_eq!(
        set_features(admin, admin, root4(all), NEW_CLAIMS | ATTACHED_EXITS),
        Ok(()),
        "clearing the core switch leaves the bits that need it stored"
    );
}

#[test]
fn an_exit_is_open_only_while_its_bit_and_every_bit_it_needs_are_set() {
    let with = |gates: u32| Root4Data {
        gates,
        ..bytemuck::Zeroable::zeroed()
    };
    let all = CORE4 | NEW_CLAIMS | ATTACHED_EXITS;
    assert_eq!([NEW_CLAIMS, ATTACHED_EXITS], [2, 4]);
    for gates in 0..8 {
        let expected = if gates == all {
            Ok(())
        } else {
            Err(error!(OrderbookError::FeatureGateClosed))
        };
        assert_eq!(
            with(gates).require_open(ATTACHED_EXITS),
            expected,
            "{gates:#05b}"
        );
    }
    assert_eq!(with(all | 1 << 9).require_open(ATTACHED_EXITS), Ok(()));
    assert_eq!(
        with(CORE4).require_open(NEW_CLAIMS),
        Err(error!(OrderbookError::FeatureGateClosed))
    );
    assert_eq!(with(CORE4 | NEW_CLAIMS).require_open(NEW_CLAIMS), Ok(()));
}

/// The body of the function `name` in `source`, up to the next item.
fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source.find(name).unwrap();
    let rest = &source[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

/// The instructions sysvar of a transaction of `programs` with this data each, while the
/// one at `current` runs.
fn transaction_of(programs: &[(Pubkey, Vec<u8>)], current: u16) -> AccountInfo<'static> {
    use anchor_lang::solana_program::instruction::BorrowedInstruction;
    use solana_instructions_sysvar::{construct_instructions_data, store_current_index_checked};

    let borrowed: Vec<BorrowedInstruction> = programs
        .iter()
        .map(|(program_id, data)| BorrowedInstruction {
            program_id,
            accounts: vec![],
            data,
        })
        .collect();
    let mut data = construct_instructions_data(&borrowed);
    store_current_index_checked(&mut data, current).unwrap();
    let sysvar = crate::growth_tests::account(
        solana_instructions_sysvar::ID,
        solana_sdk_ids::sysvar::ID,
        data.len(),
        false,
        false,
    );
    crate::growth_tests::write(&sysvar, 0, &data);
    sysvar
}

#[test]
fn a_pass_runs_beside_the_price_sync_and_a_compute_budget_alone_and_only_as_itself() {
    use crate::instructions::v4_triggers::fire_alone;

    let fire = (
        crate::ID,
        crate::instruction::FireTriggersV4 {
            market_id: 1,
            max: 4,
        }
        .data(),
    );
    let sync = (
        crate::ID,
        crate::instruction::SyncPriceV4 { market_id: 1 }.data(),
    );
    let funding = (
        crate::ID,
        crate::instruction::UpdateFundingV4 { market_id: 1 }.data(),
    );
    let budget = (solana_sdk_ids::compute_budget::ID, vec![2, 0, 0, 0, 0]);
    let other = (Pubkey::new_unique(), fire.1.clone());
    let unknown = (Pubkey::new_unique(), vec![1, 2, 3]);

    for (programs, current) in [
        (vec![fire.clone()], 0),
        (vec![budget.clone(), sync.clone(), fire.clone()], 2),
        (vec![fire.clone(), sync.clone(), budget.clone()], 0),
    ] {
        assert_eq!(fire_alone(&transaction_of(&programs, current)), Ok(()));
    }
    for (programs, current) in [
        (vec![sync.clone(), funding.clone(), fire.clone()], 2),
        (vec![fire.clone(), funding.clone()], 0),
        (vec![fire.clone(), fire.clone()], 1),
        (vec![other.clone()], 0),
        (vec![sync.clone(), unknown.clone(), fire.clone()], 2),
        (vec![budget.clone(), other.clone(), fire.clone()], 2),
        (vec![fire.clone(), unknown.clone()], 0),
        (vec![unknown.clone(), fire.clone()], 0),
        (vec![sync.clone()], 0),
        (vec![fire.clone(), sync.clone()], 1),
    ] {
        assert_eq!(
            fire_alone(&transaction_of(&programs, current)),
            Err(error!(OrderbookError::FireNotAlone)),
            "{current} of {}",
            programs.len()
        );
    }
}

#[test]
fn setting_an_exit_reads_its_gate_and_firing_reads_none() {
    let source = include_str!("instructions/v4_triggers.rs");
    assert!(body_of(source, "pub fn set_trigger_v4(").contains("require_open(ATTACHED_EXITS)?;"));
    let fire = body_of(source, "pub fn fire_triggers_v4(");
    assert!(!fire.contains("require_open") && !fire.contains("require_core"));
}

#[test]
fn replacing_exits_reads_its_gate_and_listing_or_taking_them_all_back_reads_none() {
    let source = include_str!("instructions/v4_triggers.rs");
    assert!(
        body_of(source, "pub fn replace_trigger_v4(").contains("require_open(ATTACHED_EXITS)?;")
    );
    for ungated in ["pub fn list_exits_v4(", "pub fn cancel_exits_v4("] {
        let body = body_of(source, ungated);
        assert!(
            !body.contains("require_open") && !body.contains("require_core"),
            "{ungated} runs under any stop"
        );
    }
    for call in [
        "pub fn list_exits_v4(",
        "pub fn replace_trigger_v4(",
        "pub fn cancel_exits_v4(",
    ] {
        let body = body_of(source, call);
        assert!(
            !body.contains("msg!") && !body.contains("emit!") && !body.contains("set_return_data"),
            "{call} says nothing an observer reads"
        );
        assert!(
            body.contains("Context<ExitCallV4>"),
            "{call}: an exit call's accounts"
        );
    }
}

/// The accounts the struct `name` in `source` declares, in order, each with whether its
/// declaration makes it writable.
fn declared_accounts(source: &str, name: &str) -> Vec<(String, bool)> {
    let body = body_of(source, name);
    let mut writable = false;
    let mut accounts = Vec::new();
    for line in body.lines().map(str::trim) {
        if line.starts_with("#[account(") {
            writable = line.starts_with("#[account(mut");
        } else if let Some(field) = line.strip_prefix("pub ") {
            if let Some((account, _)) = field.split_once(':') {
                accounts.push((account.to_string(), writable));
            }
            writable = false;
        }
    }
    accounts
}

#[test]
fn the_cancels_the_sync_and_the_exit_calls_name_the_accounts_of_an_order_with_its_flags() {
    let order = declared_accounts(
        include_str!("instructions/v4_trading.rs"),
        "pub struct PlaceOrderV4<",
    );
    assert_eq!(order.len(), 11);
    let cancel = declared_accounts(
        include_str!("instructions/v4_exits.rs"),
        "pub struct CancelV4<",
    );
    assert_eq!(
        cancel, order,
        "cancel_order_v4, cancel_all_v4 and sync_view_v4"
    );
    let mut exit = declared_accounts(
        include_str!("instructions/v4_triggers.rs"),
        "pub struct ExitCallV4<",
    );
    assert_eq!(exit.pop(), Some(("heap".to_string(), true)));
    assert_eq!(exit, order, "every exit call");
}

macro_rules! instruction_sources {
    ($($file:literal),* $(,)?) => {
        [$(($file, include_str!(concat!("instructions/", $file)))),*]
    };
}

/// The next layout's instruction sources, each with its file name.
const INSTRUCTION_SOURCES: [(&str, &str); 25] = instruction_sources![
    "access.rs",
    "v4_attached_exits.rs",
    "v4_deposit_claims.rs",
    "v4_exits.rs",
    "v4_features.rs",
    "v4_funding.rs",
    "v4_inbox.rs",
    "v4_liquidation.rs",
    "v4_loss.rs",
    "v4_margin.rs",
    "v4_markets.rs",
    "v4_migration.rs",
    "v4_pool.rs",
    "v4_prices.rs",
    "v4_reconcile.rs",
    "v4_seats.rs",
    "v4_sessions.rs",
    "v4_settings.rs",
    "v4_shared.rs",
    "v4_sizing.rs",
    "v4_trading.rs",
    "v4_treasury.rs",
    "v4_triggers.rs",
    "v4_vault.rs",
    "v4_wind_down.rs",
];

/// The body of function `name` in instruction file `file`.
fn instruction_body(file: &str, name: &str) -> &'static str {
    let (_, source) = INSTRUCTION_SOURCES
        .iter()
        .find(|(named, _)| *named == file)
        .unwrap();
    body_of(source, &format!("fn {name}"))
}

/// The engine's calls that can change a position, as the program makes them.
const TRADES: [&str; 7] = [
    "matched(",
    "place_shared_order(",
    "fired_exits(",
    "liquidate(",
    "place_for_vault(",
    "settle_wound_down(",
    "place_order_under(",
];

/// The functions of `source`, outside its test module, whose code calls `call`.
fn callers_of(source: &str, call: &str) -> Vec<String> {
    let code = source.split("\n#[cfg(test)]\nmod ").next().unwrap();
    let mut function = None;
    let mut callers = Vec::new();
    for line in code.lines() {
        let item = line
            .strip_prefix("pub(crate) fn ")
            .or_else(|| line.strip_prefix("pub fn "))
            .or_else(|| line.strip_prefix("fn "));
        if let Some(item) = item {
            function = item.split(['(', '<']).next();
        }
        if line.contains(call) && !line.trim_start().starts_with("//") {
            let name = function.unwrap().to_string();
            if !callers.contains(&name) {
                callers.push(name);
            }
        }
    }
    callers
}

/// A call that may trade reads every seat whole (`every_seat_pool`, directly or through
/// `exit_call_accounts`), since a fill may touch any maker. Each one that can change a
/// position names the wait bits its fills write right after it builds the store and before
/// it trades; the engine refuses a position change through a store without them. Every
/// other caller is named here as changing no position, so a new caller is classified
/// before it ships.
#[test]
fn every_call_that_may_trade_names_the_wait_bits_of_its_fills_before_it_trades() {
    let trading = [
        ("v4_trading.rs", "place_order_v4"),
        ("v4_shared.rs", "place_shared_order_v4"),
        ("v4_triggers.rs", "fire_triggers_v4"),
        ("v4_liquidation.rs", "liquidated_v4"),
        ("v4_vault.rs", "vault_place_v4"),
        ("v4_wind_down.rs", "settled"),
    ];
    let unmoved = [
        ("v4_liquidation.rs", "reconciled_markets"),
        ("v4_reconcile.rs", "reconcile_scan_v4"),
        ("v4_triggers.rs", "exit_call_accounts"),
        ("v4_triggers.rs", "set_trigger_v4"),
        ("v4_triggers.rs", "cancel_trigger_v4"),
        ("v4_triggers.rs", "replace_trigger_v4"),
        ("v4_triggers.rs", "list_exits_v4"),
        ("v4_triggers.rs", "cancel_exits_v4"),
    ];
    let mut callers = Vec::new();
    for (file, source) in INSTRUCTION_SOURCES {
        for call in ["every_seat_pool(", "exit_call_accounts("] {
            for name in callers_of(source, call) {
                if !callers.contains(&(file, name.clone())) {
                    callers.push((file, name));
                }
            }
        }
    }
    let mut classified: Vec<(&str, String)> = trading
        .iter()
        .chain(&unmoved)
        .map(|(file, name)| (*file, name.to_string()))
        .collect();
    callers.sort();
    classified.sort();
    assert_eq!(callers, classified, "every caller is classified");
    for (file, name) in trading {
        let body = instruction_body(file, name);
        let stored = body
            .find("PoolAccounts::store")
            .or_else(|| body.find("pool.store()"))
            .unwrap_or_else(|| panic!("{name} builds no store"));
        let traded = TRADES
            .iter()
            .filter_map(|trade| body.find(trade))
            .min()
            .unwrap_or_else(|| panic!("{name} never trades"));
        assert!(
            body[stored..traded].contains(".set_group_waits("),
            "{name} names no wait bits between its store and its trade"
        );
    }
    for (file, name) in unmoved {
        let body = instruction_body(file, name);
        for trade in TRADES {
            assert!(!body.contains(trade), "{name} trades through {trade}");
        }
    }
}

/// A fill on a crypto market while a stock market's incident is open, taken through the
/// steps `place_order_v4` takes in its order: the rows of every perp market read from the
/// page, the store of every seat, the wait bits read from those rows, then the order.
mod fills_bind {
    use bytemuck::Zeroable;
    use noirwire_orderbook_engine::{
        deposit, init_risk_page, place_order_under, take_seat, wait_bits_of, Asset, BookHeader,
        Fills, Journal, JournalEntry, MinimumNotional, NewOrder, OrderType, Pool, Price, RiskRow,
        Side, Trader, Trading, MAX_FILLS, ORACLE_DISLOCATED, PLACE_JOURNAL_EXTRA_ENTRIES,
    };

    use super::*;
    use crate::growth_tests::{bytes_of, ledger_of, write};
    use crate::instructions::v4_loss::MIN_PROFIT_WAIT;
    use crate::loader::load_next_ledger_mut;
    use crate::market::{env, MarketAccounts};
    use crate::pool::{
        pool_page_len, sidecar_len, write_page_number, PoolAccounts, PoolPageData, SidecarData,
        POOL_SEED, SIDECAR_SEED,
    };
    use crate::risk::RiskTable;
    use crate::state::{
        BookData, MarketData, PriceData, RollupAccount, HEADER_LEN, LAYOUT_V4, MIN_SEATS,
    };
    use crate::trigger_tests::{market_stamped, perp_params, stamped};
    use crate::v4::{put_row, PageStamp, RiskPageData};

    const CRYPTO: u8 = 0;
    const STOCK_ID: u8 = 1;
    const STOCK: u8 = 1;
    const PERPS: u64 = 0b11;
    const NOW: i64 = 278 * 3_600;
    const MARK: u64 = 1_000;
    const LOTS: u64 = 10;
    const FUNDS: u64 = 100_000;
    const SLOTS: u32 = 64;

    fn mark() -> Price {
        Price {
            price: MARK,
            publish_time: NOW,
            accepted_at: NOW,
        }
    }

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

    /// Crypto market 0 with its accounts, and stock market 1 on the same risk page, its
    /// row `stock`; the pool is on.
    struct Floor {
        exchange: Exchange,
        ledger: AccountInfo<'static>,
        market: AccountInfo<'static>,
        book: AccountInfo<'static>,
        price: AccountInfo<'static>,
        page: AccountInfo<'static>,
        pool: Vec<AccountInfo<'static>>,
    }

    impl Floor {
        fn new(stock: RiskRow) -> Floor {
            let mut exchange = Exchange {
                layout: LAYOUT_V4,
                perp_markets: 2,
                ..live_exchange(Pubkey::new_unique())
            };
            exchange.quote.ok_until = i64::MAX;
            let market = market_stamped::<MarketData>(CRYPTO, MarketData::LEN);
            {
                let mut data = load_mut::<MarketData>(&market, Scope::Market(CRYPTO)).unwrap();
                data.params = perp_params(CRYPTO);
                data.capacity = 8;
            }
            let book = market_stamped::<BookData>(CRYPTO, BookData::LEN);
            load_mut::<BookData>(&book, Scope::Market(CRYPTO))
                .unwrap()
                .book
                .header = BookHeader {
                market_id: CRYPTO,
                last_funding_time: NOW,
                ..BookHeader::zeroed()
            };
            let price = market_stamped::<PriceData>(CRYPTO, PriceData::LEN);
            load_mut::<PriceData>(&price, Scope::Market(CRYPTO))
                .unwrap()
                .price = mark();
            let page = market_stamped::<RiskPageData>(0, RiskPageData::LEN);
            init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
            let crypto = RiskRow::default()
                .mirrored(&perp_params(CRYPTO), &mark(), &BookHeader::zeroed())
                .unwrap();
            put_row(&page, CRYPTO, &crypto, 0, PageStamp::Off).unwrap();
            put_row(&page, STOCK_ID, &stock, 0, PageStamp::Off).unwrap();
            Floor {
                exchange,
                ledger: ledger_of(MIN_SEATS),
                market,
                book,
                price,
                page,
                pool: core::iter::once(sidecar())
                    .chain((1..=8).map(pool_page))
                    .collect(),
            }
        }

        fn funded(&self, key: u8) -> u32 {
            let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
            let mut engine = ledger.engine();
            let seat = take_seat(&mut engine, &[key; 32]).unwrap();
            deposit(&mut engine, seat, Asset::Collateral, FUNDS).unwrap();
            seat
        }

        /// One order of seat `seat`, owned by `key`, on market 0 at the mark, as
        /// `place_order_v4` runs it.
        fn place(&self, (seat, key): (u32, u8), side: Side, order_type: OrderType) -> u64 {
            let key = [key; 32];
            let mut risk = RiskTable::next_layout();
            risk.add_pages(
                core::slice::from_ref(&self.page),
                PERPS,
                PERPS,
                Some(CRYPTO),
            )
            .unwrap();
            let (sidecar, pages) = self.pool.split_first().unwrap();
            let mut pool = PoolAccounts::load_apart(sidecar, pages, MIN_SEATS).unwrap();
            let mut store = pool.store().unwrap();
            store.set_group_waits(risk.group_waits(PERPS, NOW, MIN_PROFIT_WAIT).unwrap());
            let mut ledger = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
            let mut loaded =
                MarketAccounts::load(&self.market, &self.book, &self.price, CRYPTO).unwrap();
            risk.set(CRYPTO, loaded.risk()).unwrap();
            let env = env(&self.exchange, NOW, &risk.markets);
            let mut entries = vec![JournalEntry::zeroed(); MAX_FILLS + PLACE_JOURNAL_EXTRA_ENTRIES];
            let mut journal = Journal::new(&mut entries);
            let mut fills = Fills::new();
            place_order_under(
                &mut ledger.engine(),
                &mut loaded.as_engine(),
                &mut journal,
                Some(&mut store),
                &env,
                Trader { seat, owner: &key },
                &NewOrder {
                    side,
                    order_type,
                    price: MARK,
                    size: LOTS,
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

        fn wait_bits(&self, seat: u32) -> u8 {
            wait_bits_of(&bytes_of(&self.pool[0])[SidecarData::LEN..], seat).unwrap()
        }
    }

    /// Both seats of a fill on the crypto market are bound to the stocks' wait while the
    /// stock market's incident is open, and to nothing once it is settled and its wait has
    /// passed. Resting the maker's order binds nothing.
    #[test]
    fn place_order_v4_binds_maker_and_taker_of_a_fill_during_a_wait() {
        let stock = RiskRow {
            asset_class: STOCK,
            ..RiskRow::default()
                .mirrored(&perp_params(STOCK_ID), &mark(), &BookHeader::zeroed())
                .unwrap()
        };
        let open = RiskRow {
            oracle_health: ORACLE_DISLOCATED,
            incident_open: 1,
            ..stock
        };
        for (row, bound) in [(open, 0b010), (stock, 0)] {
            let floor = Floor::new(row);
            let maker = floor.funded(7);
            let taker = floor.funded(8);
            assert_eq!(floor.place((maker, 7), Side::Ask, OrderType::Limit), 0);
            assert_eq!(floor.wait_bits(maker), 0, "a resting order trades nothing");
            assert_eq!(
                floor.place((taker, 8), Side::Bid, OrderType::ImmediateOrCancel),
                LOTS
            );
            assert_eq!(
                (floor.wait_bits(maker), floor.wait_bits(taker)),
                (bound, bound)
            );
        }
    }
}

mod sidecar {
    use super::*;

    use crate::growth_tests::write;
    use crate::pool::{ready_sidecar, sidecar_len, SidecarData};
    use crate::state::{RollupAccount, HEADER_LEN};
    use crate::trigger_tests::stamped;

    /// A ready sidecar `rows` rows long whose prefix states `capacity` and `rows_ready`.
    fn sidecar(rows: usize, capacity: u32, rows_ready: u32) -> AccountInfo<'static> {
        let info = stamped(
            SidecarData::TAG,
            SidecarData::SEED,
            &[],
            0,
            sidecar_len(rows).unwrap(),
        );
        write(&info, HEADER_LEN, &capacity.to_le_bytes());
        write(&info, HEADER_LEN + 4, &rows_ready.to_le_bytes());
        info
    }

    #[test]
    fn a_sidecar_is_read_only_when_its_length_and_prefix_both_hold_every_seat() {
        let seats = 16;
        let read = |info: AccountInfo<'static>| ready_sidecar(&info, seats).map(|_| ());
        assert_eq!(read(sidecar(seats, 16, 16)), Ok(()));
        for (rows, capacity, rows_ready, what) in [
            (seats, 15, 16, "a prefix stating one seat fewer"),
            (seats, 17, 16, "a prefix stating one seat more"),
            (seats, 16, 15, "a row not set up"),
            (seats, 0, 0, "a prefix never written"),
            (seats + 1, 17, 17, "a row more than the ledger has seats"),
            (seats - 1, 15, 15, "a row fewer than the ledger has seats"),
        ] {
            assert_eq!(
                read(sidecar(rows, capacity, rows_ready)),
                Err(error!(OrderbookError::WrongSize)),
                "{what}"
            );
        }
    }
}

#[cfg(feature = "test-oracle")]
mod test_network {
    use super::*;
    use noirwire_orderbook_engine::{MarketParams, STATUS_PAUSED};

    use crate::growth_tests::write;
    use crate::instructions::price_source::rebind_to_feed;
    use crate::instructions::setup::checked_new_market;
    use crate::instructions::{MarketSettings, PriceSourceSettings};
    use crate::state::{BookData, MarketData, PriceData, RollupAccount};
    use crate::trigger_tests::{market_stamped, perp_params};
    use crate::v4::{ROOT4_SEED, STATS4_SEED};

    /// `settings` of a perp bound to feed number `feed`, zero for none.
    fn perp_bound_to(feed: u32) -> MarketSettings {
        let settings = settings(KIND_PERP, 8);
        MarketSettings {
            price_source: PriceSourceSettings {
                feed,
                ..settings.price_source
            },
            ..settings
        }
    }

    #[test]
    fn a_market_created_with_no_feed_bound_keeps_the_decimals_it_was_created_with_when_a_feed_is_bound_later(
    ) {
        let exchange = next_exchange(Pubkey::new_unique());
        for decimals in [8, 5, 3] {
            let (params, unbound) =
                checked_new_market(&exchange, 7, &perp_bound_to(0), 0, decimals).unwrap();
            assert_eq!(unbound.expo, -decimals, "stored at creation");
            let market = market_stamped::<MarketData>(7, MarketData::LEN);
            let book = market_stamped::<BookData>(7, BookData::LEN);
            let feed = market_stamped::<PriceData>(7, PriceData::LEN);
            load_mut::<MarketData>(&market, Scope::Market(7))
                .unwrap()
                .params = MarketParams {
                status: STATUS_PAUSED,
                ..params
            };
            load_mut::<PriceData>(&feed, Scope::Market(7))
                .unwrap()
                .binding = unbound;
            rebind_to_feed(
                &mut load_mut::<MarketData>(&market, Scope::Market(7)).unwrap(),
                &mut load_mut::<BookData>(&book, Scope::Market(7)).unwrap(),
                &feed,
                7,
                105,
                1_000,
            )
            .unwrap();
            let (_, bound_at_creation) =
                checked_new_market(&exchange, 7, &perp_bound_to(105), 0, decimals).unwrap();
            assert_eq!(
                load::<PriceData>(&feed, Scope::Market(7)).unwrap().binding,
                bound_at_creation,
                "{decimals} decimals: the later binding is the one a market created bound to \
                 the feed has"
            );
        }
    }

    fn dev_activate(
        perp_markets: u8,
        markets: Vec<AccountInfo<'static>>,
    ) -> core::result::Result<(), ProgramError> {
        let admin = Pubkey::new_unique();
        let mut accounts = vec![
            signer(admin),
            exchange_account(Exchange {
                perp_markets,
                ..live_exchange(admin)
            }),
            at(address(&[ROOT4_SEED])),
            at(address(&[RISK_SEED, &[0]])),
            at(address(&[STATS4_SEED])),
            at(EPHEMERAL_VAULT_ID),
            at(MAGIC_PROGRAM_ID),
        ];
        accounts.extend(markets);
        run(accounts, crate::instruction::DevActivateV4 {}.data())
    }

    /// A perp market's three accounts, ready unless `ready` is false.
    fn perp_market(market_id: u8, ready: bool) -> Vec<AccountInfo<'static>> {
        let market = market_stamped::<MarketData>(market_id, MarketData::LEN);
        load_mut::<MarketData>(&market, Scope::Market(market_id))
            .unwrap()
            .params = perp_params(market_id);
        if !ready {
            write(&market, 8, &[0]);
        }
        vec![
            market,
            market_stamped::<BookData>(market_id, BookData::LEN),
            market_stamped::<PriceData>(market_id, PriceData::LEN),
        ]
    }

    /// The market address of each id in `ids`, with no account there.
    fn absent(ids: impl IntoIterator<Item = u8>) -> Vec<AccountInfo<'static>> {
        ids.into_iter()
            .map(|id| at(address(&[MARKET_SEED, &[id]])))
            .collect()
    }

    #[test]
    fn the_accounts_activation_reads_rows_from_must_name_every_market_id_below_the_limit() {
        use crate::instructions::v4_markets::rows_of_existing_markets;
        let named_one = perp_market(0, true);
        assert_eq!(
            rows_of_existing_markets(&named_one).map(|rows| rows.len()),
            Err(error!(OrderbookError::MarketDataMissing)),
            "a list that names market 0 alone leaves ids 1 to 7 unaccounted for"
        );
        let mut named_all = perp_market(0, true);
        named_all.extend(absent(1..8));
        assert_eq!(
            rows_of_existing_markets(&named_all).map(|rows| rows.len()),
            Ok(1)
        );
    }

    #[test]
    fn activation_is_refused_unless_every_market_id_below_the_limit_is_named() {
        assert_eq!(
            dev_activate(1, perp_market(0, true)),
            refused_with(OrderbookError::MarketDataMissing),
            "ids 1 to 7 are not named"
        );
        let mut one_short = perp_market(0, true);
        one_short.extend(absent(1..7));
        assert_eq!(
            dev_activate(1, one_short),
            refused_with(OrderbookError::MarketDataMissing),
            "id 7 is not named"
        );
    }

    #[test]
    fn a_market_that_exists_is_named_by_its_three_accounts_and_must_be_ready() {
        let mut unfinished = perp_market(0, true);
        unfinished.extend(perp_market(1, false));
        unfinished.extend(absent(2..8));
        assert_eq!(
            dev_activate(1, unfinished),
            refused_with(OrderbookError::NotReady)
        );
        let mut by_address_alone = perp_market(0, true);
        by_address_alone.extend(absent(1..7));
        by_address_alone.push(perp_market(7, true).remove(0));
        assert_eq!(
            dev_activate(1, by_address_alone),
            refused_with(OrderbookError::MalformedRemainingAccounts)
        );
    }

    #[test]
    fn an_id_named_by_another_address_is_refused() {
        let mut misnamed = perp_market(0, true);
        misnamed.extend(absent([2, 2, 3, 4, 5, 6, 7]));
        assert_eq!(
            dev_activate(1, misnamed),
            refused_with(OrderbookError::WrongDerivation)
        );
    }
}

mod heap_room {
    use super::*;

    use crate::instructions::v4_triggers::{
        heap_capacity_of, publish_heap_capacity, published_steps, require_heap_room,
        require_heaps_hold, HEAP_CREATE_ENTRIES, HEAP_GROW_ENTRIES, HEAP_MAX_ENTRIES,
        HEAP_MAX_STEPS,
    };
    use crate::layout::gate_of;
    use crate::state::{MAX_SEATS, MIN_SEATS};
    use noirwire_orderbook_engine::MARKET_IDS;

    const SEATS: u32 = MIN_SEATS as u32;

    /// The fewest growth steps of a heap of two entries a seat of a ledger of `seats`.
    fn steps_for(seats: u32) -> u16 {
        (1..=HEAP_MAX_STEPS)
            .find(|steps| heap_capacity_of(*steps) >= 2 * seats)
            .unwrap()
    }

    fn steps_for_the_ledger() -> u16 {
        steps_for(SEATS)
    }

    /// A root record with attached exits' prerequisites set, markets `perps` created as
    /// perps and `spots` as spot markets, each perp's heap published at the steps given.
    fn root_with(perps: &[(u8, u16)], spots: &[u8]) -> AccountInfo<'static> {
        let info = root4(CORE4 | NEW_CLAIMS);
        for (id, steps) in perps {
            {
                let mut root = load_mut::<Root4Data>(&info, Scope::Global).unwrap();
                root.created_mask |= 1 << id;
                root.perp_mask |= 1 << id;
            }
            if *steps != 0 {
                publish_heap_capacity(&info, *id, heap_capacity_of(*steps)).unwrap();
            }
        }
        {
            let mut root = load_mut::<Root4Data>(&info, Scope::Global).unwrap();
            for id in spots {
                root.created_mask |= 1 << id;
            }
        }
        info
    }

    fn published(root: &AccountInfo, id: u8) -> u16 {
        published_steps(
            &load::<Root4Data>(root, Scope::Global).unwrap(),
            usize::from(id),
        )
    }

    fn gates_of(root: &AccountInfo) -> u32 {
        load::<Root4Data>(root, Scope::Global).unwrap().gates
    }

    #[test]
    fn attached_exits_are_refused_while_one_perp_market_has_a_heap_short_of_two_entries_a_seat() {
        let admin = Pubkey::new_unique();
        let full = steps_for_the_ledger();
        let all = CORE4 | NEW_CLAIMS | ATTACHED_EXITS;
        for (perps, what) in [
            (vec![(1, full), (9, full - 1)], "one heap a step short"),
            (vec![(1, full), (9, 0)], "one perp market with no heap"),
            (vec![(55, 1)], "a heap as it is created"),
        ] {
            let root = root_with(&perps, &[]);
            assert_eq!(
                set_features(admin, admin, root.clone(), all),
                refused_with(OrderbookError::HeapShort),
                "{what}"
            );
            assert_eq!(
                gates_of(&root),
                CORE4 | NEW_CLAIMS,
                "{what}: nothing written"
            );
        }
        let root = root_with(&[(1, full), (9, full)], &[3]);
        assert_eq!(
            set_features(admin, admin, root.clone(), all),
            Ok(()),
            "every perp heap full size, and a spot market needs none"
        );
        assert_eq!(gates_of(&root), all);
        assert_eq!(
            set_features(admin, admin, root_with(&[], &[]), all),
            Ok(()),
            "no perp market, nothing to hold"
        );
    }

    #[test]
    fn a_short_heap_never_stops_a_bit_from_clearing_or_a_set_bit_from_staying() {
        let admin = Pubkey::new_unique();
        let short = root_with(&[(1, 1)], &[]);
        let all = CORE4 | NEW_CLAIMS | ATTACHED_EXITS;
        load_mut::<Root4Data>(&short, Scope::Global).unwrap().gates = all;
        assert_eq!(
            set_features(admin, admin, short.clone(), all & !CORE4),
            Ok(()),
            "clearing the core switch with attached exits stored"
        );
        assert_eq!(
            set_features(admin, admin, short.clone(), all),
            Ok(()),
            "setting the core switch again, attached exits already stored"
        );
        assert_eq!(
            set_features(admin, admin, short.clone(), CORE4 | NEW_CLAIMS),
            Ok(()),
            "clearing attached exits"
        );
        assert_eq!(
            set_features(admin, admin, short.clone(), all),
            refused_with(OrderbookError::HeapShort),
            "setting it again"
        );
    }

    #[test]
    fn the_rule_is_two_entries_a_seat_on_the_heaps_own_capacity() {
        for seats in [1, 2, 2_048, 4_017, 34_492] {
            assert_eq!(require_heap_room(2 * seats, seats), Ok(()), "{seats} seats");
            assert_eq!(
                require_heap_room(2 * seats - 1, seats),
                Err(error!(OrderbookError::HeapShort)),
                "{seats} seats"
            );
        }
        assert_eq!(require_heap_room(0, 0), Ok(()));
        let root = Root4Data {
            created_mask: u64::MAX,
            perp_mask: 1 << 4,
            ..bytemuck::Zeroable::zeroed()
        };
        assert_eq!(
            require_heaps_hold(&root, 1),
            Err(error!(OrderbookError::HeapShort)),
            "a perp market with no heap holds nothing"
        );
        let source = include_str!("instructions/v4_triggers.rs");
        assert!(body_of(source, "pub fn set_trigger_v4(")
            .contains("require_heap_room(heap.capacity(), accounts.exchange.seat_capacity)?;"));
        let features = include_str!("instructions/v4_features.rs");
        assert!(body_of(features, "pub fn set_features_v4(")
            .contains("require_heaps_hold(&root, accounts.exchange.seat_capacity)?;"));
    }

    #[test]
    fn the_heap_of_the_largest_ledger_is_published_past_255_steps_and_holds_it() {
        let most = steps_for(MAX_SEATS as u32);
        assert_eq!(most, HEAP_MAX_STEPS);
        assert_eq!(
            (most, heap_capacity_of(most)),
            (352, 68_991),
            "two entries a seat of the largest ledger, in whole growth steps"
        );
        assert_eq!(steps_for(8_192), 84);
        assert_eq!(heap_capacity_of(84), 16_463);
        for steps in [1, 84, 255, 256, 257, 300, most] {
            let root = root_with(&[(55, steps), (0, 2)], &[]);
            assert_eq!(published(&root, 55), steps, "{steps} steps");
            assert_eq!(published(&root, 0), 2, "the other market is untouched");
        }
        let root = root_with(&[(3, 256)], &[]);
        assert_ne!(published(&root, 3), 0, "a heap at 256 steps is a heap");
        publish_heap_capacity(&root, 3, heap_capacity_of(255)).unwrap();
        assert_eq!(published(&root, 3), 255, "the ninth bit is cleared too");
        assert!(publish_heap_capacity(&root, 3, heap_capacity_of(most + 1)).is_err());

        let seats = MAX_SEATS as u32;
        let load = |root: &AccountInfo| *load::<Root4Data>(root, Scope::Global).unwrap();
        assert_eq!(
            require_heaps_hold(&load(&root_with(&[(1, most), (40, most)], &[])), seats),
            Ok(())
        );
        assert_eq!(
            require_heaps_hold(&load(&root_with(&[(1, most), (40, most - 1)], &[])), seats),
            Err(error!(OrderbookError::HeapShort))
        );
    }

    #[test]
    fn the_published_steps_are_the_capacity_add_and_grow_write_and_nothing_else_writes_them() {
        assert_eq!(heap_capacity_of(0), 0);
        assert_eq!(heap_capacity_of(1), HEAP_CREATE_ENTRIES);
        let mut steps = 1u16;
        while heap_capacity_of(steps) + HEAP_GROW_ENTRIES <= HEAP_MAX_ENTRIES {
            assert_eq!(
                heap_capacity_of(steps + 1),
                heap_capacity_of(steps) + HEAP_GROW_ENTRIES
            );
            steps += 1;
        }
        assert_eq!(
            (steps, heap_capacity_of(steps)),
            (HEAP_MAX_STEPS, HEAP_MAX_ENTRIES),
            "the largest heap a growth can reach"
        );
        assert!(heap_capacity_of(steps) / 2 >= MAX_SEATS as u32);
        assert_eq!(MARKET_IDS, 56, "one byte a market id at 192 to 247");

        let source = include_str!("instructions/v4_triggers.rs");
        let read = body_of(source, "pub fn published_steps(");
        let publish = body_of(source, "fn publish_heap_capacity(");
        assert_eq!(
            source.matches(".heap_steps").count(),
            read.matches(".heap_steps").count() + publish.matches(".heap_steps").count(),
            "one read, published_steps, and one write, publish_heap_capacity"
        );
        assert!(publish
            .contains("heap_steps_of(capacity)\n        .ok_or(OrderbookError::InvalidGrowth)?"));
        assert!(publish.contains(".heap_steps\n        .get_mut("));
        assert!(body_of(source, "pub fn add_heap_v4(")
            .contains("publish_heap_capacity(&accounts.root4, market_id, HEAP_CREATE_ENTRIES)"));
        let grow = body_of(source, "pub fn grow_heap_v4(");
        assert!(grow.contains(
            "let capacity = TriggerHeap::open(&mut data).map_err(engine)?.capacity();\n    publish_heap_capacity(&accounts.root4, market_id, capacity)"
        ));
        assert_eq!(source.matches("publish_heap_capacity(&").count(), 2);
        let migration = include_str!("instructions/v4_migration.rs");
        assert!(body_of(migration, "pub fn migrate_heap_v4(")
            .contains("publish_heap_capacity(&accounts.root4, market_id, capacity)?;"));
        for file in [
            include_str!("instructions/v4_features.rs"),
            include_str!("instructions/v4_markets.rs"),
            include_str!("instructions/v4_settings.rs"),
            migration,
            include_str!("v4.rs"),
        ] {
            let code: String = file.split_whitespace().collect();
            for write in [
                "heap_steps[",
                "heap_steps.get_mut",
                "heap_steps.iter_mut",
                "heap_steps_high=",
                "heap_steps_high|=",
                "heap_steps_high&=",
            ] {
                assert!(!code.contains(write), "nothing else writes it: {write}");
            }
        }
    }

    #[test]
    fn no_instruction_grows_the_ledger_under_the_next_layout() {
        let next = next_exchange(Pubkey::new_unique());
        for name in ["extend_ledger", "create_ledger", "finalize_ledger"] {
            assert_eq!(
                next.require_layout(gate_of(name), false),
                Err(error!(OrderbookError::LayoutAlreadyActive)),
                "{name}"
            );
        }
        let assignments: Vec<&str> = [
            include_str!("instructions/setup.rs"),
            include_str!("instructions/exchange.rs"),
        ]
        .into_iter()
        .flat_map(|file| file.lines())
        .filter(|line| line.contains("seat_capacity = "))
        .collect();
        assert_eq!(assignments.len(), 3, "{assignments:?}");
        for (file, name) in [
            (
                include_str!("instructions/setup.rs"),
                "pub fn finalize_ledger(",
            ),
            (
                include_str!("instructions/setup.rs"),
                "pub fn extend_ledger(",
            ),
        ] {
            assert!(body_of(file, name).contains("require_gate!"), "{name}");
        }
    }

    #[test]
    fn an_order_and_a_liquidation_open_places_only_on_their_own_market_while_it_has_a_heap() {
        let triggers = include_str!("instructions/v4_triggers.rs");
        let opening = body_of(triggers, "pub fn open_places(");
        for read in [
            "require_open(ATTACHED_EXITS).is_ok()",
            "published_steps(&root, usize::from(market_id)) != 0",
        ] {
            assert!(opening.contains(read), "{read}");
        }
        let call = "open_places(&accounts.root4, market_id, overflow.as_mut())?;";
        for (file, name) in [
            (
                include_str!("instructions/v4_trading.rs"),
                "pub fn place_order_v4(",
            ),
            (
                include_str!("instructions/v4_liquidation.rs"),
                "fn liquidated_v4(",
            ),
        ] {
            assert!(body_of(file, name).contains(call), "{name}");
        }
    }
}

#[test]
fn a_next_layout_call_takes_at_most_fifteen_steps_whatever_the_exchange_allows() {
    let admin = Pubkey::new_unique();
    for (exchange, most) in [
        (next_exchange(admin), NEXT_LAYOUT_MAX_STEPS),
        (live_exchange(admin), MAX_STEPS_LIMIT),
    ] {
        let exchange = Exchange {
            max_steps: MAX_STEPS_LIMIT,
            ..exchange
        };
        assert_eq!(
            crate::market::env(&exchange, 0, &[]).max_steps,
            u32::from(most)
        );
        let lower = Exchange {
            max_steps: 3,
            ..exchange
        };
        assert_eq!(crate::market::env(&lower, 0, &[]).max_steps, 3);
    }
    assert_eq!(NEXT_LAYOUT_MAX_STEPS, 15);
}

#[test]
fn a_next_layout_order_has_one_step_bound_whatever_its_class() {
    let exchange = Exchange {
        max_steps: MAX_STEPS_LIMIT,
        ..next_exchange(Pubkey::new_unique())
    };
    for (extended, steps) in [(false, 13), (true, 12)] {
        assert_eq!(
            exchange.place_steps(extended),
            steps,
            "extension {extended}: plain, with exits or reduce-only alike"
        );
    }
    let lower = Exchange {
        max_steps: 8,
        ..exchange
    };
    assert_eq!(
        lower.place_steps(true),
        8,
        "an exchange set below the bound keeps its own"
    );
    for (call, file) in [
        ("v4_trading.rs", include_str!("instructions/v4_trading.rs")),
        ("v4_vault.rs", include_str!("instructions/v4_vault.rs")),
    ] {
        assert!(
            file.contains("place_steps(extended)"),
            "{call}: the order's class does not set its steps"
        );
    }
    assert!(
        include_str!("instructions/v4_trading.rs").contains("metered: true"),
        "a next-layout order's walk shares its step limit"
    );
    for extended in [false, true] {
        let units = exchange.place_steps(extended) as u32 * noirwire_orderbook_engine::STEP_UNITS;
        assert_eq!(
            units / noirwire_orderbook_engine::FILL_UNITS,
            6,
            "extension {extended}: the most one order fills"
        );
    }
}

#[test]
fn a_page_publishes_only_whether_it_runs_low_and_reads_low_until_it_grows() {
    let never = <PageSupply as bytemuck::Zeroable>::zeroed();
    let fresh = PageSupply::published(never, 100, 30);
    assert_eq!(
        (fresh.capacity, fresh.low, fresh.reserved),
        (100, 0, [0; 3]),
        "30 of 100 free is not low"
    );
    assert_eq!(
        PageSupply::published(fresh, 100, 31),
        fresh,
        "a release moves no byte"
    );
    let low = PageSupply::published(fresh, 100, 29);
    assert_eq!(low.low, 1, "29 of 100 free is low");
    assert_eq!(
        PageSupply::published(low, 100, 28),
        low,
        "a claim on a low page moves no byte"
    );
    assert_eq!(
        PageSupply::published(low, 100, 100),
        low,
        "slots freed on a low page leave it low"
    );
    assert_eq!(
        PageSupply::published(low, 180, 110).low,
        0,
        "a grown page is read afresh"
    );
    assert_eq!(PageSupply::published(low, 180, 53).low, 1);
    assert_eq!(
        PageSupply::published(never, 100, 29).low,
        1,
        "a first publish reads the page as it is"
    );
    assert_eq!(
        PageSupply::published(never, u32::MAX, u32::MAX).low,
        0,
        "no overflow at the largest page"
    );
}

mod place_heap {
    use super::*;
    use crate::instructions::v4_attached_exits::split_published_heap;
    use crate::instructions::v4_triggers::HeapData;
    use crate::state::RollupAccount;
    use crate::trigger_tests::market_stamped;

    fn heap_of(market_id: u8) -> AccountInfo<'static> {
        market_stamped::<HeapData>(market_id, HeapData::LEN)
    }

    /// The accounts left beside the heap, when the call is not refused.
    fn left(
        remaining: &[AccountInfo<'static>],
        published: bool,
    ) -> core::result::Result<usize, ProgramError> {
        split_published_heap(remaining, published, 7)
            .map(|(rest, _)| rest.len())
            .map_err(ProgramError::from)
    }

    #[test]
    fn a_place_without_the_published_heap_is_refused_before_the_book_is_read() {
        let page = at(Pubkey::new_unique());
        for remaining in [
            vec![],
            vec![page.clone()],
            vec![heap_of(8)],
            vec![heap_of(7), page.clone()],
        ] {
            assert_eq!(
                left(&remaining, true),
                Err(ProgramError::Custom(u32::from(
                    OrderbookError::MarketMismatch
                ))),
                "{} accounts",
                remaining.len()
            );
        }
        assert_eq!(left(&[page, heap_of(7)], true), Ok(1));
    }

    #[test]
    fn a_place_on_a_market_with_no_published_heap_takes_none() {
        let page = at(Pubkey::new_unique());
        assert_eq!(left(&[], false), Ok(0));
        assert_eq!(left(&[page, heap_of(7)], false), Ok(2));
    }
}
