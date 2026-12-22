//! The next layout's instructions through the program's own entry point, as far as a call
//! runs before it reaches the rollup: what activation, market creation and the feature
//! switch refuse, and the price source a market of the next layout is created with.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::KIND_PERP;

use crate::errors::OrderbookError;
use crate::growth_tests::{at, exchange_account, live_exchange, refused_with, run, signer};
use crate::layout_tests::settings;
use crate::loader::{load, load_mut, Scope};
use crate::state::{
    Exchange, BOOK_SEED, LAYOUT_V4, MARKET_SEED, PERMISSION_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::trigger_tests::global;
use crate::v4::{Root4Data, CORE4, RISK_SEED};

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
        at(address(&[RISK_SEED, &[market_id / 8]])),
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
    use crate::v4::ROOT4_SEED;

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
