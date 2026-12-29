//! The claim book (docs/next-layout/03-deposits.md, 5.8): a record bound for credit that
//! waits on its depositor or on a seat leaves the inbox queue for its depositor's entry in
//! the claim book, booked in the custody meter, so it never holds up the records behind
//! it. The depositor then credits the entry to a seat, or takes it back to a token account
//! it owns. The book is one account the admin creates and grows before the route opens,
//! so no call on the deposit route creates an account at an address anyone can fund first.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use core::cell::{Ref, RefMut};
use core::ops::Deref;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
#[cfg(feature = "test-oracle")]
use noirwire_orderbook_engine::Meter;
use noirwire_orderbook_engine::{
    claim_book_len, Asset, ClaimBook, ClaimBookRefusal, CLAIM_BOOK_HEADER_LEN,
    CLAIM_BOOK_MAX_ENTRIES, CLAIM_CREATE_ENTRIES, CLAIM_ENTRY_LEN, CLAIM_GROW_ENTRIES,
};

use crate::custody::{checked_payee, custody_leg, transfer_out};
use crate::ephemeral;
#[cfg(feature = "test-oracle")]
use crate::errors::engine;
use crate::errors::OrderbookError;
use crate::instructions::trader::credit_view;
use crate::instructions::v4_inbox::{inbox_settled, read_cursor, CURSOR_SEED};
use crate::instructions::v4_loss::after_deposit;
use crate::instructions::v4_reconcile::{book_outflow, coverage, METER_SEED};
use crate::layout::require_gate;
#[cfg(feature = "test-oracle")]
use crate::loader::load_mut;
use crate::loader::{
    finalize_sized, load, load_next_ledger_mut, load_view_mut, ready_sized_data,
    ready_sized_data_mut, Scope,
};
use crate::state::{
    Exchange, RollupAccount, EXCHANGE_SEED, GROWTH_STEP, HEADER_LEN, LEDGER_SEED, VIEW_SEED,
};
use crate::v4::{create_sized_account, Root4Data, INBOX_CREDIT, ROOT4_SEED};

pub const CLAIM_BOOK_SEED: &[u8] = b"claim-book";

/// The claim book's bytes after its header and before its entries, its live count and
/// four reserved bytes, laid out by the engine's `ClaimBook`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ClaimBookData {
    pub bytes: [u8; CLAIM_BOOK_HEADER_LEN - HEADER_LEN],
}

impl RollupAccount for ClaimBookData {
    const TAG: [u8; 8] = *b"nwclaimb";
    const SEED: &'static [u8] = CLAIM_BOOK_SEED;
}

const _: () = assert!(ClaimBookData::LEN == CLAIM_BOOK_HEADER_LEN);
const _: () = assert!(claim_book_len(CLAIM_CREATE_ENTRIES) <= GROWTH_STEP as usize);
const _: () = assert!(claim_book_len(CLAIM_CREATE_ENTRIES + 1) > GROWTH_STEP as usize);
const _: () = assert!(CLAIM_GROW_ENTRIES * CLAIM_ENTRY_LEN <= GROWTH_STEP as usize);
const _: () = assert!((CLAIM_GROW_ENTRIES + 1) * CLAIM_ENTRY_LEN > GROWTH_STEP as usize);

/// The program error of each claim book refusal. Exhaustive, so a new refusal stops the
/// build until it has a code. A book with no entry for the signer is an empty claim, as
/// a claim account that held nothing was.
pub fn claim_book_code(refusal: ClaimBookRefusal) -> OrderbookError {
    match refusal {
        ClaimBookRefusal::Full => OrderbookError::ClaimBookFull,
        ClaimBookRefusal::Empty => OrderbookError::DepositClaimEmpty,
        ClaimBookRefusal::Overflow => OrderbookError::MathOverflow,
        ClaimBookRefusal::Corrupt => OrderbookError::ClaimBookCorrupt,
    }
}

pub(crate) fn claim_book_error(refusal: ClaimBookRefusal) -> Error {
    claim_book_code(refusal).into()
}

/// The claim book's data once its owner, address, tag and readiness are checked, borrowed
/// for writing; its length is checked when it is opened.
pub(crate) fn claim_book_data_mut<'a, 'info>(
    account: &'a AccountInfo<'info>,
) -> Result<RefMut<'a, &'info mut [u8]>> {
    ready_sized_data_mut(
        account,
        Scope::Global,
        ClaimBookData::TAG,
        ClaimBookData::SEED,
    )
}

