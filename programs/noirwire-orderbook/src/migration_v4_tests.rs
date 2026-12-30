//! The move to the next layout through the program's entrypoint: who may run each step,
//! under which layout, in which order, what the census and the switch refuse, and that a
//! frozen exchange runs nothing else.

use anchor_lang::prelude::*;
use anchor_lang::{Bumps, InstructionData};
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    init_risk_page, principal_of, risk_row, Census, Cursor, Inbox, Kind, Meter, Migration,
    PerpSlot, Seat, Trader, TriggerHeap, TriggerInput, TriggerSize, CLEAR_SEATS_PER_CALL,
    COUNT_SEATS_PER_CALL, INBOX_LEN, POOL_PAGES_ALL, RISK_PAGES_ALL, STEPS_ALL, STEP_ROOT4,
};

use crate::custody::TOKEN_PROGRAM_ID;
use crate::errors::OrderbookError;
use crate::growth_tests::{
    account, at, bytes_of, exchange_account, ledger_of, live_exchange, run, signer, write,
};
use crate::instructions::v4_inbox::{INBOX_SEED, INBOX_TAG};
use crate::instructions::v4_triggers::{heap_capacity_of, heap_len, published_steps, HeapData};
use crate::layout::{gate_of, Gate, INSTRUCTION_GATES};
use crate::loader::active::load_ledger_mut;
use crate::loader::{load, load_mut, load_triggers_mut, open_book, Scope};
use crate::pool::{sidecar_len, SidecarData, SIDECAR_SEED};
use crate::state::{
    BookData, Exchange, MarketData, PriceData, RollupAccount, StatsData, TokenInfo, CUSTODY_SEED,
    LAYOUT_M4, LAYOUT_V2, LAYOUT_V3, LAYOUT_V4, MARKET_SEED, MAX_SEATS, MIN_SEATS, PERMISSION_SEED,
    TOKENS, TRIGGER_SEED,
};
use crate::trigger_tests::{book_account, global, market_stamped, perp_params, stamped};
use crate::v4::{RiskPageData, Root4Data, Stats4Data, CORE4};
use ephemeral_rollups_sdk::consts::PERMISSION_PROGRAM_ID;

const SEATS: u32 = MIN_SEATS as u32;
const LOTS: i64 = 5;
const BOOKED: u64 = 3_000_000;

fn key_of(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &crate::ID).0
}

fn rollup_programs() -> Vec<AccountInfo<'static>> {
    vec![
        at(ephemeral_rollups_sdk::consts::EPHEMERAL_VAULT_ID),
        account(
            ephemeral_rollups_sdk::consts::MAGIC_PROGRAM_ID,
            Pubkey::default(),
            0,
            false,
            false,
        ),
    ]
}

fn custody_authority() -> Pubkey {
    key_of(&[CUSTODY_SEED, &0u64.to_le_bytes()])
}

/// An exchange of the current layout in the rollup, paused, with one perp market, SOL at
/// id 0, and a collateral token whose custody is `custody`.
struct Frozen {
    admin: Pubkey,
    mint: Pubkey,
    custody: Pubkey,
    exchange: AccountInfo<'static>,
    migration: AccountInfo<'static>,
    census: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    sidecar: AccountInfo<'static>,
    book: AccountInfo<'static>,
}

/// A complete sidecar of `MIN_SEATS` rows, as the move leaves it before the census.
fn ready_sidecar() -> AccountInfo<'static> {
    let info = stamped(
        SidecarData::TAG,
        SIDECAR_SEED,
        &[],
        0,
        sidecar_len(MIN_SEATS).unwrap(),
    );
    write(&info, 16, &SEATS.to_le_bytes());
    write(&info, 20, &SEATS.to_le_bytes());
    info
}

fn permission_of(account: &AccountInfo) -> AccountInfo<'static> {
    let (key, _) = Pubkey::find_program_address(
        &[PERMISSION_SEED, account.key.as_ref()],
        &PERMISSION_PROGRAM_ID,
    );
    at(key)
}

fn permission_program() -> AccountInfo<'static> {
    account(PERMISSION_PROGRAM_ID, Pubkey::default(), 0, false, false)
}

/// The inbox at its address as the rollup reads it, made under schema 1 for `mint`,
/// with nothing deposited.
fn inbox_of(mint: &Pubkey) -> AccountInfo<'static> {
    let info = stamped(INBOX_TAG, INBOX_SEED, &[], 0, INBOX_LEN);
    {
        let mut data = info.try_borrow_mut_data().unwrap();
        data[11] = 1;
        data[160..192].copy_from_slice(mint.as_ref());
        Inbox::init(&mut data, 1).unwrap();
    }
    info
}

fn no_inbox() -> AccountInfo<'static> {
    at(key_of(&[INBOX_SEED]))
}

fn cursor_of(account: &AccountInfo) -> Cursor {
    Cursor::read(&bytes_of(account)).unwrap()
}

