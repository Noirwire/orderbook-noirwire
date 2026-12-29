//! Rules of the next layout driven through the program's own entry point, on accounts
//! built in memory. The runtime's clock and its cross-program calls are stood in by
//! syscall stubs: a test sets the second its calls run at, and reads back what they asked
//! other programs to do.

use std::cell::{Cell, RefCell};
use std::sync::Once;

use anchor_lang::compat::solana_sysvar::program_stubs::{set_syscall_stubs, SyscallStubs};
use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{
    BorrowedAccountMeta, BorrowedInstruction, Instruction,
};
use anchor_lang::InstructionData;
use bytemuck::Zeroable;
use ephemeral_rollups_sdk::consts::MAGIC_PROGRAM_ID;
use noirwire_orderbook::errors::{engine, OrderbookError};
use noirwire_orderbook::instructions::trading::OrderInput;
use noirwire_orderbook::instructions::v4_deposit_claims::{ClaimBookData, CLAIM_BOOK_SEED};
use noirwire_orderbook::instructions::v4_funding::MarketExtData;
use noirwire_orderbook::instructions::v4_shared::SharedBudgetData;
use noirwire_orderbook::instructions::v4_triggers::{
    heap_capacity_of, heap_len, ExitSpecInput, HeapData,
};
use noirwire_orderbook::loader::{load, load_mut, load_next_ledger_mut, Scope};
use noirwire_orderbook::pool::{
    pool_page_len, sidecar_len, write_page_number, PoolPageData, SidecarData, HOME_PAGES_ON,
    POOL_SEED, SIDECAR_SEED,
};
use noirwire_orderbook::state::{
    BookData, Exchange, Header, LedgerData, MarketData, PriceData, QuoteGuard, RollupAccount,
    TapeData, TokenInfo, ViewData, EXCHANGE_SEED, HEADER_LEN, LAYOUT_V4, LEDGER_SEED,
    MAX_STEPS_LIMIT, MIN_SEATS, READY, RESULTS, STATUS_REFUSED, VIEW_SEED,
};
use noirwire_orderbook::v4::{
    put_row, with_prerequisites, PageStamp, RiskPageData, Root4Data, Stats4Data, ATTACHED_EXITS,
    CORE4, INBOX_CREDIT, NEW_CLAIMS, NEW_FUNDING, SESSIONS, SHARED_BUDGET,
};
use noirwire_orderbook::view::record_seat;
use noirwire_orderbook_engine::{claim_book_len, ClaimBook, CLAIM_CREATE_ENTRIES};
use noirwire_orderbook_engine::{
    deposit as engine_deposit, init_risk_page, open_reserved_seat, push_new_seats, risk_row,
    take_seat, Asset, BookHeader, EngineError, FundingClock, MarketParams, Pool, Price, RiskRow,
    TriggerHeap, EXIT_STOP_LOSS, FEE_SEAT, INSURANCE_SEAT, KIND_PERP, SESSION_CLOSED, SPEC_WHOLE,
};

const ID: u8 = 0;
/// A multiple of the funding interval, when every mark was last published.
const NOW: i64 = 278 * 3_600;
const HOUR: i64 = 3_600;
const MARK: u64 = 1_000;
const FUNDS: u64 = 100_000;
const LOTS: u64 = 10;
const SLOTS: u32 = 64;
const ADMIN: Pubkey = Pubkey::new_from_array([0xAD; 32]);
const MINT: Pubkey = Pubkey::new_from_array([0x33; 32]);

const BID: u8 = 0;
const ASK: u8 = 1;
const LIMIT: u8 = 0;
const POST_ONLY: u8 = 1;
const IMMEDIATE: u8 = 2;

thread_local! {
    static CLOCK: Cell<i64> = const { Cell::new(NOW) };
    static CALLS: RefCell<Vec<Instruction>> = const { RefCell::new(Vec::new()) };
}

struct Runtime;

impl SyscallStubs for Runtime {
    fn sol_get_clock_sysvar(&self, var_addr: *mut u8) -> u64 {
        let clock = Clock {
            unix_timestamp: CLOCK.get(),
            ..Clock::default()
        };
        // SAFETY: the caller hands the address of a `Clock` it owns.
        unsafe { var_addr.cast::<Clock>().write_unaligned(clock) };
        0
    }