/// `claim_book_data_mut`, borrowed for reading, so the book may be named read only.
pub(crate) fn claim_book_data<'a>(account: &'a AccountInfo<'_>) -> Result<Ref<'a, &'a mut [u8]>> {
    ready_sized_data(
        account,
        Scope::Global,
        ClaimBookData::TAG,
        ClaimBookData::SEED,
    )
}

/// The book over `bytes`, every byte of the account; bytes that are not a book are
/// `ClaimBookCorrupt`.
pub(crate) fn open_claim_book<B: Deref<Target = [u8]>>(bytes: B) -> Result<ClaimBook<B>> {
    ClaimBook::open(bytes).map_err(claim_book_error)
}

/// The accounts of `credit_claim_v4`: the depositor, its view and the claim book.
#[derive(Accounts)]
pub struct CreditClaimV4<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag and readiness, and by the engine
    /// against its length. Written: the owner's entry leaves it.
    #[account(mut, seeds = [CLAIM_BOOK_SEED], bump)]
    pub claim_book: UncheckedAccount<'info>,
}

/// The depositor credits its whole entry of the claim book to its seat, taking one first
/// when its view has none, as a credit from the inbox does (`SeatDepositTooSmall` below
/// the seat minimum, `SeatTableFull` with no seat free). The meter booked the entry when
/// its records left the queue, so it is not booked again. `DepositClaimEmpty` when the
/// book holds no entry for the depositor. Behind gate bit 8 and refused while the exchange
/// is paused, as a credit is. Once the pool is on the credit is a deposit: it names the
/// sidecar writable as its first remaining account and raises the seat's principal
/// (`PrincipalUnnamed` otherwise). The entry leaves the book, and a later record that
/// waits adds a new one.
pub fn credit_claim_v4(ctx: Context<CreditClaimV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "credit_claim_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(INBOX_CREDIT)?;
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let owner = accounts.owner.key();
    let amount = {
        let mut data = claim_book_data_mut(&accounts.claim_book)?;
        let mut book = open_claim_book(&mut data[..])?;
        let take = book
            .prepare_take(owner.to_bytes())
            .map_err(claim_book_error)?;
        let amount = take.amount();
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut view = load_view_mut(&accounts.view)?;
        credit_view(
            accounts.exchange.min_seat_deposit,
            &mut view,
            &mut ledger.engine(),
            Asset::Collateral,
            amount,
        )?;
        take.apply();
        amount
    };
    after_deposit(
        &accounts.root4,
        &accounts.exchange,
        &accounts.ledger,
        &accounts.view,
        ctx.remaining_accounts,
        amount,
    )
}

/// The accounts of `refund_claim_v4`: the depositor, the claim book, the collateral
/// custody, a token account of the depositor to pay, and the meter and cursor a payout
/// reads.
#[derive(Accounts)]
pub struct RefundClaimV4<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag and readiness, and by the engine
    /// against its length. Written: the owner's entry leaves it.
    #[account(mut, seeds = [CLAIM_BOOK_SEED], bump)]
    pub claim_book: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody authority, checked against its registered seeds.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as a token account of the collateral mint that the owner holds, with no delegate.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral outflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; read for
    /// the unswept credit that covers the meter beside custody.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// The depositor takes its whole entry of the claim book back out of collateral custody
/// to `to`, a token account of the collateral mint it holds with no delegate, booked out
/// of the meter as a withdrawal is (`CustodyShort` while custody and the unswept inbox
/// credit hold less than the meter books). `DepositClaimEmpty` when the book holds no
/// entry for the depositor. Behind no gate bit and not refused while paused, so a claim
/// can always go back to its depositor. The entry leaves the book.
pub fn refund_claim_v4(ctx: Context<RefundClaimV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "refund_claim_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let owner = accounts.owner.key();
    let mut data = claim_book_data_mut(&accounts.claim_book)?;
    let mut book = open_claim_book(&mut data[..])?;
    let take = book
        .prepare_take(owner.to_bytes())
        .map_err(claim_book_error)?;
    let amount = take.amount();
    let exchange = &accounts.exchange;
    let token = custody_leg(
        exchange,
        exchange.collateral_token,
        &accounts.custody_authority,
        &accounts.custody,
        &accounts.token_program,
    )?;
    checked_payee(&accounts.to, &token.mint, &owner)?;
    let covered = coverage(
        exchange,
        &accounts.custody,
        &accounts.cursor,
        exchange.collateral_token,
    )?;
    transfer_out(
        &accounts.custody,
        &accounts.to,
        &accounts.custody_authority,
        token,
        amount,
    )?;
    book_outflow(&accounts.meter, amount, covered)?;
    take.apply();
    Ok(())
}