impl Frozen {
    fn exchange_with(admin: Pubkey, mint: Pubkey, custody: Pubkey, layout: u32) -> Exchange {
        let (_, bump) =
            Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID);
        let mut tokens = [TokenInfo::default(); TOKENS];
        tokens[0] = TokenInfo {
            mint,
            custody,
            custody_nonce: 0,
            custody_bump: bump,
        };
        Exchange {
            layout,
            paused: true,
            perp_markets: 1,
            tokens,
            ..live_exchange(admin)
        }
    }

    /// The exchange under `layout`, its record frozen at the ledger's seats, a long and a
    /// short of `LOTS` lots on SOL at seats 2 and 3 with funding still owed both ways, and
    /// the book's open interest at `LOTS`.
    fn at(layout: u32) -> Frozen {
        let admin = Pubkey::new_unique();
        let mint = Pubkey::new_unique();
        let custody = Pubkey::new_unique();
        let exchange = exchange_account(Frozen::exchange_with(admin, mint, custody, layout));
        let migration = global::<Migration>();
        {
            let mut record = load_mut::<Migration>(&migration, Scope::Global).unwrap();
            *record = Migration::zeroed().freeze(SEATS, 1).unwrap();
        }
        let census = global::<Census>();
        *load_mut::<Census>(&census, Scope::Global).unwrap() = Census::new(SEATS);
        let ledger = ledger_of(MIN_SEATS);
        {
            let mut ledger = load_ledger_mut(&ledger).unwrap();
            ledger.seats[0].collateral = 1_000;
            ledger.seats[1].collateral = 500_000;
            for (seat, base, quote, collateral) in
                [(2, LOTS, -1_000_000, 1_500_000), (3, -LOTS, 1_000_000, 0)]
            {
                let held: &mut Seat = &mut ledger.seats[seat];
                held.owner = [seat as u8; 32];
                held.status = noirwire_orderbook_engine::SEAT_OPEN;
                held.collateral = collateral;
                held.slot_markets[0] = 1;
                held.perp[0] = PerpSlot {
                    base,
                    quote,
                    funding_checkpoint: 90,
                    ..PerpSlot::default()
                };
            }
        }
        let book = market_stamped::<BookData>(0, BookData::LEN);
        {
            let mut data = load_mut::<BookData>(&book, Scope::Market(0)).unwrap();
            data.book.header.market_id = 0;
            data.book.header.open_interest = LOTS as u64;
            data.book.header.funding_index = 100;
        }
        Frozen {
            admin,
            mint,
            custody,
            exchange,
            migration,
            census,
            ledger,
            sidecar: ready_sidecar(),
            book,
        }
    }

    /// Frozen and ready for the census: SOL's trigger book cleared (it has none, so one
    /// call clears it) and the markets listed.
    fn cleared() -> Frozen {
        let frozen = Frozen::uncleared();
        frozen.clear(frozen.admin, &Frozen::no_triggers()).unwrap();
        frozen.list_markets();
        frozen
    }

    /// Records the root record step and its list of markets, SOL alone, which the census
    /// waits for and reads.
    fn list_markets(&self) {
        let mut record = self.record();
        record.markets = 1;
        record.steps |= STEP_ROOT4;
        self.set_record(record);
    }

    fn uncleared() -> Frozen {
        Frozen::at(LAYOUT_M4)
    }

    fn clear(
        &self,
        signer_key: Pubkey,
        triggers: &AccountInfo<'static>,
    ) -> core::result::Result<(), ProgramError> {
        run(
            vec![
                signer(signer_key),
                self.exchange.clone(),
                self.migration.clone(),
                triggers.clone(),
            ],
            crate::instruction::ClearTriggersV4 { market_id: 0 }.data(),
        )
    }

    fn census(&self) -> Census {
        *load::<Census>(&self.census, Scope::Global).unwrap()
    }

    fn layout(&self) -> u32 {
        let data = self.exchange.try_borrow_data().unwrap();
        Exchange::try_deserialize(&mut &data[..]).unwrap().layout
    }

    fn record(&self) -> Migration {
        *load::<Migration>(&self.migration, Scope::Global).unwrap()
    }

    fn set_record(&self, record: Migration) {
        *load_mut::<Migration>(&self.migration, Scope::Global).unwrap() = record;
    }

    fn no_triggers() -> AccountInfo<'static> {
        at(key_of(&[TRIGGER_SEED, &[0]]))
    }

    fn count(&self, signer_key: Pubkey, count: u16) -> core::result::Result<(), ProgramError> {
        self.count_with(signer_key, &Frozen::no_triggers(), count)
    }

    fn count_with(
        &self,
        signer_key: Pubkey,
        triggers: &AccountInfo<'static>,
        count: u16,
    ) -> core::result::Result<(), ProgramError> {
        run(
            vec![
                signer(signer_key),
                self.exchange.clone(),
                self.migration.clone(),
                self.census.clone(),
                self.ledger.clone(),
                self.sidecar.clone(),
                self.book.clone(),
                triggers.clone(),
            ],
            crate::instruction::CountSeatsV4 { count }.data(),
        )
    }

    fn count_all(&self) -> core::result::Result<(), ProgramError> {
        let calls = SEATS.div_ceil(u32::from(COUNT_SEATS_PER_CALL));
        for _ in 0..calls {
            self.count(self.admin, COUNT_SEATS_PER_CALL)?;
        }
        Ok(())
    }

    fn token(&self, amount: u64) -> AccountInfo<'static> {
        let info = account(self.custody, TOKEN_PROGRAM_ID, 165, false, false);
        write(&info, 0, self.mint.as_ref());
        write(&info, 32, custody_authority().as_ref());
        write(&info, 64, &amount.to_le_bytes());
        write(&info, 108, &[1]);
        info
    }

    fn meter_call(
        &self,
        meter: &AccountInfo<'static>,
        cursor: &AccountInfo<'static>,
        custody: u64,
        cap: u64,
    ) -> core::result::Result<(), ProgramError> {
        self.meter_with(meter, cursor, &no_inbox(), custody, cap)
    }

    fn meter_with(
        &self,
        meter: &AccountInfo<'static>,
        cursor: &AccountInfo<'static>,
        inbox: &AccountInfo<'static>,
        custody: u64,
        cap: u64,
    ) -> core::result::Result<(), ProgramError> {
        let mut accounts = vec![
            signer(self.admin),
            self.exchange.clone(),
            self.migration.clone(),
            meter.clone(),
            cursor.clone(),
            inbox.clone(),
            self.token(custody),
        ];
        accounts.extend(rollup_programs());
        run(accounts, crate::instruction::MigrateMeterV4 { cap }.data())
    }

    fn abort(&self, signer_key: Pubkey) -> core::result::Result<(), ProgramError> {
        run(
            vec![signer(signer_key), self.exchange.clone()],
            crate::instruction::AbortMigrationV4 {}.data(),
        )
    }

    fn freeze(&self, signer_key: Pubkey) -> core::result::Result<(), ProgramError> {
        let mut accounts = vec![
            signer(signer_key),
            self.exchange.clone(),
            self.migration.clone(),
            self.ledger.clone(),
            self.census.clone(),
            permission_of(&self.census),
            permission_program(),
        ];
        accounts.extend(rollup_programs());
        run(accounts, crate::instruction::FreezeV4 {}.data())
    }
}

fn refused(error: OrderbookError) -> core::result::Result<(), ProgramError> {
    crate::growth_tests::refused_with(error)
}

fn cursor_account() -> AccountInfo<'static> {
    global::<crate::instructions::v4_inbox::CursorData>()
}

#[test]
fn a_frozen_exchange_runs_the_moves_own_steps_and_nothing_else() {
    let frozen = crate::state::test_exchange(LAYOUT_M4);
    let steps: Vec<&str> = INSTRUCTION_GATES
        .iter()
        .filter(|(_, gate)| {
            [false, true]
                .iter()
                .any(|trigger_book| frozen.require_layout(*gate, *trigger_book).is_ok())
        })
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(
        steps,
        [
            "abort_migration_v4",
            "migrate_root_v4",
            "migrate_risk_page_v4",
            "migrate_pool_page_v4",
            "migrate_sidecar_v4",
            "migrate_heap_v4",
            "migrate_market_ext_v4",
            "count_seats_v4",
            "migrate_meter_v4",
            "activate_layout_v4",
            "clear_triggers_v4",
        ]
    );
    for (name, gate) in INSTRUCTION_GATES {
        if *gate != Gate::Frozen {
            assert!(
                frozen.require_layout(*gate, true).is_err()
                    && frozen.require_layout(*gate, false).is_err(),
                "{name} runs while frozen"
            );
        }
    }
    for name in [
        "set_trigger",
        "cancel_trigger",
        "sweep_triggers",
        "fire_triggers",
        "set_trigger_v4",
        "place_order",
        "set_paused",
        "delegate_exchange",
        "undelegate_exchange",
        "propose_admin",
        "accept_admin",
    ] {
        assert_eq!(
            frozen.require_layout(gate_of(name), true).unwrap_err(),
            error!(OrderbookError::LayoutNotActive),
            "{name}"
        );
    }
    for layout in [LAYOUT_V2, LAYOUT_V3, LAYOUT_V4, 0] {
        let exchange = crate::state::test_exchange(layout);
        assert_eq!(
            exchange.require_layout(Gate::Frozen, false).unwrap_err(),
            error!(OrderbookError::LayoutNotActive),
            "{layout:x}"
        );
    }
    assert_eq!(
        frozen.require_layout(Gate::ActiveOnly, false).unwrap_err(),
        error!(OrderbookError::LayoutNotActive)
    );
}

/// `close_moved_account_v4` for `account`, as kind `kind` with id `id`, on `exchange`.
fn close_moved(
    exchange: &AccountInfo<'static>,
    signer_key: Pubkey,
    account: &AccountInfo<'static>,
    kind: u8,
    id: u8,
) -> core::result::Result<(), ProgramError> {
    let permission = Pubkey::find_program_address(
        &[PERMISSION_SEED, account.key.as_ref()],
        &PERMISSION_PROGRAM_ID,
    )
    .0;
    run(
        vec![
            signer(signer_key),
            exchange.clone(),
            account.clone(),
            at(permission),
            at(PERMISSION_PROGRAM_ID),
            at(ephemeral_rollups_sdk::consts::EPHEMERAL_VAULT_ID),
            at(ephemeral_rollups_sdk::consts::MAGIC_PROGRAM_ID),
        ],
        crate::instruction::CloseMovedAccountV4 { kind, id }.data(),
    )
}