    fn sol_invoke_signed(
        &self,
        instruction: &Instruction,
        _account_infos: &[AccountInfo],
        _signers_seeds: &[&[&[u8]]],
    ) -> std::result::Result<(), ProgramError> {
        CALLS.with_borrow_mut(|calls| calls.push(instruction.clone()));
        Ok(())
    }
}

fn runtime() {
    static STUBS: Once = Once::new();
    STUBS.call_once(|| {
        set_syscall_stubs(Box::new(Runtime));
    });
    CLOCK.set(NOW);
    CALLS.with_borrow_mut(Vec::clear);
}

fn account(
    key: Pubkey,
    owner: Pubkey,
    len: usize,
    signer: bool,
    writable: bool,
) -> AccountInfo<'static> {
    let words: &'static mut [u64] = Box::leak(vec![0u64; len.div_ceil(8)].into_boxed_slice());
    let data: &'static mut [u8] = &mut bytemuck::cast_slice_mut::<u64, u8>(words)[..len];
    AccountInfo::new(
        Box::leak(Box::new(key)),
        signer,
        writable,
        Box::leak(Box::new(1_000_000_000u64)),
        data,
        Box::leak(Box::new(owner)),
        false,
    )
}

fn write(info: &AccountInfo, at: usize, bytes: &[u8]) {
    info.try_borrow_mut_data().unwrap()[at..at + bytes.len()].copy_from_slice(bytes);
}

fn bytes_of(info: &AccountInfo) -> Vec<u8> {
    info.try_borrow_data().unwrap().to_vec()
}

fn signer(key: Pubkey) -> AccountInfo<'static> {
    account(key, anchor_lang::system_program::ID, 0, true, false)
}

/// A ready account of this program at the address `seeds` derive, `len` bytes long.
fn stamped(tag: [u8; 8], seeds: &[&[u8]], market_id: u8, len: usize) -> AccountInfo<'static> {
    let (key, bump) = Pubkey::find_program_address(seeds, &noirwire_orderbook::ID);
    let info = account(key, noirwire_orderbook::ID, len, false, true);
    let header = Header {
        tag,
        ready: READY,
        market_id,
        bump,
        _padding: [0; 5],
    };
    write(&info, 0, bytemuck::bytes_of(&header));
    info
}

fn global<T: RollupAccount>() -> AccountInfo<'static> {
    stamped(T::TAG, &[T::SEED], 0, T::LEN)
}

fn market_stamped<T: RollupAccount>(len: usize) -> AccountInfo<'static> {
    stamped(T::TAG, &[T::SEED, &[ID]], ID, len)
}

fn run(
    accounts: Vec<AccountInfo<'static>>,
    data: Vec<u8>,
) -> std::result::Result<(), ProgramError> {
    let accounts: &'static [AccountInfo<'static>] = Box::leak(accounts.into_boxed_slice());
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    noirwire_orderbook::entry(&noirwire_orderbook::ID, accounts, data)
}

fn refused(error: Error) -> std::result::Result<(), ProgramError> {
    Err(error.into())
}

fn params() -> MarketParams {
    MarketParams {
        tick: 10,
        base_lot: 1,
        min_size: 1,
        funding_interval: HOUR,
        max_price_age: 60,
        open_interest_cap: 1_000_000,
        position_cap: 1_000_000,
        band_bps: 500,
        im_bps: 1_000,
        mm_bps: 500,
        liq_penalty_bps: 100,
        max_move_bps: 300,
        min_publish_gap: 1,
        max_open_orders: 4,
        kind: KIND_PERP,
        market_id: ID,
        ..MarketParams::zeroed()
    }
}