/// The accounts of `add_claim_book_v4` and `grow_claim_book_v4`.
#[derive(Accounts)]
pub struct BuildClaimBookV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here inside the rollup, or checked by the loader against its seeds,
    /// tag and readiness and by the engine against its length.
    #[account(mut, seeds = [CLAIM_BOOK_SEED], bump)]
    pub claim_book: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: creates the claim book with `CLAIM_CREATE_ENTRIES`
/// entries, one growth step, empty and ready, paid by the exchange. The book is public,
/// as the cursor is. A book that exists is `AccountExists`.
pub fn add_claim_book_v4(ctx: Context<BuildClaimBookV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "add_claim_book_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let len = claim_book_len(CLAIM_CREATE_ENTRIES);
    create_sized_account::<ClaimBookData>(
        &accounts.exchange,
        &accounts.claim_book,
        &accounts.rent_vault,
        Scope::Global,
        ctx.bumps.claim_book,
        len,
    )?;
    finalize_sized::<ClaimBookData>(&accounts.claim_book, Scope::Global, len, |data| {
        open_claim_book(data).map(|_| ())
    })
}

/// The capacity of a book of `capacity` entries grown by `entries`, which is 1 to
/// `CLAIM_GROW_ENTRIES`, one growth step, and never past `CLAIM_BOOK_MAX_ENTRIES`; anything
/// else is `InvalidGrowth`.
pub(crate) fn grown_capacity(capacity: usize, entries: u16) -> Result<usize> {
    let entries = usize::from(entries);
    require!(
        (1..=CLAIM_GROW_ENTRIES).contains(&entries),
        OrderbookError::InvalidGrowth
    );
    capacity
        .checked_add(entries)
        .filter(|grown| *grown <= CLAIM_BOOK_MAX_ENTRIES)
        .ok_or_else(|| OrderbookError::InvalidGrowth.into())
}

/// Readies a book the rollup has just grown from `old_len` bytes: it must be `len` bytes
/// long (`InvalidGrowth`), the added bytes are zeroed and the book opens at its new length.
pub(crate) fn zero_grown(account: &AccountInfo, old_len: usize, len: usize) -> Result<()> {
    let mut data = claim_book_data_mut(account)?;
    require!(data.len() == len, OrderbookError::InvalidGrowth);
    // Security: the engine reads the entries past the count as free only when they are
    // zero, so the grown bytes are zeroed here and not left to the rollup.
    data.get_mut(old_len..)
        .ok_or(OrderbookError::InvalidGrowth)?
        .fill(0);
    open_claim_book(&data[..]).map(|_| ())
}

/// Admin only, on the next layout: adds `entries` free entries to the ready claim book,
/// 1 to `CLAIM_GROW_ENTRIES`, one growth step, paid by the exchange; the book stays ready
/// and every live entry keeps its place. Past `CLAIM_BOOK_MAX_ENTRIES` it is
/// `InvalidGrowth`.
pub fn grow_claim_book_v4(ctx: Context<BuildClaimBookV4>, entries: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "grow_claim_book_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let (capacity, old_len) = {
        let data = claim_book_data(&accounts.claim_book)?;
        (open_claim_book(&data[..])?.capacity(), data.len())
    };
    let len = claim_book_len(grown_capacity(capacity, entries)?);
    ephemeral::grow(
        &accounts.exchange,
        &accounts.claim_book,
        &accounts.rent_vault,
        len,
        u32::try_from(len).map_err(|_| OrderbookError::MathOverflow)?,
    )?;
    zero_grown(&accounts.claim_book, old_len, len)
}

/// The accounts of `close_claim_book_v4`.
#[derive(Accounts)]
pub struct CloseClaimBookV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The Solana inbox as the rollup reads it, checked as the inbox by its loader.
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag and readiness, and by the engine
    /// against its length. Written: closed.
    #[account(mut, seeds = [CLAIM_BOOK_SEED], bump)]
    pub claim_book: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, on the next layout: closes the claim book, its rent back to the exchange.