#[test]
fn the_moves_accounts_close_for_the_admin_alone_on_the_current_layout_and_only_at_their_kinds_address(
) {
    let admin = Pubkey::new_unique();
    let root4 = global::<Root4Data>();
    let current = exchange_account(live_exchange(admin));
    assert_eq!(
        close_moved(&current, Pubkey::new_unique(), &root4, 2, 0),
        refused(OrderbookError::NotAdmin)
    );
    for (layout, refusal) in [
        (LAYOUT_M4, OrderbookError::LayoutNotActive),
        (LAYOUT_V4, OrderbookError::LayoutAlreadyActive),
    ] {
        let exchange = exchange_account(Exchange {
            layout,
            ..live_exchange(admin)
        });
        assert_eq!(
            close_moved(&exchange, admin, &root4, 2, 0),
            refused(refusal),
            "{layout:x}"
        );
    }
    assert_eq!(gate_of("close_moved_account_v4"), Gate::ActiveOnly);
    assert_eq!(
        close_moved(&current, admin, &root4, 11, 0),
        refused(OrderbookError::InvalidSettings)
    );
    assert_eq!(
        close_moved(&current, admin, &global::<Stats4Data>(), 2, 0),
        refused(OrderbookError::WrongDerivation),
        "the statistics named as the root record"
    );
    assert_eq!(
        close_moved(
            &current,
            admin,
            &stamped(Root4Data::TAG, b"other", &[], 0, Root4Data::LEN),
            2,
            0
        ),
        refused(OrderbookError::WrongDerivation),
        "a root record's tag at another address"
    );
    let source = include_str!("instructions/v4_migration.rs");
    let kinds = |marker: &str| -> std::collections::BTreeSet<String> {
        source
            .split(marker)
            .skip(1)
            .map(|rest| rest.split('>').next().unwrap_or_default().to_string())
            .collect()
    };
    let created: std::collections::BTreeSet<String> =
        ["create_account::<", "create_sized_account::<", "ensure::<"]
            .iter()
            .flat_map(|marker| kinds(marker))
            .filter(|kind| kind != "T")
            .collect();
    assert_eq!(
        created,
        kinds("close_moved::<"),
        "every kind the steps create has a close"
    );
    assert_eq!(created.len(), 11);
}

#[test]
fn every_step_of_the_move_is_the_admins_alone() {
    let source = include_str!("instructions/v4_migration.rs");
    let structs: Vec<&str> = source
        .split("#[derive(Accounts)]")
        .skip(1)
        .map(|rest| rest.split("\n}\n").next().unwrap_or_default())
        .collect();
    assert_eq!(structs.len(), 13);
    for block in structs {
        assert!(
            block.contains("pub admin: Signer<'info>,")
                && block.contains("has_one = admin @ OrderbookError::NotAdmin"),
            "{block}"
        );
    }
    let frozen = Frozen::cleared();
    let stranger = Pubkey::new_unique();
    assert_eq!(frozen.count(stranger, 1), refused(OrderbookError::NotAdmin));
    assert_eq!(frozen.abort(stranger), refused(OrderbookError::NotAdmin));
    assert_eq!(
        Frozen::uncleared().clear(stranger, &Frozen::no_triggers()),
        refused(OrderbookError::NotAdmin)
    );
    let live = Frozen::at(LAYOUT_V3);
    assert_eq!(live.freeze(stranger), refused(OrderbookError::NotAdmin));
    assert_eq!(live.layout(), LAYOUT_V3);
}

#[test]
fn the_freeze_needs_the_current_layout_a_pause_and_no_sweep_under_way() {
    let live = Frozen::at(LAYOUT_V3);
    let before = bytes_of(&live.ledger);
    let unpaused = {
        let base = Frozen::at(LAYOUT_V3);
        let mut exchange = Frozen::exchange_with(base.admin, base.mint, base.custody, LAYOUT_V3);
        exchange.paused = false;
        Frozen {
            exchange: exchange_account(exchange),
            ..base
        }
    };
    assert_eq!(
        unpaused.freeze(unpaused.admin),
        refused(OrderbookError::MigrationNotPaused)
    );
    load_ledger_mut(&live.ledger)
        .unwrap()
        .header
        .reconcile_cursor = 7;
    assert_eq!(
        live.freeze(live.admin),
        refused(OrderbookError::MigrationLedgerBusy)
    );
    load_ledger_mut(&live.ledger)
        .unwrap()
        .header
        .reconcile_cursor = 0;
    assert_eq!(bytes_of(&live.ledger), before);
    live.set_record(Migration::zeroed());
    load_mut::<Census>(&live.census, Scope::Global)
        .unwrap()
        .cursor = 9;
    live.freeze(live.admin).unwrap();
    assert_eq!(live.layout(), LAYOUT_M4);
    let record = live.record();
    assert_eq!((record.freezes, record.seats, record.perps), (1, SEATS, 1));
    assert_eq!(live.census(), Census::new(SEATS), "the census starts again");
    assert_eq!(bytes_of(&live.ledger), before, "the freeze writes no seat");
    assert_eq!(
        live.freeze(live.admin),
        refused(OrderbookError::LayoutNotActive),
        "frozen twice"
    );
    for layout in [LAYOUT_V2, LAYOUT_V4] {
        let other = Frozen::at(layout);
        assert!(other.freeze(other.admin).is_err());
        assert_eq!(other.layout(), layout);
    }
}

#[test]
fn while_paused_a_shortfall_sweep_under_way_ends_and_no_new_one_holds_off_the_freeze() {
    let live = Frozen::at(LAYOUT_V3);
    let market = market_stamped::<MarketData>(0, MarketData::LEN);
    load_mut::<MarketData>(&market, Scope::Market(0))
        .unwrap()
        .params = perp_params(0);
    let sweep = |count: u16| {
        run(
            vec![live.exchange.clone(), live.ledger.clone(), market.clone()],
            crate::instruction::ReconcileShortfall { count }.data(),
        )
    };
    let cursor = || {
        load_ledger_mut(&live.ledger)
            .unwrap()
            .header
            .reconcile_cursor
    };
    let before = bytes_of(&live.ledger);
    assert_eq!(
        sweep(1),
        refused(OrderbookError::ExchangePaused),
        "no sweep starts while paused"
    );
    assert_eq!(bytes_of(&live.ledger), before);
    load_ledger_mut(&live.ledger)
        .unwrap()
        .header
        .reconcile_cursor = 7;
    assert_eq!(
        live.freeze(live.admin),
        refused(OrderbookError::MigrationLedgerBusy)
    );
    sweep(1).unwrap();
    assert_eq!(cursor(), 8, "a sweep under way goes on while paused");
    sweep(u16::try_from(SEATS).unwrap()).unwrap();
    assert_eq!(cursor(), 0, "and ends at the last seat");
    assert_eq!(
        sweep(1),
        refused(OrderbookError::ExchangePaused),
        "the next call would start a new sweep"
    );
    live.set_record(Migration::zeroed());
    live.freeze(live.admin).unwrap();
    assert_eq!(live.layout(), LAYOUT_M4);
}

#[test]
fn no_step_runs_before_the_freeze_or_after_the_switch() {
    for layout in [LAYOUT_V2, LAYOUT_V3, LAYOUT_V4] {
        let other = Frozen::at(layout);
        assert_eq!(
            other.count(other.admin, 1),
            refused(OrderbookError::LayoutNotActive)
        );
        assert_eq!(
            other.abort(other.admin),
            refused(OrderbookError::LayoutNotActive)
        );
        assert_eq!(other.layout(), layout);
    }
}

#[test]
fn the_census_reads_every_seat_once_and_ends_against_the_book() {
    let frozen = Frozen::cleared();
    let ledger = bytes_of(&frozen.ledger);
    for count in [0, COUNT_SEATS_PER_CALL + 1] {
        assert_eq!(
            frozen.count(frozen.admin, count),
            refused(OrderbookError::MigrationCountRange)
        );
    }
    frozen.count(frozen.admin, 3).unwrap();
    assert_eq!(frozen.record().counted, 3);
    assert_eq!(frozen.census().cursor, 3);
    frozen.count_all().unwrap();
    let record = frozen.record();
    assert!(record.is_counted());
    // 1,000 + 500,000 + 1,500,000 + (-1,000,000 - 5 * 10) + (1,000,000 + 5 * 10)
    assert_eq!(record.booked, 2_001_000);
    let census = frozen.census();
    assert_eq!((census.long[0], census.short[0]), (5, 5));
    // The seats' collateral alone: 1,000 + 500,000 + 1,500,000 + 0.
    assert_eq!(census.collateral(), 2_001_000);
    assert_eq!(
        frozen.count(frozen.admin, 1),
        refused(OrderbookError::MigrationStepOrder),
        "a count after the end"
    );
    assert_eq!(
        bytes_of(&frozen.ledger),
        ledger,
        "the census writes no seat"
    );
}