fn pool_page(page: u32) -> AccountInfo<'static> {
    let info = stamped(
        PoolPageData::TAG,
        &[POOL_SEED, &page.to_le_bytes()],
        0,
        pool_page_len(SLOTS).unwrap(),
    );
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
        &[SIDECAR_SEED],
        0,
        sidecar_len(MIN_SEATS).unwrap(),
    );
    let seats = u32::try_from(MIN_SEATS).unwrap().to_le_bytes();
    write(&info, HEADER_LEN, &seats);
    write(&info, HEADER_LEN + 4, &seats);
    info
}

/// A seated trader: its view and the one order key the view takes next.
struct Person {
    owner: Pubkey,
    view: AccountInfo<'static>,
    key: Pubkey,
    seat: u32,
}

/// One perp market of the next layout with the pool on, an extension, a heap and its row
/// on risk page 0, the mark `MARK` published at `NOW`.
struct World {
    exchange: Exchange,
    root4: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    market: AccountInfo<'static>,
    book: AccountInfo<'static>,
    price: AccountInfo<'static>,
    tape: AccountInfo<'static>,
    stats: AccountInfo<'static>,
    ext: AccountInfo<'static>,
    page: AccountInfo<'static>,
    heap: AccountInfo<'static>,
    sidecar: AccountInfo<'static>,
    pool: Vec<AccountInfo<'static>>,
}

impl World {
    fn new(extra_gates: u32) -> World {
        runtime();
        let mut exchange = Exchange {
            bump: Pubkey::find_program_address(&[EXCHANGE_SEED], &noirwire_orderbook::ID).1,
            admin: ADMIN,
            pending_admin: None,
            gate: Pubkey::new_unique(),
            oracle: Pubkey::new_unique(),
            paused: false,
            max_steps: MAX_STEPS_LIMIT,
            collateral_token: 0,
            tokens: Default::default(),
            perp_markets: 1,
            max_seats_per_day: 100,
            seats_day: 0,
            seats_opened: 0,
            public_custody: 0,
            quote: QuoteGuard::unbound(),
            seat_capacity: u32::try_from(MIN_SEATS).unwrap(),
            layout: LAYOUT_V4,
            min_seat_deposit: 0,
            pause_changes: 0,
            pause_gap: 0,
            pause_changed_at: 0,
        };
        exchange.quote.ok_until = i64::MAX;
        exchange.tokens[0] = TokenInfo {
            mint: MINT,
            custody: Pubkey::new_from_array([0x55; 32]),
            custody_nonce: 0,
            custody_bump: 255,
        };

        let heap_entries = heap_capacity_of(21);
        let heap = market_stamped::<HeapData>(heap_len(heap_entries).unwrap());
        TriggerHeap::init(&mut heap.try_borrow_mut_data().unwrap(), heap_entries).unwrap();

        let root4 = global::<Root4Data>();
        {
            let mut root = load_mut::<Root4Data>(&root4, Scope::Global).unwrap();
            root.gates = CORE4
                | NEW_CLAIMS
                | with_prerequisites(ATTACHED_EXITS)
                | with_prerequisites(NEW_FUNDING)
                | extra_gates;
            root.created_mask = 1;
            root.perp_mask = 1;
            root.market_ext_mask = 1;
            root.home_pages = HOME_PAGES_ON;
            root.heap_steps[0] = 21;
        }
        let market = market_stamped::<MarketData>(MarketData::LEN);
        {
            let mut data = load_mut::<MarketData>(&market, Scope::Market(ID)).unwrap();
            data.params = params();
            data.capacity = 64;
        }
        let book = market_stamped::<BookData>(BookData::LEN);
        load_mut::<BookData>(&book, Scope::Market(ID))
            .unwrap()
            .book
            .header = BookHeader {
            market_id: ID,
            last_funding_time: NOW,
            ..BookHeader::zeroed()
        };
        let ext = market_stamped::<MarketExtData>(MarketExtData::LEN);
        {
            let mut clock = FundingClock::zeroed();
            noirwire_orderbook_engine::start_clock(&mut clock, HOUR, NOW).unwrap();
            let mut data = load_mut::<MarketExtData>(&ext, Scope::Market(ID)).unwrap();
            data.scale_atoms = 1_000_000;
            data.mult_ppm = 1_000_000;
            data.clock = clock;
        }
        let page = market_stamped::<RiskPageData>(RiskPageData::LEN);
        init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();

        let ledger = stamped(
            LedgerData::TAG,
            &[LEDGER_SEED],
            0,
            noirwire_orderbook::state::ledger_len(MIN_SEATS),
        );
        {
            let mut data = load_next_ledger_mut(&exchange, &ledger).unwrap();
            let mut seats = data.engine();
            open_reserved_seat(&mut seats, FEE_SEAT, &[0xF0; 32]).unwrap();
            open_reserved_seat(&mut seats, INSURANCE_SEAT, &[0xF1; 32]).unwrap();
            push_new_seats(&mut seats, 2, u32::try_from(MIN_SEATS).unwrap()).unwrap();
        }
        let world = World {
            exchange,
            root4,
            ledger,
            market,
            book,
            price: market_stamped::<PriceData>(PriceData::LEN),
            tape: market_stamped::<TapeData>(TapeData::LEN),
            stats: global::<Stats4Data>(),
            ext,
            page,
            heap,
            sidecar: sidecar(),
            pool: (1..=8).map(pool_page).collect(),
        };
        world.mark_at(MARK, NOW);
        let row = RiskRow::default()
            .mirrored(
                &params(),
                &Price {
                    price: MARK,
                    publish_time: NOW,
                    accepted_at: NOW,
                },
                &BookHeader::zeroed(),
            )
            .unwrap();
        put_row(&world.page, ID, &row, 0, PageStamp::Off).unwrap();
        world
    }

