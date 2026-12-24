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
use crate::layout_tests::settings;
use crate::loader::{load, load_mut, Scope};
use crate::state::{
    Exchange, BOOK_SEED, LAYOUT_V4, MARKET_SEED, PERMISSION_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::trigger_tests::global;
use crate::v4::{Root4Data, ATTACHED_EXITS, CORE4, NEW_CLAIMS, RISK_SEED};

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
    use crate::v4::{named_pages, page_of, put_row, RiskPageData};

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
        put_row(&rowed, market_id, &row, 0).unwrap();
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

/// Whether the admin may go from `stored` to `gates`, stated case by case: bits 0 to 2
/// only, and at most one newly set bit, which is bit 0, or bit 1 beside bit 0, or bit 2
/// beside bits 0 and 1.
fn may_set(stored: u32, gates: u32) -> bool {
    let has = |bit: u32| gates & (1 << bit) != 0;
    let added = gates & !stored;
    gates < 8
        && match added {
            0 | 1 => true,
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