#[test]
fn the_census_end_refuses_lots_off_the_book_by_one() {
    let frozen = Frozen::cleared();
    load_mut::<BookData>(&frozen.book, Scope::Market(0))
        .unwrap()
        .book
        .header
        .open_interest = LOTS as u64 + 1;
    frozen.count(frozen.admin, COUNT_SEATS_PER_CALL).unwrap();
    assert_eq!(
        frozen.count(frozen.admin, COUNT_SEATS_PER_CALL),
        refused(OrderbookError::MigrationSumMismatch)
    );
    assert!(!frozen.record().is_counted());
    assert_eq!(frozen.record().counted, u32::from(COUNT_SEATS_PER_CALL));
}

#[test]
fn a_seat_the_next_layout_reads_differently_stops_the_census_on_it() {
    let frozen = Frozen::cleared();
    load_ledger_mut(&frozen.ledger).unwrap().seats[3].overflow_count = 1;
    frozen.count(frozen.admin, 3).unwrap();
    assert_eq!(
        frozen.count(frozen.admin, 1),
        refused(OrderbookError::MigrationSeatUnconvertible)
    );
    assert_eq!(
        frozen.record().counted,
        3,
        "the refused seat is the next one"
    );
}

/// The census waits for the root record step, and reads its list of markets: a slot
/// tagged with an id at which the step found no market stops the census on its seat
/// though it holds nothing, and is a spot order's tag once the list names a market there.
#[test]
fn the_census_waits_for_the_root_step_and_refuses_a_tag_naming_no_market_it_found() {
    let unlisted = Frozen::uncleared();
    unlisted
        .clear(unlisted.admin, &Frozen::no_triggers())
        .unwrap();
    assert_eq!(
        unlisted.count(unlisted.admin, 1),
        refused(OrderbookError::MigrationStepOrder)
    );
    let frozen = Frozen::cleared();
    load_ledger_mut(&frozen.ledger).unwrap().seats[4].slot_markets[0] = 2;
    frozen.count(frozen.admin, 4).unwrap();
    assert_eq!(
        frozen.count(frozen.admin, 1),
        refused(OrderbookError::MigrationSeatUnconvertible)
    );
    assert_eq!(frozen.record().counted, 4);
    let mut record = frozen.record();
    record.markets = 0b11;
    frozen.set_record(record);
    frozen.count(frozen.admin, 1).unwrap();
    assert_eq!(frozen.census().cursor, 5);
}

#[test]
fn the_count_names_each_perp_market_book_and_trigger_book_at_their_addresses() {
    let frozen = Frozen::cleared();
    let call = |book: AccountInfo<'static>, triggers: AccountInfo<'static>| {
        run(
            vec![
                signer(frozen.admin),
                frozen.exchange.clone(),
                frozen.migration.clone(),
                frozen.census.clone(),
                frozen.ledger.clone(),
                frozen.sidecar.clone(),
                book,
                triggers,
            ],
            crate::instruction::CountSeatsV4 { count: 1 }.data(),
        )
    };
    assert_eq!(
        call(frozen.book.clone(), at(Pubkey::new_unique())),
        refused(OrderbookError::WrongDerivation)
    );
    assert!(call(
        market_stamped::<BookData>(1, BookData::LEN),
        Frozen::no_triggers()
    )
    .is_err());
    let short = run(
        vec![
            signer(frozen.admin),
            frozen.exchange.clone(),
            frozen.migration.clone(),
            frozen.census.clone(),
            frozen.ledger.clone(),
            frozen.sidecar.clone(),
        ],
        crate::instruction::CountSeatsV4 { count: 1 }.data(),
    );
    assert_eq!(short, refused(OrderbookError::MigrationMarketMismatch));
    assert_eq!(frozen.record().counted, 0);
}