    fn mark_at(&self, price: u64, when: i64) {
        load_mut::<PriceData>(&self.price, Scope::Market(ID))
            .unwrap()
            .price = Price {
            price,
            publish_time: when,
            accepted_at: when,
        };
    }

    fn row(&self) -> RiskRow {
        risk_row(&self.page.try_borrow_data().unwrap(), ID).unwrap()
    }

    fn close_session(&self) {
        let row = RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: NOW,
            ..self.row()
        };
        put_row(&self.page, ID, &row, 0, PageStamp::Off).unwrap();
    }

    fn exchange_account(&self) -> AccountInfo<'static> {
        let mut bytes = Vec::new();
        self.exchange.try_serialize(&mut bytes).unwrap();
        let key = Pubkey::find_program_address(&[EXCHANGE_SEED], &noirwire_orderbook::ID).0;
        let info = account(
            key,
            noirwire_orderbook::ID,
            8 + Exchange::INIT_SPACE,
            false,
            true,
        );
        write(&info, 0, &bytes);
        info
    }

    /// A trader whose seat holds `funds`, with a view that takes one order key.
    fn person(&self, funds: u64) -> Person {
        let owner = Pubkey::new_unique();
        let view = stamped(
            ViewData::TAG,
            &[VIEW_SEED, owner.as_ref()],
            0,
            ViewData::LEN,
        );
        let key = Pubkey::new_unique();
        let mut data = load_next_ledger_mut(&self.exchange, &self.ledger).unwrap();
        let mut seats = data.engine();
        let seat = take_seat(&mut seats, &owner.to_bytes()).unwrap();
        engine_deposit(&mut seats, seat, Asset::Collateral, funds).unwrap();
        {
            let mut held = load_mut::<ViewData>(&view, Scope::Owner(&owner)).unwrap();
            held.owner = owner.to_bytes();
            held.order_keys[0] = key.to_bytes();
            record_seat(&mut held, seat, &seats.seats[seat as usize]);
        }
        Person {
            owner,
            view,
            key,
            seat,
        }
    }

    fn base(&self, person: &Person) -> i64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[person.seat as usize]
            .perp[0]
            .base
    }

    fn pool_and_page(&self) -> Vec<AccountInfo<'static>> {
        [self.page.clone(), self.sidecar.clone()]
            .into_iter()
            .chain(self.pool.iter().cloned())
            .collect()
    }

    fn place(
        &self,
        person: &mut Person,
        side: u8,
        order_type: u8,
        price: u64,
        size: u64,
        exits: Vec<ExitSpecInput>,
    ) -> std::result::Result<(), ProgramError> {
        let now = CLOCK.get();
        let replacement = Pubkey::new_unique();
        let mut accounts = vec![
            signer(person.key),
            person.view.clone(),
            self.exchange_account(),
            self.root4.clone(),
            self.ledger.clone(),
            self.market.clone(),
            self.book.clone(),
            self.price.clone(),
            self.tape.clone(),
            self.stats.clone(),
            self.ext.clone(),
        ];
        accounts.extend(self.pool_and_page());
        accounts.push(self.heap.clone());
        let data = noirwire_orderbook::instruction::PlaceOrderV4 {
            expires_at: now + 30,
            replacement,
            client_order_id: 1,
            market_id: ID,
            order: order(side, order_type, price, size),
            exits,
        }
        .data();
        let result = run(accounts, data);
        if result.is_ok() {
            person.key = replacement;
        }
        result
    }

    fn fire(&self) -> std::result::Result<(), ProgramError> {
        let data = noirwire_orderbook::instruction::FireTriggersV4 {
            market_id: ID,
            max: 4,
        }
        .data();
        let mut accounts = vec![
            self.exchange_account(),
            self.root4.clone(),
            self.ledger.clone(),
            self.market.clone(),
            self.book.clone(),
            self.price.clone(),
            self.tape.clone(),
            self.stats.clone(),
            self.heap.clone(),
            instructions_sysvar_holding(&data),
            self.ext.clone(),
        ];
        accounts.extend(self.pool_and_page());
        run(accounts, data)
    }

    /// Every account a reader of the rollup sees: all but the ledger, the book, the pool,
    /// the heap and the views.
    fn public(&self) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("root", bytes_of(&self.root4)),
            ("market", bytes_of(&self.market)),
            ("price", bytes_of(&self.price)),
            ("tape", bytes_of(&self.tape)),
            ("statistics", bytes_of(&self.stats)),
            ("extension", bytes_of(&self.ext)),
            ("risk page", bytes_of(&self.page)),
        ]
    }
}