/// `ClaimBookInUse` unless the book owes nothing, the cursor is closed (mode 0), and the
/// inbox as the rollup reads it takes no deposit and has no marked record the cursor has
/// not decided, so no record can reach the book again.
pub fn close_claim_book_v4(ctx: Context<CloseClaimBookV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_claim_book_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let exchange = &accounts.exchange;
    let cursor = read_cursor(&accounts.cursor)?;
    let mint = exchange.token(exchange.collateral_token)?.mint;
    let settled = inbox_settled(&accounts.inbox, &mint, &cursor)?;
    let empty = {
        let data = claim_book_data(&accounts.claim_book)?;
        open_claim_book(&data[..])?.count() == 0
    };
    require!(
        empty && cursor.mode() == 0 && settled,
        OrderbookError::ClaimBookInUse
    );
    ephemeral::close(exchange, &accounts.claim_book, &accounts.rent_vault)
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
pub struct DevClaimBookV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the entries' sum.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag and readiness, and by the engine
    /// against its length. Written: the entries.
    #[account(mut, seeds = [CLAIM_BOOK_SEED], bump)]
    pub claim_book: UncheckedAccount<'info>,
}

/// The first bytes of every depositor `dev_claim_book_v4` makes up; the last four are its
/// serial.
#[cfg(feature = "test-oracle")]
const SYNTHETIC_PREFIX: [u8; 28] = [0xD5; 28];

/// The serial of a synthetic depositor's entry, `None` for any other entry.
#[cfg(feature = "test-oracle")]
fn synthetic_serial(row: &[u8]) -> Option<u32> {
    let serial = row.strip_prefix(&SYNTHETIC_PREFIX)?.get(..4)?;
    Some(u32::from_le_bytes(serial.try_into().ok()?))
}

/// The test seam that fills the claim book toward full without depositors. Admin only, on
/// the next layout: appends `entries` entries of one atom and one record under synthetic
/// depositors no live entry holds, which no signer can be, so none is ever credited or
/// paid, and books their sum in the meter as a claim would. Past the book's free entries
/// it is `ClaimBookFull`.
#[cfg(feature = "test-oracle")]
pub fn dev_claim_book_v4(ctx: Context<DevClaimBookV4>, entries: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_claim_book_v4")?;
    let mut data = claim_book_data_mut(&accounts.claim_book)?;
    let (count, capacity) = {
        let book = open_claim_book(&data[..])?;
        (book.count(), book.capacity())
    };
    let total = count
        .checked_add(usize::from(entries))
        .filter(|total| *total <= capacity)
        .ok_or(OrderbookError::ClaimBookFull)?;
    let rows = data
        .get_mut(claim_book_len(0)..claim_book_len(total))
        .ok_or(OrderbookError::ClaimBookCorrupt)?;
    let (live, free) = rows.split_at_mut(count * CLAIM_ENTRY_LEN);
    require!(
        free.iter().all(|byte| *byte == 0),
        OrderbookError::ClaimBookCorrupt
    );
    let first = match live
        .chunks_exact(CLAIM_ENTRY_LEN)
        .filter_map(synthetic_serial)
        .max()
    {
        Some(last) => last.checked_add(1).ok_or(OrderbookError::MathOverflow)?,
        None => 0,
    };
    first
        .checked_add(u32::from(entries))
        .ok_or(OrderbookError::MathOverflow)?;
    load_mut::<Meter>(&accounts.meter, Scope::Global)?
        .book_inflow(u64::from(entries))
        .map_err(engine)?;
    for (serial, row) in (first..).zip(free.chunks_exact_mut(CLAIM_ENTRY_LEN)) {
        let mut entry = [0u8; CLAIM_ENTRY_LEN];
        entry[..28].copy_from_slice(&SYNTHETIC_PREFIX);
        entry[28..32].copy_from_slice(&serial.to_le_bytes());
        entry[32..40].copy_from_slice(&1u64.to_le_bytes());
        entry[40..48].copy_from_slice(&1u64.to_le_bytes());
        row.copy_from_slice(&entry);
    }
    let stored = u32::try_from(total).map_err(|_| OrderbookError::ClaimBookCorrupt)?;
    data.get_mut(HEADER_LEN..HEADER_LEN + 4)
        .ok_or(OrderbookError::ClaimBookCorrupt)?
        .copy_from_slice(&stored.to_le_bytes());
    open_claim_book(&data[..]).map(|_| ())
}