#[test]
fn the_count_starts_each_seat_with_its_collateral_as_principal_and_one_that_owes_with_none() {
    let frozen = Frozen::cleared();
    {
        let mut ledger = load_ledger_mut(&frozen.ledger).unwrap();
        ledger.seats[4].collateral = -7;
    }
    let principals = || {
        let data = bytes_of(&frozen.sidecar);
        (0..SEATS)
            .map(|seat| principal_of(&data[SidecarData::LEN..], seat).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(principals(), vec![0; MIN_SEATS]);
    frozen.count(frozen.admin, 2).unwrap();
    let first = principals();
    assert_eq!(first[..2], [1_000, 500_000], "the seats the call read");
    assert_eq!(first[2..], vec![0; MIN_SEATS - 2], "and none it did not");
    while frozen.census().cursor < SEATS {
        frozen.count(frozen.admin, COUNT_SEATS_PER_CALL).unwrap();
    }
    let counted = principals();
    assert_eq!(counted[..4], [1_000, 500_000, 1_500_000, 0]);
    assert_eq!(counted[4], 0, "a seat that owes starts with no principal");
}

#[test]
fn the_count_refuses_a_sidecar_the_move_has_not_completed() {
    let frozen = Frozen::cleared();
    let short = stamped(
        SidecarData::TAG,
        SIDECAR_SEED,
        &[],
        0,
        sidecar_len(MIN_SEATS - 1).unwrap(),
    );
    let refused_call = run(
        vec![
            signer(frozen.admin),
            frozen.exchange.clone(),
            frozen.migration.clone(),
            frozen.census.clone(),
            frozen.ledger.clone(),
            short,
            frozen.book.clone(),
            Frozen::no_triggers(),
        ],
        crate::instruction::CountSeatsV4 { count: 1 }.data(),
    );
    assert!(refused_call.is_err());
    assert_eq!(frozen.record().counted, 0);
}

#[test]
fn the_meter_waits_for_the_census_and_needs_custody_and_its_cap_to_cover_it() {
    let frozen = Frozen::cleared();
    let meter = global::<Meter>();
    let cursor = cursor_account();
    assert_eq!(
        frozen.meter_call(&meter, &cursor, u64::MAX, u64::MAX),
        refused(OrderbookError::MigrationStepOrder)
    );
    frozen.count_all().unwrap();
    let booked = frozen.record().booked;
    assert_eq!(
        frozen.meter_call(&meter, &cursor, booked - 1, u64::MAX),
        refused(OrderbookError::MigrationCustodyShort)
    );
    assert_eq!(
        frozen.meter_call(&meter, &cursor, booked, booked - 1),
        refused(OrderbookError::MigrationCapBelowBooked)
    );
    frozen.meter_call(&meter, &cursor, booked, BOOKED).unwrap();
    assert_eq!(cursor_of(&cursor), Cursor::new(), "no inbox yet");
    let written = *load::<Meter>(&meter, Scope::Global).unwrap();
    assert_eq!(
        (
            written.booked,
            written.baseline,
            written.high_water,
            written.cap
        ),
        (booked, booked, booked, BOOKED)
    );
    assert_eq!(
        frozen.record().steps & STEPS_ALL,
        STEP_ROOT4 | noirwire_orderbook_engine::STEP_METER | noirwire_orderbook_engine::STEP_CURSOR
    );
    frozen.meter_call(&meter, &cursor, booked, BOOKED).unwrap();
    assert_eq!(
        *load::<Meter>(&meter, Scope::Global).unwrap(),
        written,
        "a repeat"
    );
}

#[test]
fn an_abort_gives_back_the_current_layout_paused_with_the_seats_as_they_were() {
    let frozen = Frozen::cleared();
    let ledger = bytes_of(&frozen.ledger);
    let book = bytes_of(&frozen.book);
    frozen.count(frozen.admin, 10).unwrap();
    let record = frozen.record();
    frozen.abort(frozen.admin).unwrap();
    assert_eq!(frozen.layout(), LAYOUT_V3);
    let data = frozen.exchange.try_borrow_data().unwrap().to_vec();
    assert!(Exchange::try_deserialize(&mut &data[..]).unwrap().paused);
    assert_eq!(frozen.record(), record, "the abort reads no record");
    assert_eq!(bytes_of(&frozen.ledger), ledger);
    assert_eq!(bytes_of(&frozen.book), book);
    assert_eq!(
        frozen.abort(frozen.admin),
        refused(OrderbookError::LayoutNotActive)
    );
    frozen.freeze(frozen.admin).unwrap();
    let refrozen = frozen.record();
    assert_eq!(refrozen.freezes, 2);
    assert_eq!(
        (refrozen.counted, refrozen.cleared, refrozen.steps),
        (0, 0, 0),
        "every step starts again"
    );
    assert_eq!(frozen.census(), Census::new(SEATS));
    assert_eq!(
        frozen.count(frozen.admin, 1),
        refused(OrderbookError::MigrationStepOrder),
        "the census waits for the clearing step again"
    );
}

/// An abort gives back every account of the current layout as the freeze found it, byte
/// for byte, the pause included and its layout the current one again, but for the trigger
/// books: every record one holds after the abort it held at the freeze, unchanged, and a
/// take profit or stop loss the clearing step dropped before the abort stays dropped, for
/// its owner to set again.
#[test]
fn an_abort_gives_back_every_account_as_frozen_but_the_trigger_records_already_dropped() {
    let frozen = Frozen::uncleared();
    let triggers = armed_book(&frozen);
    let exchange = bytes_of(&frozen.exchange);
    let ledger = bytes_of(&frozen.ledger);
    let book = bytes_of(&frozen.book);
    let at_freeze = book_account(0);
    at_freeze
        .try_borrow_mut_data()
        .unwrap()
        .copy_from_slice(&bytes_of(&triggers));
    frozen.clear(frozen.admin, &triggers).unwrap();
    frozen.abort(frozen.admin).unwrap();

    let frozen_layout = LAYOUT_M4.to_le_bytes();
    let found: Vec<usize> = exchange
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| *bytes == frozen_layout)
        .map(|(offset, _)| offset)
        .collect();
    let [offset] = found[..] else {
        panic!("the frozen layout is written once in the exchange")
    };
    let mut current = exchange;
    current[offset..offset + 4].copy_from_slice(&LAYOUT_V3.to_le_bytes());
    assert_eq!(bytes_of(&frozen.exchange), current, "all but the layout");
    let data = frozen.exchange.try_borrow_data().unwrap().to_vec();
    assert!(Exchange::try_deserialize(&mut &data[..]).unwrap().paused);
    assert_eq!(bytes_of(&frozen.ledger), ledger);
    assert_eq!(bytes_of(&frozen.book), book);

    let mut before = load_triggers_mut(&at_freeze, 0).unwrap();
    let before = open_book(&mut before).unwrap();
    let mut after = load_triggers_mut(&triggers, 0).unwrap();
    let after = open_book(&mut after).unwrap();
    for seat in 0..SEATS {
        for kind in [Kind::TakeProfit, Kind::StopLoss] {
            if let Some(record) = after.record(seat, kind) {
                assert_eq!(before.record(seat, kind), Some(record));
            }
        }
    }
    assert!(before.record(2, Kind::StopLoss).is_some());
    assert_eq!(
        after.record(2, Kind::StopLoss),
        None,
        "a stop loss dropped before the abort stays dropped"
    );
}

/// A redeploy that changed the record's length leaves a frozen exchange whose record no
/// step can read; the abort reads none, so the exchange still goes back to the current
/// layout.
#[test]
fn the_abort_runs_whatever_the_record_holds() {
    let frozen = Frozen {
        migration: stamped(Migration::TAG, Migration::SEED, &[], 0, Migration::LEN - 8),
        ..Frozen::cleared()
    };
    assert!(frozen.count(frozen.admin, 1).is_err());
    frozen.abort(frozen.admin).unwrap();
    assert_eq!(frozen.layout(), LAYOUT_V3);
}

/// The accounts the switch reads, as the steps leave them for the frozen exchange.
struct Switched {
    root4: AccountInfo<'static>,
    meter: AccountInfo<'static>,
    stats: AccountInfo<'static>,
    stats4: AccountInfo<'static>,
    cursor: AccountInfo<'static>,
    inbox: AccountInfo<'static>,
}

fn steps_done(frozen: &Frozen) -> Switched {
    frozen.count_all().unwrap();
    let booked = frozen.record().booked;
    let mut record = frozen.record();
    record.markets = 1;
    record.steps = STEPS_ALL;
    record.risk_pages = RISK_PAGES_ALL;
    record.exts = 1;
    record.sidecar_rows = SEATS;
    record.record_heap(0, 4_115).unwrap();
    for page in 1..=8 {
        record
            .record_page(
                page,
                4_400,
                noirwire_orderbook_engine::homed_seats(page, SEATS).unwrap(),
            )
            .unwrap();
    }
    assert_eq!(record.pool_pages, POOL_PAGES_ALL);
    frozen.set_record(record);
    let root4 = global::<Root4Data>();
    {
        let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
        root.created_mask = 1;
        root.perp_mask = 1;
        root.market_ext_mask = 1;
        root.home_pages = crate::pool::HOME_PAGES_ON;
        root.heap_steps[0] = 21;
    }
    let meter = global::<Meter>();
    *load_mut::<Meter>(&meter, Scope::Global).unwrap() =
        noirwire_orderbook_engine::meter_at_switch(booked, BOOKED).unwrap();
    let stats = global::<StatsData>();
    let stats4 = global::<Stats4Data>();
    {
        let mut old = load_mut::<StatsData>(&stats, Scope::Global).unwrap();
        old.orders = 40;
        old.fills = 12;
        old.volume[0] = 9_000;
        old.open_interest[0] = LOTS as u64;
        let mut new = load_mut::<Stats4Data>(&stats4, Scope::Global).unwrap();
        new.orders = 40;
        new.fills = 12;
        new.volume[0] = 9_000;
        new.open_interest[0] = LOTS as u64;
    }
    let cursor = cursor_account();
    Cursor::new()
        .write(&mut cursor.try_borrow_mut_data().unwrap())
        .unwrap();
    Switched {
        root4,
        meter,
        stats,
        stats4,
        cursor,
        inbox: no_inbox(),
    }
}

impl Frozen {
    fn activate(
        &self,
        accounts: &Switched,
        custody: u64,
    ) -> core::result::Result<(), ProgramError> {
        run(
            vec![
                signer(self.admin),
                self.exchange.clone(),
                self.migration.clone(),
                accounts.root4.clone(),
                accounts.meter.clone(),
                accounts.stats.clone(),
                accounts.stats4.clone(),
                self.token(custody),
                accounts.cursor.clone(),
                accounts.inbox.clone(),
            ],
            crate::instruction::ActivateLayoutV4 {}.data(),
        )
    }
}

#[test]
fn the_switch_refuses_until_every_step_is_done_and_then_cannot_be_undone() {
    let frozen = Frozen::cleared();
    let switched = steps_done(&frozen);
    let booked = frozen.record().booked;
    let good = frozen.record();

    frozen.set_record(Migration {
        sidecar_rows: SEATS - 1,
        ..good
    });
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::MigrationIncomplete)
    );
    let mut short = good;
    short.record_heap(0, 3_919).unwrap();
    frozen.set_record(short);
    load_mut::<Root4Data>(&switched.root4, Scope::Global)
        .unwrap()
        .heap_steps[0] = 20;
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::MigrationHeapShort),
        "a heap one step short"
    );
    load_mut::<Root4Data>(&switched.root4, Scope::Global)
        .unwrap()
        .heap_steps[0] = 21;
    frozen.set_record(good);

    load_mut::<Stats4Data>(&switched.stats4, Scope::Global)
        .unwrap()
        .open_interest[0] += 1;
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::MigrationSumMismatch)
    );
    load_mut::<Stats4Data>(&switched.stats4, Scope::Global)
        .unwrap()
        .open_interest[0] -= 1;

    load_mut::<Meter>(&switched.meter, Scope::Global)
        .unwrap()
        .booked += 1;
    assert_eq!(
        frozen.activate(&switched, booked + 1),
        refused(OrderbookError::MigrationSumMismatch)
    );
    load_mut::<Meter>(&switched.meter, Scope::Global)
        .unwrap()
        .booked -= 1;

    assert_eq!(
        frozen.activate(&switched, booked - 1),
        refused(OrderbookError::MigrationCustodyShort)
    );
    load_mut::<Root4Data>(&switched.root4, Scope::Global)
        .unwrap()
        .gates = CORE4;
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::MigrationIncomplete)
    );
    load_mut::<Root4Data>(&switched.root4, Scope::Global)
        .unwrap()
        .gates = 0;
    assert_eq!(frozen.layout(), LAYOUT_M4);

    frozen.activate(&switched, booked).unwrap();
    assert_eq!(frozen.layout(), LAYOUT_V4);
    assert_eq!(
        frozen.abort(frozen.admin),
        refused(OrderbookError::LayoutNotActive)
    );
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::LayoutNotActive)
    );
}