/// The instructions sysvar of a transaction whose one instruction is this program's `data`.
fn instructions_sysvar_holding(data: &[u8]) -> AccountInfo<'static> {
    let program = noirwire_orderbook::ID;
    let built = BorrowedInstruction {
        program_id: &program,
        accounts: Vec::<BorrowedAccountMeta>::new(),
        data,
    };
    let mut bytes = solana_instructions_sysvar::construct_instructions_data(&[built]);
    solana_instructions_sysvar::store_current_index_checked(&mut bytes, 0).unwrap();
    let info = account(
        solana_instructions_sysvar::ID,
        anchor_lang::system_program::ID,
        bytes.len(),
        false,
        false,
    );
    write(&info, 0, &bytes);
    info
}

fn order(side: u8, order_type: u8, price: u64, size: u64) -> OrderInput {
    OrderInput {
        side,
        order_type,
        price,
        size,
        secret: [7; 16],
        reduce_only: false,
        expiry: 0,
    }
}

fn stop(trigger: u64) -> ExitSpecInput {
    ExitSpecInput {
        kind: EXIT_STOP_LOSS,
        flags: SPEC_WHOLE,
        share_bps: 0,
        size: 0,
        trigger,
        worst: 0,
        expiry: 0,
        secret: [9; 16],
    }
}

/// A long of `LOTS` protected by a stop at `trigger`, and a flat trader's bid at 930 that
/// would open a short if the stop filled against it, the mark then fallen to 940.
fn stop_above_a_flat_bid(trigger: u64, with_bid: bool) -> (World, Person, Person) {
    let world = World::new(SESSIONS);
    let mut maker = world.person(FUNDS);
    let mut long = world.person(FUNDS);
    let mut flat = world.person(FUNDS);
    world
        .place(&mut maker, ASK, LIMIT, MARK, LOTS, Vec::new())
        .unwrap();
    world
        .place(&mut long, BID, IMMEDIATE, MARK, LOTS, vec![stop(trigger)])
        .unwrap();
    assert_eq!(world.base(&long), LOTS as i64);
    if with_bid {
        world
            .place(&mut flat, BID, LIMIT, 930, LOTS, Vec::new())
            .unwrap();
    }
    world.mark_at(940, NOW);
    (world, long, flat)
}