#[test]
fn the_switch_refuses_an_exchange_that_is_not_paused() {
    let frozen = Frozen::cleared();
    let switched = steps_done(&frozen);
    let booked = frozen.record().booked;
    let mut exchange = Frozen::exchange_with(frozen.admin, frozen.mint, frozen.custody, LAYOUT_M4);
    exchange.paused = false;
    let unpaused = Frozen {
        exchange: exchange_account(exchange),
        ..frozen
    };
    assert_eq!(
        unpaused.activate(&switched, booked),
        refused(OrderbookError::MigrationNotPaused)
    );
    assert_eq!(unpaused.layout(), LAYOUT_M4);
}

const NOW: i64 = 1_000;

/// The accounts of `T` from `accounts`, checked as the entrypoint checks them, and the
/// accounts after them as the remaining accounts.
fn context_of<T>(accounts: Vec<AccountInfo<'static>>, args: Vec<u8>) -> Context<'static, T>
where
    T: Bumps + Accounts<'static, T::Bumps> + 'static,
    T::Bumps: Default,
{
    let infos: &'static [AccountInfo<'static>] = Box::leak(accounts.into_boxed_slice());
    let mut rest = infos;
    let mut bumps = T::Bumps::default();
    let built = T::try_accounts(
        &crate::ID,
        &mut rest,
        &args,
        &mut bumps,
        &mut std::collections::BTreeSet::new(),
    )
    .unwrap();
    Context::new(&crate::ID, Box::leak(Box::new(built)), rest, bumps)
}

/// The root record step and an extension step on accounts the rollup already holds, which
/// they write without creating any: the market list names SOL at id 0 and every other id
/// by its address.
#[test]
fn the_root_step_writes_the_masks_the_statistics_and_the_rows_from_the_markets() {
    use crate::instructions::v4_funding::{MarketExtData, MarketExtSettings};
    use crate::instructions::v4_migration::{
        migrate_market_ext, migrate_root, MigrateMarketExtV4, MigrateRootV4,
    };
    let frozen = Frozen::uncleared();
    let market = market_stamped::<MarketData>(0, MarketData::LEN);
    load_mut::<MarketData>(&market, Scope::Market(0))
        .unwrap()
        .params = perp_params(0);
    let price = market_stamped::<PriceData>(0, PriceData::LEN);
    let stats = global::<StatsData>();
    {
        let mut old = load_mut::<StatsData>(&stats, Scope::Global).unwrap();
        old.orders = 40;
        old.fills = 12;
        old.volume[0] = 9_000;
        old.open_interest[0] = LOTS as u64;
    }
    let root4 = global::<Root4Data>();
    let stats4 = global::<Stats4Data>();
    let page = stamped(
        RiskPageData::TAG,
        RiskPageData::SEED,
        &[0],
        0,
        RiskPageData::LEN,
    );
    init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
    let call = |stats: &AccountInfo<'static>, markets: Vec<AccountInfo<'static>>| {
        let mut accounts = vec![
            signer(frozen.admin),
            frozen.exchange.clone(),
            frozen.migration.clone(),
            stats.clone(),
            root4.clone(),
            stats4.clone(),
            page.clone(),
        ];
        accounts.extend(rollup_programs());
        accounts.extend(markets);
        migrate_root(&context_of::<MigrateRootV4>(accounts, vec![]), NOW)
            .map_err(ProgramError::from)
    };
    let markets = || {
        let mut list = vec![market.clone(), frozen.book.clone(), price.clone()];
        list.extend((1u8..8).map(|id| at(key_of(&[MARKET_SEED, &[id]]))));
        list
    };
    let mut missing = markets();
    missing.pop();
    assert_eq!(
        call(&stats, missing),
        refused(OrderbookError::MarketDataMissing)
    );
    load_mut::<StatsData>(&stats, Scope::Global)
        .unwrap()
        .open_interest[0] = LOTS as u64 - 1;
    assert_eq!(
        call(&stats, markets()),
        refused(OrderbookError::MigrationSumMismatch)
    );
    load_mut::<StatsData>(&stats, Scope::Global)
        .unwrap()
        .open_interest[0] = LOTS as u64;
    call(&stats, markets()).unwrap();
    let root = *load::<Root4Data>(&root4, Scope::Global).unwrap();
    assert_eq!((root.created_mask, root.perp_mask, root.gates), (1, 1, 0));
    let new = *load::<Stats4Data>(&stats4, Scope::Global).unwrap();
    assert_eq!(
        (new.orders, new.fills, new.volume[0], new.open_interest[0]),
        (40, 12, 9_000, 5)
    );
    let row = risk_row(&bytes_of(&page), 0).unwrap();
    assert_eq!(row.funding_index, 100);
    let record = frozen.record();
    assert_eq!((record.markets, record.risk_pages & 1), (1, 1));
    assert_eq!(
        record.steps,
        noirwire_orderbook_engine::STEP_ROOT4 | noirwire_orderbook_engine::STEP_STATS4
    );
    call(&stats, markets()).unwrap();
    assert_eq!(risk_row(&bytes_of(&page), 0).unwrap(), row, "a repeat");

    load_mut::<MarketData>(&market, Scope::Market(0))
        .unwrap()
        .params
        .funding_cap_bps = 50;
    let ext = market_stamped::<MarketExtData>(0, MarketExtData::LEN);
    let settings = MarketExtSettings {
        asset_class: 0,
        base_micro_bp: 1_000_000,
        skew_max_micro_bp: 10_000_000,
        scale_atoms: 10_000_000_000,
        mult_ppm: 1_000_000,
    };
    let extend = |market_id: u8, settings: MarketExtSettings| {
        let mut accounts = vec![
            signer(frozen.admin),
            frozen.exchange.clone(),
            frozen.migration.clone(),
            root4.clone(),
            market.clone(),
            frozen.book.clone(),
            ext.clone(),
            page.clone(),
        ];
        accounts.extend(rollup_programs());
        migrate_market_ext(
            &context_of::<MigrateMarketExtV4>(accounts, vec![market_id]),
            market_id,
            settings,
            NOW,
        )
        .map_err(ProgramError::from)
    };
    assert_eq!(
        extend(
            0,
            MarketExtSettings {
                scale_atoms: 0,
                ..settings
            }
        ),
        refused(OrderbookError::FundingSettingsInvalid)
    );
    assert_eq!(
        extend(
            0,
            MarketExtSettings {
                base_micro_bp: 50_000_001,
                ..settings
            }
        ),
        refused(OrderbookError::FundingSettingsInvalid),
        "a base rate above the market's cap"
    );
    extend(0, settings).unwrap();
    let written = *load::<MarketExtData>(&ext, Scope::Market(0)).unwrap();
    assert_eq!(
        (written.funding_index, written.scale_atoms, written.mult_ppm),
        (100, 10_000_000_000, 1_000_000)
    );
    assert_eq!(
        written.clock,
        noirwire_orderbook_engine::FundingClock::zeroed()
    );
    let migrated = risk_row(&bytes_of(&page), 0).unwrap();
    assert_eq!(
        (migrated.session, migrated.asset_class),
        (written.clock.session, written.asset_class),
        "the row and the extension agree on the session and the class"
    );
    let root = *load::<Root4Data>(&root4, Scope::Global).unwrap();
    assert_eq!((root.market_ext_mask, root.gates), (1, 0));
    assert_eq!(frozen.record().exts, 1);
}

/// SOL's trigger book with a stop loss set on seat 2's long, as the owner set it before
/// the pause.
fn armed_book(frozen: &Frozen) -> AccountInfo<'static> {
    let book = book_account(0);
    let seat = load_ledger_mut(&frozen.ledger).unwrap().seats[2];
    {
        let mut data = load_triggers_mut(&book, 0).unwrap();
        let mut triggers = open_book(&mut data).unwrap();
        triggers
            .set_trigger(
                Trader {
                    seat: 2,
                    owner: &seat.owner,
                },
                &seat,
                &perp_params(0),
                Some(1_000),
                NOW,
                &TriggerInput {
                    kind: Kind::StopLoss,
                    trigger_price: 900,
                    worst_price: 800,
                    size: TriggerSize::WholePosition,
                    expiry: 0,
                    secret: [3; 16],
                },
            )
            .unwrap();
        assert!(triggers.record(2, Kind::StopLoss).is_some());
    }
    book
}

#[test]
fn every_stop_loss_and_take_profit_is_dropped_before_the_census_and_a_repeat_changes_nothing() {
    let frozen = Frozen::uncleared();
    let triggers = armed_book(&frozen);
    let ledger = bytes_of(&frozen.ledger);
    assert_eq!(
        frozen.count_with(frozen.admin, &triggers, 1),
        refused(OrderbookError::MigrationStepOrder),
        "no census before every trigger book is cleared"
    );
    assert!(
        frozen
            .clear(frozen.admin, &at(Pubkey::new_unique()))
            .is_err(),
        "a trigger book away from its address"
    );
    let calls = SEATS.div_ceil(CLEAR_SEATS_PER_CALL);
    for call in 1..=calls {
        frozen.clear(frozen.admin, &triggers).unwrap();
        let record = frozen.record();
        assert_eq!(
            record.cleared_to[0],
            (call * CLEAR_SEATS_PER_CALL).min(SEATS)
        );
        assert_eq!(record.cleared, u8::from(call == calls));
    }
    {
        let mut data = load_triggers_mut(&triggers, 0).unwrap();
        let book = open_book(&mut data).unwrap();
        assert_eq!(book.active_records(), 0);
        assert_eq!(book.check_invariants(), Ok(()));
    }
    let after = bytes_of(&triggers);
    let record = frozen.record();
    frozen.clear(frozen.admin, &triggers).unwrap();
    assert_eq!(bytes_of(&triggers), after, "sent again");
    assert_eq!(frozen.record(), record);
    assert_eq!(bytes_of(&frozen.ledger), ledger, "no seat is written");
    frozen.list_markets();
    for _ in 0..SEATS.div_ceil(u32::from(COUNT_SEATS_PER_CALL)) {
        frozen
            .count_with(frozen.admin, &triggers, COUNT_SEATS_PER_CALL)
            .unwrap();
    }
    assert!(frozen.record().is_counted());
    assert_eq!(frozen.record().booked, 2_001_000);
}

/// The ledger the live exchange holds, and the largest the program allows.
const WIDE_LEDGERS: [u32; 2] = [8_192, MAX_SEATS as u32];

#[test]
fn a_ledger_of_any_size_the_program_allows_freezes_with_a_perp_market() {
    for seats in WIDE_LEDGERS {
        let base = Frozen::at(LAYOUT_V3);
        let mut exchange = Frozen::exchange_with(base.admin, base.mint, base.custody, LAYOUT_V3);
        exchange.seat_capacity = seats;
        let wide = Frozen {
            exchange: exchange_account(exchange),
            ledger: ledger_of(seats as usize),
            ..base
        };
        wide.freeze(wide.admin).unwrap();
        assert_eq!(wide.layout(), LAYOUT_M4, "{seats} seats");
        assert_eq!(wide.record().seats, seats);
        assert_eq!(wide.census(), Census::new(seats));
    }
}

/// A ready, empty trigger heap of `capacity` entries for market 0.
fn heap_of(capacity: u32) -> AccountInfo<'static> {
    let info = market_stamped::<HeapData>(0, heap_len(capacity).unwrap());
    TriggerHeap::init(&mut info.try_borrow_mut_data().unwrap(), capacity).unwrap();
    info
}

#[test]
fn the_heap_step_takes_a_heap_of_two_entries_a_seat_of_a_wide_ledger_and_publishes_it() {
    for seats in WIDE_LEDGERS {
        let frozen = Frozen::cleared();
        let mut record = Migration::zeroed().freeze(seats, 1).unwrap();
        record.steps = STEP_ROOT4;
        frozen.set_record(record);
        let capacity = (1..)
            .map(heap_capacity_of)
            .find(|capacity| *capacity >= 2 * seats)
            .unwrap();
        let root4 = global::<Root4Data>();
        let heap = heap_of(capacity);
        let mut accounts = vec![
            signer(frozen.admin),
            frozen.exchange.clone(),
            frozen.migration.clone(),
            root4.clone(),
            heap.clone(),
            permission_of(&heap),
            permission_program(),
        ];
        accounts.extend(rollup_programs());
        run(
            accounts,
            crate::instruction::MigrateHeapV4 { market_id: 0 }.data(),
        )
        .unwrap();
        assert_eq!(frozen.record().heap_capacity[0], capacity, "{seats} seats");
        assert_eq!(frozen.record().heaps, 1);
        let root = *load::<Root4Data>(&root4, Scope::Global).unwrap();
        assert_eq!(heap_capacity_of(published_steps(&root, 0)), capacity);
    }
}

#[test]
fn the_cursor_passes_no_record_bound_for_credit_and_no_sweep_or_refund_stops_the_meter_step_or_the_switch(
) {
    let frozen = Frozen::cleared();
    let switched = steps_done(&frozen);
    let booked = frozen.record().booked;
    let inbox = inbox_of(&frozen.mint);
    for (at, value) in [(16, 6u64), (32, 3), (56, 700)] {
        write(&inbox, at, &value.to_le_bytes());
    }
    let switched = Switched {
        inbox: inbox.clone(),
        ..switched
    };
    frozen
        .meter_with(&switched.meter, &switched.cursor, &inbox, booked, BOOKED)
        .unwrap();
    assert_eq!(
        cursor_of(&switched.cursor),
        Cursor::new(),
        "records 1 to 3 were marked before the cursor existed, and it still decides them"
    );
    let lapped = [(16, 200u64), (24, 71), (32, 71), (40, 71)];
    for (at, value) in lapped.into_iter().chain([(56, 0), (72, 0)]) {
        write(&inbox, at, &value.to_le_bytes());
    }
    assert_eq!(
        frozen.activate(&switched, booked),
        refused(OrderbookError::MigrationInboxMoved),
        "the ring lapped after the meter step, refunds alone leaving it"
    );
    frozen
        .meter_with(&switched.meter, &switched.cursor, &inbox, booked, BOOKED)
        .unwrap();
    assert_eq!(
        cursor_of(&switched.cursor).next_seq(),
        72,
        "only refunds left the ring: the cursor starts at the oldest record it holds"
    );
    for (at, value) in [(56, 700u64), (72, 300)] {
        write(&inbox, at, &value.to_le_bytes());
    }
    frozen
        .meter_with(&switched.meter, &switched.cursor, &inbox, booked, BOOKED)
        .unwrap();
    assert_eq!(
        cursor_of(&switched.cursor),
        Cursor::new(),
        "records bound for credit left the ring: the cursor starts behind it, for the skip"
    );

    for (at, value) in [(16, 6u64), (24, 1), (32, 3), (40, 1)] {
        write(&inbox, at, &value.to_le_bytes());
    }
    assert_eq!(
        frozen.meter_with(
            &switched.meter,
            &switched.cursor,
            &inbox_of(&Pubkey::new_unique()),
            booked,
            BOOKED
        ),
        refused(OrderbookError::InboxWrongAccount),
        "the inbox of another token"
    );
    frozen.activate(&switched, booked).unwrap();
    assert_eq!(
        frozen.layout(),
        LAYOUT_V4,
        "record 1 was swept and released after the meter step, and the switch still passes"
    );
}

/// The current layout's instruction files: every one but the next layout's `v4_` files.
const CURRENT_LAYOUT_FILES: [(&str, &str); 11] = [
    ("access.rs", include_str!("instructions/access.rs")),
    ("exchange.rs", include_str!("instructions/exchange.rs")),
    ("funding.rs", include_str!("instructions/funding.rs")),
    ("migration.rs", include_str!("instructions/migration.rs")),
    ("oracle.rs", include_str!("instructions/oracle.rs")),
    (
        "price_source.rs",
        include_str!("instructions/price_source.rs"),
    ),
    ("setup.rs", include_str!("instructions/setup.rs")),
    ("trader.rs", include_str!("instructions/trader.rs")),
    ("trading.rs", include_str!("instructions/trading.rs")),
    ("treasury.rs", include_str!("instructions/treasury.rs")),
    ("triggers.rs", include_str!("instructions/triggers.rs")),
];