#[test]
fn a_fired_stop_opens_nothing_for_a_flat_maker_while_the_session_is_closed() {
    let (open, long, flat) = stop_above_a_flat_bid(950, true);
    open.fire().unwrap();
    assert_eq!(
        (open.base(&long), open.base(&flat)),
        (0, LOTS as i64),
        "in an open session the stop fills the bid"
    );

    let (closed, long, flat) = stop_above_a_flat_bid(950, true);
    closed.close_session();
    closed.fire().unwrap();
    assert_eq!((closed.base(&long), closed.base(&flat)), (LOTS as i64, 0));
}

#[test]
fn a_shared_order_is_refused_while_the_session_is_closed() {
    let world = World::new(with_prerequisites(SHARED_BUDGET) | SESSIONS);
    let house = world.person(FUNDS);
    let budget = stamped(
        SharedBudgetData::TAG,
        &[SharedBudgetData::SEED, &house.seat.to_le_bytes()],
        0,
        SharedBudgetData::LEN,
    );
    {
        let scope = Scope::Page(house.seat.to_le_bytes());
        let mut data = load_mut::<SharedBudgetData>(&budget, scope).unwrap();
        data.seat = house.seat;
        data.show_cap = 1_000_000;
        data.owner = house.owner.to_bytes();
    }
    let place = |key: Pubkey, replacement: Pubkey| {
        let mut accounts = vec![
            signer(key),
            house.view.clone(),
            world.exchange_account(),
            world.root4.clone(),
            world.ledger.clone(),
            world.market.clone(),
            world.book.clone(),
            world.price.clone(),
            world.tape.clone(),
            world.stats.clone(),
            budget.clone(),
            world.ext.clone(),
        ];
        accounts.extend(world.pool_and_page());
        let data = noirwire_orderbook::instruction::PlaceSharedOrderV4 {
            expires_at: NOW + 30,
            replacement,
            client_order_id: 1,
            market_id: ID,
            order: order(BID, POST_ONLY, 990, 1),
        }
        .data();
        run(accounts, data)
    };
    let next = Pubkey::new_unique();
    assert_eq!(place(house.key, next), Ok(()), "open, the quote rests");

    world.close_session();
    assert_eq!(
        place(next, Pubkey::new_unique()),
        refused(engine(EngineError::SessionClosed))
    );
}

#[test]
fn a_fire_pass_that_leaves_an_exit_waiting_writes_the_public_bytes_of_one_that_finds_nothing_due() {
    let (waiting, long, _) = stop_above_a_flat_bid(950, false);
    let (idle, _, _) = stop_above_a_flat_bid(900, false);
    assert_eq!(waiting.public(), idle.public(), "the two start alike");
    for second in 0..6 {
        for world in [&waiting, &idle] {
            CLOCK.set(NOW + second * 7);
            world.mark_at(940, NOW + second * 7);
            world.fire().unwrap();
        }
        for ((name, left), (_, right)) in waiting.public().into_iter().zip(idle.public()) {
            assert_eq!(left, right, "the {name} account, pass {second}");
        }
    }
    assert_eq!(waiting.base(&long), LOTS as i64);
}

#[test]
fn an_order_its_exits_refuse_leaves_every_public_byte_and_the_funding_clock() {
    let world = World::new(0);
    let mut trader = world.person(FUNDS);
    let later = NOW + 2 * HOUR + 5;
    CLOCK.set(later);
    world.mark_at(MARK, later);
    let before = world.public();

    // A stop above the mark would fire on the long the moment it opened.
    world
        .place(&mut trader, BID, LIMIT, MARK, LOTS, vec![stop(1_100)])
        .unwrap();
    {
        let view = load::<ViewData>(&trader.view, Scope::Owner(&trader.owner)).unwrap();
        let at = usize::try_from(view.results_written - 1).unwrap() % RESULTS;
        assert_eq!(
            view.results[at].status, STATUS_REFUSED,
            "the order was refused"
        );
    }
    for ((name, after), (_, was)) in world.public().into_iter().zip(before.clone()) {
        assert_eq!(after, was, "the {name} account");
    }

    world
        .place(&mut trader, BID, LIMIT, 990, LOTS, Vec::new())
        .unwrap();
    assert_ne!(
        bytes_of(&world.ext),
        before[5].1,
        "an order that runs does move the clock"
    );
}