/// What reaches a seat's overflow positions or its isolated bytes: the pool accounts that
/// give an overflow store, the store's one constructor, and the margin mode.
const OVERFLOW_REACHES: [&str; 8] = [
    "named_pool(",
    "every_seat_pool(",
    "PoolAccounts::store",
    ".store()",
    "OverflowStore::new(",
    "set_margin_mode",
    "move_isolated",
    "Wide",
];

fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source.find(name).unwrap();
    let rest = &source[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

/// The code of `source` the overflow scan reads: all of it but its test module, the
/// `mod tests` a line `#[cfg(test)]` opens, which must be the file's last item. A test seam,
/// an item of its own marked `#[cfg(test)]`, is read.
fn scanned(source: &str) -> &str {
    let Some(at) = source.find("\n#[cfg(test)]\nmod tests {\n") else {
        return source;
    };
    let module = &source[at..];
    assert!(
        module.ends_with("\n}\n") && module.matches("\n}\n").count() == 1,
        "the test module is not the file's last item"
    );
    &source[..at]
}

/// The scan reads every item of a file but its test module, test seams marked
/// `#[cfg(test)]` among them, and stops at nothing else.
#[test]
fn the_overflow_scan_reads_every_item_but_the_test_module() {
    let source = "fn first() {}\n#[cfg(test)]\npub(crate) fn seam() {}\nfn after_the_seam() {}\n#[cfg(test)]\nmod tests {\n    fn test() {}\n}\n";
    let code = scanned(source);
    for kept in ["fn first(", "fn seam(", "fn after_the_seam("] {
        assert!(code.contains(kept), "{kept}");
    }
    assert!(!code.contains("mod tests") && !code.contains("fn test("));
    let (_, trader) = CURRENT_LAYOUT_FILES
        .into_iter()
        .find(|(name, _)| *name == "trader.rs")
        .unwrap();
    for kept in [
        "pub(crate) fn reset_keys_on(",
        "pub fn withdraw_tokens(",
        "pub fn release_empty_seats(",
    ] {
        assert!(scanned(trader).contains(kept), "trader.rs: {kept}");
    }
}

/// The census stops on a seat whose overflow count or isolated bytes are set. Those bytes
/// are written only through an overflow store or the margin mode, and both are reached
/// only from instructions of the next layout, so a ledger the current layout's
/// instructions wrote never holds one: the refusal cannot occur on it.
#[test]
fn only_the_next_layouts_instructions_reach_a_seats_overflow_or_isolated_bytes() {
    let pool = include_str!("pool.rs");
    assert_eq!(pool.matches("OverflowStore::new(").count(), 1);
    for (name, source) in CURRENT_LAYOUT_FILES {
        let code = scanned(source);
        for reach in OVERFLOW_REACHES {
            let expected = usize::from(
                name == "access.rs" && ["named_pool(", "PoolAccounts::store"].contains(&reach),
            );
            assert_eq!(code.matches(reach).count(), expected, "{name}: {reach}");
        }
        for import in [
            "use crate::instructions::v4_",
            "use super::v4_",
            "crate::pool::",
        ] {
            let allowed = name == "access.rs" && import == "crate::pool::";
            assert_eq!(code.contains(import), allowed, "{name}: {import}");
        }
    }
    let (_, access) = CURRENT_LAYOUT_FILES[0];
    let handler = body_of(access, "pub fn set_seat_access_v4(");
    assert!(handler.contains("named_pool(") && handler.contains("PoolAccounts::store"));
    let v4 = include_str!("v4.rs");
    for reach in OVERFLOW_REACHES {
        assert!(!v4.contains(reach), "v4.rs: {reach}");
    }
    for name in [
        "set_seat_access_v4",
        "set_margin_mode_v4",
        "move_isolated_v4",
    ] {
        assert_eq!(gate_of(name), Gate::NextOnly, "{name}");
    }
    let margin = include_str!("instructions/v4_margin.rs");
    for call in ["engine_api::set_margin_mode(", "engine_api::move_isolated("] {
        assert_eq!(margin.matches(call).count(), 1, "{call}");
    }
}

/// `source` without the Kani proof module that ends it, which the program never runs.
/// Code after that module fails here, so the cut cannot hide it.
fn without_proofs(source: &str) -> &str {
    let Some((code, proofs)) = source.split_once("\n#[cfg(kani)]\nmod proofs {\n") else {
        return source;
    };
    assert!(
        proofs
            .split_once("\n}\n")
            .is_some_and(|(_, after)| after.is_empty()),
        "code follows a proof module"
    );
    code
}

/// Every engine source file under `dir`, by its path from there, with its proof module,
/// its comment lines and the breaks between lines taken out.
fn engine_code(dir: &std::path::Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            let code = without_proofs(&source)
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with("//"))
                .collect();
            let name = path.strip_prefix(dir).unwrap().display().to_string();
            files.push((name, code));
        }
    }
    files.sort();
    files
}

#[test]
fn every_tag_a_current_layout_seat_holds_names_a_market_the_root_step_records() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/engine/src");
    let mut written = Vec::new();
    let mut claims = Vec::new();
    for (name, code) in engine_code(&dir) {
        for (at, tag) in code.match_indices(".slot_markets") {
            let next = &code[at + tag.len()..];
            if !next.starts_with(".iter()") && !next.starts_with(".contains(") {
                let within = code[..at].rfind("fn ").unwrap();
                written.push((name.clone(), code[within..].starts_with("fn claim_slot(")));
            }
        }
        let calls = code.matches("claim_slot(").count() - code.matches("fn claim_slot(").count();
        if calls > 0 {
            claims.push((name, calls));
        }
    }
    assert_eq!(written, [("state.rs".to_string(), true)]);
    let claims: Vec<_> = claims
        .iter()
        .map(|(name, calls)| (name.as_str(), *calls))
        .collect();
    assert_eq!(
        claims,
        [
            ("isolated.rs", 1),
            ("liquidation.rs", 1),
            ("orders.rs", 2),
            ("overflow.rs", 1)
        ]
    );
    for source in [
        include_str!("../../../crates/engine/src/orders.rs"),
        include_str!("../../../crates/engine/src/liquidation.rs"),
    ] {
        assert!(source.contains("let market_index = usize::from(params.market_id);"));
    }
    assert_eq!(gate_of("set_margin_mode_v4"), Gate::NextOnly);
    assert_eq!(gate_of("create_market_v2"), Gate::ActiveOnly);
    assert_eq!(gate_of("migrate_root_v4"), Gate::Frozen);
    assert_eq!(gate_of("count_seats_v4"), Gate::Frozen);
    let (_, setup) = CURRENT_LAYOUT_FILES[6];
    assert!(body_of(setup, "pub(crate) fn checked_new_market(")
        .contains("usize::from(market_id) < MAX_MARKETS"));
    let root_step = body_of(
        include_str!("instructions/v4_migration.rs"),
        "fn existing_markets(",
    );
    assert!(root_step.contains("(0u8..).take(MAX_MARKETS)"));
    assert!(root_step.contains("data_is_empty()"));
    for (name, source) in CURRENT_LAYOUT_FILES {
        for closes in ["close =", ".assign(", "realloc("] {
            assert!(!source.contains(closes), "{name}: {closes}");
        }
        let lamports = source.matches("try_borrow_mut_lamports").count();
        assert_eq!(
            lamports,
            if name == "exchange.rs" { 2 } else { 0 },
            "{name}"
        );
        let closed = source.matches("ephemeral::close(").count();
        assert_eq!(closed, usize::from(name == "trader.rs"), "{name}");
    }
    let (_, trader) = CURRENT_LAYOUT_FILES[7];
    let view = body_of(trader, "fn close_view<'info>(");
    assert!(view.contains("ephemeral::close_permission::<ViewData>("));
    assert!(view.contains("ephemeral::close(exchange, view, permission.vault)"));
    let (_, exchange) = CURRENT_LAYOUT_FILES[1];
    let withdraw = body_of(exchange, "pub fn withdraw_exchange(");
    assert!(withdraw.contains("**exchange.try_borrow_mut_lamports()? = remaining;"));
    assert!(withdraw.contains("**admin.try_borrow_mut_lamports()? = paid;"));
}