#[test]
fn a_next_layout_order_fills_at_most_six_makers_of_twenty() {
    let world = World::new(0);
    for _ in 0..20 {
        let mut maker = world.person(FUNDS);
        world
            .place(&mut maker, ASK, LIMIT, MARK, 1, Vec::new())
            .unwrap();
    }
    let mut taker = world.person(FUNDS);
    world
        .place(&mut taker, BID, IMMEDIATE, MARK, 20, Vec::new())
        .unwrap();
    assert_eq!(world.base(&taker), 6);
}

#[test]
fn a_reconcile_that_clears_a_capped_record_clears_the_mark_on_its_risk_row() {
    let world = World::new(0);
    load_mut::<MarketData>(&world.market, Scope::Market(ID))
        .unwrap()
        .params
        .uncovered_shortfall = 500;
    let capped = RiskRow {
        uncovered_shortfall: 500,
        loss_capped: 1,
        ..world.row()
    };
    put_row(&world.page, ID, &capped, 0, PageStamp::Off).unwrap();

    let mut accounts = vec![
        world.exchange_account(),
        world.root4.clone(),
        world.ledger.clone(),
        world.market.clone(),
    ];
    accounts.extend(world.pool_and_page());
    let data = noirwire_orderbook::instruction::ReconcileShortfallV4 {
        count: noirwire_orderbook_engine::SCAN_SEATS_PER_CALL,
    }
    .data();
    assert_eq!(run(accounts, data), Ok(()));

    let row = world.row();
    assert_eq!((row.uncovered_shortfall, row.loss_capped), (0, 0));
}

/// The accounts each call to the magic program named, in order.
fn magic_calls() -> Vec<Vec<Pubkey>> {
    CALLS.with_borrow(|calls| {
        calls
            .iter()
            .filter(|call| call.program_id.to_bytes() == MAGIC_PROGRAM_ID.to_bytes())
            .map(|call| call.accounts.iter().map(|meta| meta.pubkey).collect())
            .collect()
    })
}

#[test]
fn crediting_a_whole_claim_takes_its_entry_out_of_the_claim_book_and_closes_no_account() {
    let world = World::new(with_prerequisites(INBOX_CREDIT));
    let person = world.person(FUNDS);
    let book = stamped(
        ClaimBookData::TAG,
        &[CLAIM_BOOK_SEED],
        0,
        claim_book_len(CLAIM_CREATE_ENTRIES),
    );
    {
        let mut data = book.try_borrow_mut_data().unwrap();
        ClaimBook::open(&mut data[..])
            .unwrap()
            .prepare_add(person.owner.to_bytes(), 700)
            .unwrap()
            .apply();
    }
    let accounts = vec![
        signer(person.owner),
        world.exchange_account(),
        world.root4.clone(),
        world.ledger.clone(),
        person.view.clone(),
        book.clone(),
        world.sidecar.clone(),
    ];
    let data = noirwire_orderbook::instruction::CreditClaimV4 {}.data();
    assert_eq!(run(accounts, data), Ok(()));
    assert!(
        magic_calls().is_empty(),
        "the magic program is asked to close nothing"
    );
    let bytes = bytes_of(&book);
    let book = ClaimBook::open(&bytes[..]).unwrap();
    assert_eq!((book.count(), book.held(person.owner.to_bytes())), (0, 0));
}

#[test]
fn the_refusal_of_a_switch_after_the_inbox_moved_says_to_run_the_meter_step_again() {
    let refusal = OrderbookError::MigrationInboxMoved;
    assert_eq!(
        refusal.to_string(),
        "The deposit inbox has moved since the meter step wrote the cursor: run the meter step again"
    );
    assert_eq!(u32::from(refusal), 6_293);
}
