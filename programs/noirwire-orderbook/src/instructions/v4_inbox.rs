//! The deposit inbox (docs/next-layout/03-deposits.md): a ring of deposit records on
//! Solana that a depositor pays into and the inbox admin acknowledges, sweeps and refunds,
//! and the rollup cursor that credits each record to its depositor's seat once.
//!
//! The Solana calls read no exchange: the exchange lives in the rollup, so they are
//! authenticated by the inbox's own admin and accounts, and run under every layout. The
//! engine's `inbox` module holds every rule; these calls check accounts and move tokens.
//! A call that changes the inbox and moves tokens does both or, refused or failed, neither.

use anchor_lang::prelude::*;
use anchor_lang::system_program::{self, Allocate, Assign, CreateAccount, Transfer};
use bytemuck::{Pod, Zeroable};
use core::cell::{Ref, RefMut};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::{
    Asset, CreditContext, CreditStep, Cursor, Decision, Inbox, InboxRecord, InboxRefusal,
    InboxView, LedgerHeader, Meter, ParkReason, Seat, SeatLookup, CURSOR_LEN, INBOX_LEN,
};

use crate::custody::{
    associated_token_address, checked_custody, checked_holding, checked_payee,
    require_token_program, transfer_in, transfer_signed, TOKEN_PROGRAM_ID,
};
use crate::errors::{engine, OrderbookError};
use crate::instructions::trader::credit_view;
use crate::instructions::v4_deposit_claims::{DepositClaimData, DEPOSIT_CLAIM_SEED};
use crate::instructions::v4_loss::{add_credit, principal_sidecar, raise_principals};
use crate::instructions::v4_reconcile::METER_SEED;
use crate::layout::require_gate;
#[cfg(feature = "test-oracle")]
use crate::loader::finalize_whole;
use crate::loader::{
    finalize, load, load_mut, load_next_ledger, load_next_ledger_mut, load_view_mut, ready_data,
    ready_data_mut, Scope,
};
use crate::program::NoirwireOrderbook;
use crate::program_data::{programdata_address, ProgramData};
use crate::state::{
    Exchange, Header, RollupAccount, ViewData, EXCHANGE_SEED, HEADER_LEN, LEDGER_SEED, READY,
    VIEW_SEED,
};
use crate::v4::{create_account, Root4Data, INBOX_CREDIT, ROOT4_SEED};
use crate::view::is_seated;

pub const INBOX_SEED: &[u8] = b"inbox";
pub const DEPOSIT_AUTHORITY_SEED: &[u8] = b"deposit-authority";
pub const CURSOR_SEED: &[u8] = b"inbox-cursor";
pub const INBOX_TAG: [u8; 8] = *b"nwinbox_";

/// The inbox's key fields, which the program writes at `init_inbox` and the engine never
/// touches.
const ADMIN_AT: usize = 96;
const SWEEP_OWNER_AT: usize = 128;
const MINT_AT: usize = 160;
const SCHEMA_AT: usize = 11;
const SCHEMA: u8 = 1;

/// The SPL Token mint layout, as far as `init_inbox` reads it.
const MINT_LEN: usize = 82;
const MINT_INITIALIZED_AT: usize = 45;

/// The rollup cursor's bytes after its header, laid out by the engine's `Cursor`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct CursorData {
    pub bytes: [u8; CURSOR_LEN - HEADER_LEN],
}

impl RollupAccount for CursorData {
    const TAG: [u8; 8] = *b"nwcursor";
    const SEED: &'static [u8] = CURSOR_SEED;
}

const _: () = assert!(CursorData::LEN == CURSOR_LEN);

/// The program error of each inbox refusal. Exhaustive, so a new refusal stops the build
/// until it has a code. Bytes that contradict each other are an inbox or a cursor that is
/// not the one the call needs.
pub fn inbox_code(refusal: InboxRefusal) -> OrderbookError {
    match refusal {
        InboxRefusal::Closed => OrderbookError::InboxClosed,
        InboxRefusal::DepositTooSmall => OrderbookError::DepositTooSmall,
        InboxRefusal::Full => OrderbookError::InboxFull,
        InboxRefusal::AckRange => OrderbookError::AckRange,
        InboxRefusal::DispositionInvalid => OrderbookError::DispositionInvalid,
        InboxRefusal::SweepRange => OrderbookError::SweepRange,
        InboxRefusal::RefundNotDue => OrderbookError::RefundNotDue,
        InboxRefusal::Gap => OrderbookError::InboxGap,
        InboxRefusal::ModeInvalid => OrderbookError::InboxModeInvalid,
        InboxRefusal::ViewMismatch => OrderbookError::InboxViewMismatch,
        InboxRefusal::SweepMismatch => OrderbookError::SweepMismatch,
        InboxRefusal::CallSize => OrderbookError::MalformedRemainingAccounts,
        InboxRefusal::Overflow => OrderbookError::MathOverflow,
        InboxRefusal::Corrupt => OrderbookError::InboxWrongAccount,
        InboxRefusal::NotStuck => OrderbookError::InboxNotStuck,
    }
}

fn inbox(refusal: InboxRefusal) -> Error {
    inbox_code(refusal).into()
}

fn wrong_account() -> Error {
    OrderbookError::InboxWrongAccount.into()
}

/// The inbox's data once it is proven the inbox: owned by this program, at the address its
/// seed derives with the bump it stores, tagged, of the inbox's length, made under schema
/// 1 and ready. Anything else is `InboxWrongAccount`.
fn inbox_data<'a>(account: &'a AccountInfo<'_>) -> Result<Ref<'a, &'a mut [u8]>> {
    let data = ready_data(account, Scope::Global, INBOX_TAG, INBOX_SEED, INBOX_LEN)
        .map_err(|_| wrong_account())?;
    require!(
        data.get(SCHEMA_AT) == Some(&SCHEMA),
        OrderbookError::InboxWrongAccount
    );
    Ok(data)
}

/// `inbox_data`, borrowed for writing.
fn inbox_data_mut<'a, 'info>(
    account: &'a AccountInfo<'info>,
) -> Result<RefMut<'a, &'info mut [u8]>> {
    let data = ready_data_mut(account, Scope::Global, INBOX_TAG, INBOX_SEED, INBOX_LEN)
        .map_err(|_| wrong_account())?;
    require!(
        data.get(SCHEMA_AT) == Some(&SCHEMA),
        OrderbookError::InboxWrongAccount
    );
    Ok(data)
}

fn key_at(data: &[u8], at: usize) -> Result<Pubkey> {
    data.get(at..at.saturating_add(32))
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .map(Pubkey::new_from_array)
        .ok_or_else(wrong_account)
}

fn put_key(data: &mut [u8], at: usize, key: &Pubkey) -> Result<()> {
    data.get_mut(at..at.saturating_add(32))
        .ok_or_else(wrong_account)?
        .copy_from_slice(key.as_ref());
    Ok(())
}

/// Refuses with `NotAdmin` unless `admin` is the inbox's admin.
fn require_admin(data: &[u8], admin: &Pubkey) -> Result<()> {
    require_keys_eq!(key_at(data, ADMIN_AT)?, *admin, OrderbookError::NotAdmin);
    Ok(())
}

/// The program address that owns the deposit vault and alone signs its transfers.
pub fn deposit_authority() -> (Pubkey, u8) {
    Pubkey::find_program_address(&[DEPOSIT_AUTHORITY_SEED], &crate::ID)
}

/// Refuses with `InboxWrongAccount` unless `vault` is the deposit authority's associated
/// token account of `mint`, a token account of `mint` the authority owns.
fn require_vault(vault: &AccountInfo, authority: &Pubkey, mint: &Pubkey) -> Result<()> {
    require_keys_eq!(
        *vault.key,
        associated_token_address(authority, mint),
        OrderbookError::InboxWrongAccount
    );
    checked_holding(vault, mint, authority).map_err(|_| wrong_account())?;
    Ok(())
}

/// Refuses with `InboxWrongAccount` unless `holding` is `owner`'s associated token account
/// of `mint`, initialized, holding at least `amount`.
fn require_own_holding(
    holding: &AccountInfo,
    owner: &Pubkey,
    mint: &Pubkey,
    amount: u64,
) -> Result<()> {
    require_keys_eq!(
        *holding.key,
        associated_token_address(owner, mint),
        OrderbookError::InboxWrongAccount
    );
    let parsed = checked_holding(holding, mint, owner).map_err(|_| wrong_account())?;
    require!(parsed.amount >= amount, OrderbookError::InboxWrongAccount);
    Ok(())
}

/// Refuses with `InboxWrongAccount` unless a payout to `destination` reaches `owner`
/// alone: an initialized token account of `mint` whose owner is `owner`, with no delegate
/// (`checked_payee`). Any such account will do, so a closed one is replaced by opening
/// another.
fn require_payee(destination: &AccountInfo, owner: &Pubkey, mint: &Pubkey) -> Result<()> {
    checked_payee(destination, mint, owner).map_err(|_| wrong_account())
}

fn require_token(token_program: &AccountInfo) -> Result<()> {
    require_token_program(token_program).map_err(|_| wrong_account())
}

fn require_mint(mint: &AccountInfo) -> Result<()> {
    let data = mint.try_borrow_data()?;
    let initialized = *mint.owner == TOKEN_PROGRAM_ID
        && data.len() == MINT_LEN
        && data.get(MINT_INITIALIZED_AT) == Some(&1);
    require!(initialized, OrderbookError::InboxWrongAccount);
    Ok(())
}

#[derive(Accounts)]
pub struct InitInbox<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(
        constraint = programdata_address(&program)? == Some(program_data.key())
            @ OrderbookError::NotUpgradeAuthority
    )]
    pub program: Program<'info, NoirwireOrderbook>,
    #[account(
        constraint = program_data.upgrade_authority_address == Some(authority.key())
            @ OrderbookError::NotUpgradeAuthority
    )]
    pub program_data: Account<'info, ProgramData>,
    /// CHECK: Created here, on Solana, at its seed's address.
    #[account(mut, seeds = [INBOX_SEED], bump)]
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Read as an initialized SPL Token mint.
    pub mint: UncheckedAccount<'info>,
    /// CHECK: The program address that owns the vault; it never holds data.
    #[account(seeds = [DEPOSIT_AUTHORITY_SEED], bump)]
    pub deposit_authority: UncheckedAccount<'info>,
    /// CHECK: Read as the deposit authority's associated token account of the mint.
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Read as a token account of the mint whose owner is not the deposit authority.
    pub sweep_to: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

/// Creates the inbox on Solana, closed, with the signer as its admin. Only the program's
/// upgrade authority may, as only it may create the exchange. The owner of `sweep_to`
/// becomes the sweep owner, whose token accounts of the mint alone a sweep pays, and
/// `mint` the one token a deposit carries, both fixed here for the inbox's life. The vault
/// is created beforehand, in the same transaction, as the deposit authority's associated
/// token account of the mint; a sweep owner that is the deposit authority is refused.
pub fn init_inbox(ctx: Context<InitInbox>, sweep_to: Pubkey, min_deposit: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_keys_eq!(
        *accounts.sweep_to.key,
        sweep_to,
        OrderbookError::InboxWrongAccount
    );
    require!(min_deposit > 0, OrderbookError::DepositTooSmall);
    require_mint(&accounts.mint)?;
    let mint = *accounts.mint.key;
    require_vault(&accounts.vault, accounts.deposit_authority.key, &mint)?;
    let destination =
        crate::custody::token_account(&accounts.sweep_to).map_err(|_| wrong_account())?;
    require_keys_eq!(destination.mint, mint, OrderbookError::InboxWrongAccount);
    let sweep_owner = destination.owner;
    require_keys_neq!(
        sweep_owner,
        *accounts.deposit_authority.key,
        OrderbookError::InboxWrongAccount
    );
    create_inbox(
        &accounts.authority,
        &accounts.inbox,
        &accounts.system_program,
        ctx.bumps.inbox,
    )?;
    let mut data = accounts.inbox.try_borrow_mut_data()?;
    let header = Header {
        tag: INBOX_TAG,
        ready: READY,
        market_id: 0,
        bump: ctx.bumps.inbox,
        _padding: [0; 5],
    };
    data.get_mut(..HEADER_LEN)
        .ok_or(OrderbookError::AccountMissing)?
        .copy_from_slice(bytemuck::bytes_of(&header));
    *data
        .get_mut(SCHEMA_AT)
        .ok_or(OrderbookError::AccountMissing)? = SCHEMA;
    put_key(&mut data, ADMIN_AT, accounts.authority.key)?;
    put_key(&mut data, SWEEP_OWNER_AT, &sweep_owner)?;
    put_key(&mut data, MINT_AT, &mint)?;
    Inbox::init(&mut data, min_deposit).map_err(inbox)?;
    Ok(())
}

/// Makes the inbox account this program's, rent exempt, at its seed's address. Lamports
/// someone sent to the address first are kept and topped up, so they cannot stop the
/// creation.
fn create_inbox<'info>(
    payer: &Signer<'info>,
    inbox_account: &AccountInfo<'info>,
    system: &Program<'info, System>,
    bump: u8,
) -> Result<()> {
    require!(
        inbox_account.data_is_empty() && *inbox_account.owner == system_program::ID,
        OrderbookError::AccountExists
    );
    let bump = [bump];
    let seeds: &[&[u8]] = &[INBOX_SEED, &bump];
    let signer = &[seeds];
    let space = u64::try_from(INBOX_LEN).map_err(|_| OrderbookError::MathOverflow)?;
    let rent = Rent::get()?.minimum_balance(INBOX_LEN);
    let held = inbox_account.lamports();
    if held == 0 {
        return system_program::create_account(
            CpiContext::new_with_signer(
                system.key(),
                CreateAccount {
                    from: payer.to_account_info(),
                    to: inbox_account.clone(),
                },
                signer,
            ),
            rent,
            space,
            &crate::ID,
        );
    }
    if rent > held {
        system_program::transfer(
            CpiContext::new(
                system.key(),
                Transfer {
                    from: payer.to_account_info(),
                    to: inbox_account.clone(),
                },
            ),
            rent.saturating_sub(held),
        )?;
    }
    system_program::allocate(
        CpiContext::new_with_signer(
            system.key(),
            Allocate {
                account_to_allocate: inbox_account.clone(),
            },
            signer,
        ),
        space,
    )?;
    system_program::assign(
        CpiContext::new_with_signer(
            system.key(),
            Assign {
                account_to_assign: inbox_account.clone(),
            },
            signer,
        ),
        &crate::ID,
    )
}

/// The accounts of a call only the inbox admin makes that writes the inbox alone.
#[derive(Accounts)]
pub struct AdministerInbox<'info> {
    pub admin: Signer<'info>,
    /// CHECK: Checked as the inbox by its loader.
    #[account(mut)]
    pub inbox: UncheckedAccount<'info>,
}

/// Opens or closes the inbox to new deposits and sets the smallest one, at least 1. Never
/// touches a record or a counter: a closed inbox still acknowledges, sweeps and refunds.
pub fn configure_inbox(ctx: Context<AdministerInbox>, open: bool, min_deposit: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    let (configured, ()) = admin_change(accounts, |inbox| inbox.configure(open, min_deposit))?;
    commit(&accounts.inbox, &configured)
}

/// Gives the records after the last acknowledgment, up to `to_seq`, the dispositions the
/// cursor wrote for them, two bits each, packed low bits first. The program checks the
/// range, the shape and that each record is pending, not that the dispositions are the
/// cursor's: an acknowledgment is the admin's statement (03 4.4).
pub fn ack_inbox(ctx: Context<AdministerInbox>, to_seq: u64, dispositions: Vec<u8>) -> Result<()> {
    let accounts = &ctx.accounts;
    let (acknowledged, _) =
        admin_change(accounts, |inbox| inbox.acknowledge(to_seq, &dispositions))?;
    commit(&accounts.inbox, &acknowledged)
}

fn admin_change<R>(
    accounts: &AdministerInbox<'_>,
    change: impl FnOnce(&mut Inbox<'_>) -> core::result::Result<R, InboxRefusal>,
) -> Result<(Vec<u8>, R)> {
    let data = inbox_data(&accounts.inbox)?;
    require_admin(&data, accounts.admin.key)?;
    changed(&data, change)
}

/// The inbox's bytes after `change`, made on a copy, so that a call refused after the
/// change, or by it, leaves the inbox as it was even where nothing rolls it back.
fn changed<R>(
    data: &[u8],
    change: impl FnOnce(&mut Inbox<'_>) -> core::result::Result<R, InboxRefusal>,
) -> Result<(Vec<u8>, R)> {
    let mut copy = data.to_vec();
    let result = change(&mut Inbox::open(&mut copy).map_err(inbox)?).map_err(inbox)?;
    Ok((copy, result))
}

/// Writes the inbox's changed bytes back, the last step of a call.
fn commit(account: &AccountInfo, bytes: &[u8]) -> Result<()> {
    let mut data = inbox_data_mut(account)?;
    require!(data.len() == bytes.len(), OrderbookError::InboxWrongAccount);
    data.copy_from_slice(bytes);
    Ok(())
}

#[derive(Accounts)]
pub struct BaseDeposit<'info> {
    pub depositor: Signer<'info>,
    /// CHECK: Checked as the inbox by its loader. Written: the new record.
    #[account(mut)]
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Must be the deposit authority's associated token account of the inbox's mint.
    #[account(mut)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Must be the depositor's associated token account of the inbox's mint.
    #[account(mut)]
    pub from: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// Pays `amount` of the inbox's mint from the depositor's associated token account into
/// the vault and records it for the depositor's own seat. Refused, in this order, while
/// the inbox is closed, below its minimum, with every slot unresolved, and when an account
/// is not the one the inbox names. A deposit to a depositor with no view is refunded.
pub fn base_deposit(ctx: Context<BaseDeposit>, amount: u64) -> Result<()> {
    let time = Clock::get()?.unix_timestamp;
    record_deposit(ctx.accounts, amount, time)
}

/// `base_deposit` at base-chain time `time`. The record is made on a copy of the inbox,
/// which refuses a closed inbox, a small amount and a full ring first; then the accounts
/// are checked, the tokens move, and only then is the copy written back.
pub(crate) fn record_deposit(accounts: &BaseDeposit<'_>, amount: u64, time: i64) -> Result<()> {
    let depositor = accounts.depositor.key.to_bytes();
    let (recorded, _) = changed(&inbox_data(&accounts.inbox)?, |inbox| {
        inbox.deposit(depositor, amount, time)
    })?;
    let mint = key_at(&recorded, MINT_AT)?;
    let (authority, _) = deposit_authority();
    require_vault(&accounts.vault, &authority, &mint)?;
    require_own_holding(&accounts.from, accounts.depositor.key, &mint, amount)?;
    require_token(&accounts.token_program)?;
    transfer_in(&accounts.from, &accounts.vault, &accounts.depositor, amount)?;
    commit(&accounts.inbox, &recorded)
}

/// The accounts of a call that pays out of the vault.
#[derive(Accounts)]
pub struct PayFromVault<'info> {
    /// CHECK: Checked as the inbox by its loader.
    #[account(mut)]
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Must be the deposit authority's associated token account of the inbox's mint.
    #[account(mut)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The program address that owns the vault and signs its transfers; it never holds data.
    #[account(seeds = [DEPOSIT_AUTHORITY_SEED], bump)]
    pub deposit_authority: UncheckedAccount<'info>,
    /// CHECK: A token account of the mint whose owner is the depositor, with no delegate.
    #[account(mut)]
    pub destination: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// The accounts of `sweep_inbox`: the inbox admin, then those of a payout, with a token
/// account of the sweep owner as the destination.
#[derive(Accounts)]
pub struct SweepInbox<'info> {
    pub admin: Signer<'info>,
    /// CHECK: Checked as the inbox by its loader.
    #[account(mut)]
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Must be the deposit authority's associated token account of the inbox's mint.
    #[account(mut)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The program address that owns the vault and signs its transfers; it never holds data.
    #[account(seeds = [DEPOSIT_AUTHORITY_SEED], bump)]
    pub deposit_authority: UncheckedAccount<'info>,
    /// CHECK: A token account of the mint whose owner is the inbox's sweep owner, with no delegate.
    #[account(mut)]
    pub destination: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// Pays the vault's tokens of the records bound for credit after the last sweep, up to
/// `upto_seq`, to a token account of the inbox's sweep owner, which nobody can change.
/// Records refundable or refunded add nothing: their tokens stay for the refund.
pub fn sweep_inbox(ctx: Context<SweepInbox>, upto_seq: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    let (swept, amount) = {
        let data = inbox_data(&accounts.inbox)?;
        require_admin(&data, accounts.admin.key)?;
        changed(&data, |inbox| inbox.sweep(upto_seq))?
    };
    require_payee(
        &accounts.destination,
        &key_at(&swept, SWEEP_OWNER_AT)?,
        &key_at(&swept, MINT_AT)?,
    )?;
    let payout = Payout {
        vault: &accounts.vault,
        authority: &accounts.deposit_authority,
        destination: &accounts.destination,
        token_program: &accounts.token_program,
    };
    payout.pay(
        &key_at(&swept, MINT_AT)?,
        ctx.bumps.deposit_authority,
        amount,
    )?;
    commit(&accounts.inbox, &swept)
}

/// Refunds refundable record `seq`, once, to a token account of the mint whose owner is
/// its depositor and that has no delegate. Anyone may send it: the record names the payee
/// and the amount, and only the depositor can move what it pays.
pub fn refund_deposit(ctx: Context<PayFromVault>, seq: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    let (refunded, record) = changed(&inbox_data(&accounts.inbox)?, |inbox| inbox.refund(seq))?;
    let mint = key_at(&refunded, MINT_AT)?;
    let depositor = Pubkey::new_from_array(record.depositor);
    require_payee(&accounts.destination, &depositor, &mint)?;
    let payout = Payout {
        vault: &accounts.vault,
        authority: &accounts.deposit_authority,
        destination: &accounts.destination,
        token_program: &accounts.token_program,
    };
    payout.pay(&mint, ctx.bumps.deposit_authority, record.amount)?;
    commit(&accounts.inbox, &refunded)
}

struct Payout<'a, 'info> {
    vault: &'a AccountInfo<'info>,
    authority: &'a AccountInfo<'info>,
    destination: &'a AccountInfo<'info>,
    token_program: &'a AccountInfo<'info>,
}

impl Payout<'_, '_> {
    fn pay(&self, mint: &Pubkey, bump: u8, amount: u64) -> Result<()> {
        require_vault(self.vault, self.authority.key, mint)?;
        require_token(self.token_program)?;
        if amount == 0 {
            return Ok(());
        }
        transfer_signed(
            self.vault,
            self.destination,
            self.authority,
            &[DEPOSIT_AUTHORITY_SEED, &[bump]],
            amount,
        )
    }
}

/// The accounts of `inbox_credit_v4`. The remaining accounts are the views, 1 to 8, one
/// for each record the call decides, in order: a record bound for credit names the view
/// at `["view", depositor]`, whether or not one exists there, writable; a refundable one
/// names any account, which is not read.
#[derive(Accounts)]
pub struct InboxCreditV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: what custody owes and its inflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the records it decided.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The Solana inbox as the rollup reads it, checked as the inbox by its loader.
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// Anyone decides the next final records the base chain has marked, as many as views are
/// named, each once. A record bound for credit is credited to its depositor's seat: a
/// seated view is credited, and a view with no seat takes one when the record is at least
/// the exchange's seat minimum and a seat is free. One whose depositor has no usable
/// view, or that would pass the custody cap, or that finds no seat, waits there, and the
/// call ends without error; a refundable record is passed. Behind gate bit 8 and refused
/// while the exchange is paused. With `PROFIT_WAIT` set a credit is a deposit: the sidecar,
/// writable, comes before the views and each credited seat's principal rises
/// (`PrincipalUnnamed` without it).
pub fn inbox_credit_v4(ctx: Context<InboxCreditV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "inbox_credit_v4")?;
    let root = *load::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.require_open(INBOX_CREDIT)?;
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let (sidecar, views) = principal_sidecar(&root, ctx.remaining_accounts)?;
    let now = Clock::get()?.unix_timestamp;
    credit_records(accounts, sidecar, views, now)
}

/// `inbox_credit_v4` at rollup time `now`, once its gate has passed, raising each credited
/// seat's principal in `sidecar` when one is named. Every record is decided before a seat
/// is touched, so a refusal changes nothing.
pub(crate) fn credit_records(
    accounts: &InboxCreditV4<'_>,
    sidecar: Option<&AccountInfo<'_>>,
    views: &[AccountInfo<'_>],
    now: i64,
) -> Result<()> {
    let mut cursor = read_cursor(&accounts.cursor)?;
    require!(cursor.mode() == 1, OrderbookError::InboxModeInvalid);
    let exchange = &accounts.exchange;
    let mint = exchange.token(exchange.collateral_token)?.mint;
    let inbox_bytes = inbox_data(&accounts.inbox)?;
    require_keys_eq!(
        key_at(&inbox_bytes, MINT_AT)?,
        mint,
        OrderbookError::InboxWrongAccount
    );
    let inbox_view = InboxView::new(&inbox_bytes).map_err(inbox)?;
    let mut meter = load_mut::<Meter>(&accounts.meter, Scope::Global)?;
    let mut ledger = load_next_ledger_mut(exchange, &accounts.ledger)?;
    let context = CreditContext {
        now,
        booked: meter.booked,
        cap: meter.cap,
        min_seat_deposit: exchange.min_seat_deposit,
    };
    let batch = cursor
        .credit(&inbox_view, context, views.len(), |record, prior| {
            let view = views.get(prior.len()).ok_or(InboxRefusal::CallSize)?;
            seat_lookup(view, record, prior, &ledger.header, &ledger.seats)
        })
        .map_err(inbox)?;
    let mut credited = Vec::new();
    for (step, view) in batch.steps().iter().zip(views) {
        if let Decision::Credit { .. } = step.decision {
            let mut view = load_view_mut(view)?;
            credit_view(
                exchange.min_seat_deposit,
                &mut view,
                &mut ledger.engine(),
                Asset::Collateral,
                step.amount,
            )?;
            meter.book_inflow(step.amount).map_err(engine)?;
            add_credit(&mut credited, view.seat, step.amount)?;
        }
    }
    if let Some(sidecar) = sidecar {
        raise_principals(sidecar, &ledger.seats, &credited)?;
    }
    if let Some(reason) = batch.stalled {
        msg!("record {} waits: {:?}", cursor.next_seq(), reason);
    }
    write_cursor(&accounts.cursor, &cursor)
}

/// The accounts of `inbox_skip_v4`: the exchange admin, the accounts `inbox_claim_v4`
/// names, in its order: the view at `["view", depositor]` of the cursor's next record,
/// whether or not one exists there, the depositor's claim, created here when it does not
/// exist, and what the rollup creates an account with.
#[derive(Accounts)]
pub struct InboxSkipV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: what custody owes and its inflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the record it passes.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The Solana inbox as the rollup reads it, checked as the inbox by its loader.
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked against the depositor's view address when the next record is read.
    pub view: UncheckedAccount<'info>,
    /// CHECK: Checked against the depositor's claim address when the next record is read;
    /// created here inside the rollup, or checked by the loader.
    #[account(mut)]
    pub claim: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The exchange admin's way past what no credit call can pass, with the cursor closed
/// (mode 0, else `InboxModeInvalid`). A cursor behind the ring window moves to its start.
/// Otherwise the next record, bound for credit and final, that cannot be credited now
/// for a reason of its depositor's leaves the queue for the depositor's claim as
/// `inbox_claim_v4` takes one: booked in the meter, never forfeit, so the depositor
/// credits it to a seat or takes it back later; one the custody cap stops, and anything
/// else, is `InboxNotStuck`. Behind no gate bit and run while paused.
pub fn inbox_skip_v4(ctx: Context<InboxSkipV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "inbox_skip_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let now = Clock::get()?.unix_timestamp;
    skip_record(accounts, now)
}

/// `inbox_skip_v4` at rollup time `now`, once its gate has passed. Every refusal comes
/// before a write: the record is decided and the claim's address checked first.
pub(crate) fn skip_record(accounts: &InboxSkipV4<'_>, now: i64) -> Result<()> {
    let (cursor, skipped) = skipped_record(accounts, now)?;
    let Some(record) = skipped else {
        msg!("cursor moved to {}", cursor.next_seq());
        return write_cursor(&accounts.cursor, &cursor);
    };
    let claim = ClaimTarget {
        exchange: &accounts.exchange,
        meter: &accounts.meter,
        claim: &accounts.claim,
        rent_vault: &accounts.rent_vault,
    };
    let bump = claim.address_of(&record)?;
    claim.book(&record)?;
    write_cursor(&accounts.cursor, &cursor)?;
    claim.add(&record, bump)?;
    msg!(
        "skipped to the claim of {}: {}",
        Pubkey::new_from_array(record.depositor),
        record.amount
    );
    Ok(())
}

/// The cursor once the skip has decided, with the record it took off the queue, if any;
/// nothing is written.
fn skipped_record(accounts: &InboxSkipV4<'_>, now: i64) -> Result<(Cursor, Option<InboxRecord>)> {
    let mut cursor = read_cursor(&accounts.cursor)?;
    let exchange = &accounts.exchange;
    let mint = exchange.token(exchange.collateral_token)?.mint;
    let inbox_bytes = inbox_data(&accounts.inbox)?;
    require_keys_eq!(
        key_at(&inbox_bytes, MINT_AT)?,
        mint,
        OrderbookError::InboxWrongAccount
    );
    let inbox_view = InboxView::new(&inbox_bytes).map_err(inbox)?;
    let meter = load::<Meter>(&accounts.meter, Scope::Global)?;
    let ledger = load_next_ledger(exchange, &accounts.ledger)?;
    let context = CreditContext {
        now,
        booked: meter.booked,
        cap: meter.cap,
        min_seat_deposit: exchange.min_seat_deposit,
    };
    let skipped = cursor
        .skip(&inbox_view, context, |record| {
            seat_lookup(&accounts.view, record, &[], &ledger.header, &ledger.seats)
        })
        .map_err(inbox)?;
    Ok((cursor, skipped))
}

/// Where a record that leaves the queue goes: its depositor's claim, created paid by the
/// exchange when it does not exist, and the meter that books it as a credit.
struct ClaimTarget<'a, 'info> {
    exchange: &'a Account<'info, Exchange>,
    meter: &'a AccountInfo<'info>,
    claim: &'a AccountInfo<'info>,
    rent_vault: &'a AccountInfo<'info>,
}

impl ClaimTarget<'_, '_> {
    /// The bump of `record`'s depositor's claim, once the claim named is at its address.
    fn address_of(&self, record: &InboxRecord) -> Result<u8> {
        let depositor = Pubkey::new_from_array(record.depositor);
        let (address, bump) =
            Pubkey::find_program_address(&[DEPOSIT_CLAIM_SEED, depositor.as_ref()], &crate::ID);
        require_keys_eq!(*self.claim.key, address, OrderbookError::WrongDerivation);
        Ok(bump)
    }

    fn book(&self, record: &InboxRecord) -> Result<()> {
        load_mut::<Meter>(self.meter, Scope::Global)?
            .book_inflow(record.amount)
            .map_err(engine)
    }

    /// Adds `record`'s amount to the claim, creating it first when it does not exist.
    fn add(&self, record: &InboxRecord, bump: u8) -> Result<()> {
        let depositor = Pubkey::new_from_array(record.depositor);
        if self.claim.data_is_empty() {
            create_account::<DepositClaimData>(
                self.exchange,
                self.claim,
                self.rent_vault,
                Scope::Owner(&depositor),
                bump,
            )?;
            finalize::<DepositClaimData>(self.claim, Scope::Owner(&depositor), |claim| {
                claim.depositor = record.depositor;
                Ok(())
            })?;
        }
        let mut claim = load_mut::<DepositClaimData>(self.claim, Scope::Owner(&depositor))?;
        claim.amount = claim
            .amount
            .checked_add(record.amount)
            .ok_or(OrderbookError::MathOverflow)?;
        claim.records = claim.records.wrapping_add(1);
        Ok(())
    }
}

/// The accounts of `inbox_claim_v4`: the accounts a credit reads, the view at
/// `["view", depositor]` of the cursor's next record, whether or not one exists there, the
/// depositor's claim at `["deposit-claim", depositor]`, created here when it does not
/// exist, and what the rollup creates an account with.
#[derive(Accounts)]
pub struct InboxClaimV4<'info> {
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: what custody owes and its inflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the record it passes.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The Solana inbox as the rollup reads it, checked as the inbox by its loader.
    pub inbox: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked against the depositor's view address when the next record is read.
    pub view: UncheckedAccount<'info>,
    /// CHECK: Checked against the depositor's claim address when the next record is read;
    /// created here inside the rollup, or checked by the loader.
    #[account(mut)]
    pub claim: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Anyone takes the cursor's next record off the queue when it is bound for credit, final,
/// and waits on its depositor or on a seat: its depositor has no usable view, it is below
/// the seat minimum for a depositor with no seat, or no seat is free (`Cursor::claim`).
/// Its amount is added to the depositor's claim, created paid by the exchange when it does
/// not exist, and booked in the meter as a credit is, so the records behind it are
/// credited and the depositor credits or takes back its claim later. A record the cap
/// stops, one that can be credited, and anything else is `InboxNotStuck`. Behind gate
/// bit 8 and refused while the exchange is paused, as a credit is.
pub fn inbox_claim_v4(ctx: Context<InboxClaimV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "inbox_claim_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(INBOX_CREDIT)?;
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let now = Clock::get()?.unix_timestamp;
    claim_into(accounts, now)
}

/// `inbox_claim_v4` at rollup time `now`, once its gate has passed. Every refusal comes
/// before a write: the record is decided and the claim's address checked first.
pub(crate) fn claim_into(accounts: &InboxClaimV4<'_>, now: i64) -> Result<()> {
    let (cursor, record, reason) = claim_record(accounts, now)?;
    let claim = ClaimTarget {
        exchange: &accounts.exchange,
        meter: &accounts.meter,
        claim: &accounts.claim,
        rent_vault: &accounts.rent_vault,
    };
    let bump = claim.address_of(&record)?;
    claim.book(&record)?;
    write_cursor(&accounts.cursor, &cursor)?;
    claim.add(&record, bump)?;
    msg!(
        "claimed for {}: {} ({:?})",
        Pubkey::new_from_array(record.depositor),
        record.amount,
        reason
    );
    Ok(())
}

/// The cursor once the next record has left the queue for its depositor's claim, with the
/// record and why it waited; nothing is written.
fn claim_record(
    accounts: &InboxClaimV4<'_>,
    now: i64,
) -> Result<(Cursor, InboxRecord, ParkReason)> {
    let mut cursor = read_cursor(&accounts.cursor)?;
    let exchange = &accounts.exchange;
    let mint = exchange.token(exchange.collateral_token)?.mint;
    let inbox_bytes = inbox_data(&accounts.inbox)?;
    require_keys_eq!(
        key_at(&inbox_bytes, MINT_AT)?,
        mint,
        OrderbookError::InboxWrongAccount
    );
    let inbox_view = InboxView::new(&inbox_bytes).map_err(inbox)?;
    let meter = load::<Meter>(&accounts.meter, Scope::Global)?;
    let ledger = load_next_ledger(exchange, &accounts.ledger)?;
    let context = CreditContext {
        now,
        booked: meter.booked,
        cap: meter.cap,
        min_seat_deposit: exchange.min_seat_deposit,
    };
    let (record, reason) = cursor
        .claim(&inbox_view, context, |record| {
            seat_lookup(&accounts.view, record, &[], &ledger.header, &ledger.seats)
        })
        .map_err(inbox)?;
    Ok((cursor, record, reason))
}

/// What a credit finds for `record` at `view`. A view not at the depositor's address fails
/// the call (`InboxViewMismatch`): the caller cannot make a good deposit look like one
/// with no view. A depositor credited earlier in the call is seated. An account there that
/// is not a ready view of the depositor is unusable, and the record waits.
fn seat_lookup(
    view: &AccountInfo,
    record: &InboxRecord,
    prior: &[CreditStep],
    header: &LedgerHeader,
    seats: &[Seat],
) -> core::result::Result<SeatLookup, InboxRefusal> {
    let depositor = Pubkey::new_from_array(record.depositor);
    let (address, _) = Pubkey::find_program_address(&[VIEW_SEED, depositor.as_ref()], &crate::ID);
    if *view.key != address {
        return Err(InboxRefusal::ViewMismatch);
    }
    let credited = |step: &&CreditStep| matches!(step.decision, Decision::Credit { .. });
    if prior
        .iter()
        .filter(credited)
        .any(|step| step.depositor == record.depositor)
    {
        return Ok(SeatLookup::Seated);
    }
    let Ok(stored) = load::<ViewData>(view, Scope::Owner(&depositor)) else {
        return Ok(SeatLookup::Unusable);
    };
    if stored.owner != record.depositor {
        return Ok(SeatLookup::Unusable);
    }
    if is_seated(&stored, seats) {
        return Ok(SeatLookup::Seated);
    }
    let taken = prior
        .iter()
        .filter(|step| matches!(step.decision, Decision::Credit { takes_seat: true }))
        .count();
    Ok(SeatLookup::Unseated {
        seat_free: free_after(header, seats, taken),
    })
}

/// Whether the free list holds a seat after the `taken` it gives first, so a take later
/// in the same call cannot run out. Walks at most `taken` links.
fn free_after(header: &LedgerHeader, seats: &[Seat], taken: usize) -> bool {
    let mut head = header.free_head;
    for _ in 0..taken {
        let next = head
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| seats.get(at))
            .map(|seat| u32::from(seat.next_free));
        match next {
            Some(next) => head = next,
            None => return false,
        }
    }
    head != 0
}

pub(crate) fn read_cursor(account: &AccountInfo) -> Result<Cursor> {
    let data = ready_data(
        account,
        Scope::Global,
        CursorData::TAG,
        CursorData::SEED,
        CursorData::LEN,
    )?;
    Cursor::read(&data).map_err(inbox)
}

fn write_cursor(account: &AccountInfo, cursor: &Cursor) -> Result<()> {
    let mut data = ready_data_mut(
        account,
        Scope::Global,
        CursorData::TAG,
        CursorData::SEED,
        CursorData::LEN,
    )?;
    cursor.write(&mut data).map_err(inbox)
}

#[derive(Accounts)]
pub struct AcknowledgeSweepV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the swept credit it records.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody, checked against the exchange's record of it.
    pub custody: UncheckedAccount<'info>,
}

/// Records that the inbox's swept total, `swept_total`, has reached custody. The one
/// remaining account is the inbox, as the rollup reads it, which mode 1 needs and whose
/// swept total must equal it; mode 0 takes the admin's word, guarded by custody covering
/// what is booked. Equal to the recorded total is a successful no-op.
pub fn acknowledge_sweep_v4(ctx: Context<AcknowledgeSweepV4>, swept_total: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "acknowledge_sweep_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let booked = load::<Meter>(&accounts.meter, Scope::Global)?.booked;
    let exchange = &accounts.exchange;
    let token = exchange.token(exchange.collateral_token)?;
    let custody = checked_custody(token, &token.custody_authority()?, &accounts.custody)?.amount;
    let inbox_swept = match ctx.remaining_accounts {
        [] => None,
        [inbox_account] => {
            let data = inbox_data(inbox_account)?;
            require_keys_eq!(
                key_at(&data, MINT_AT)?,
                token.mint,
                OrderbookError::InboxWrongAccount
            );
            Some(InboxView::new(&data).map_err(inbox)?.swept_total())
        }
        _ => return Err(OrderbookError::MalformedRemainingAccounts.into()),
    };
    let mut cursor = read_cursor(&accounts.cursor)?;
    cursor
        .acknowledge_sweep(swept_total, inbox_swept, custody, booked)
        .map_err(inbox)?;
    write_cursor(&accounts.cursor, &cursor)
}

#[derive(Accounts)]
pub struct SetInboxModeV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: its mode.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// Sets the cursor's mode: 0 closed, 1 the rollup reads the inbox. Behind no gate bit, so
/// the admin can always close the route; the cursor alone decides each record, so closing
/// and reopening repeats and loses none.
pub fn set_inbox_mode_v4(ctx: Context<SetInboxModeV4>, mode: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_inbox_mode_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let mut cursor = read_cursor(&accounts.cursor)?;
    cursor.set_mode(mode).map_err(inbox)?;
    write_cursor(&accounts.cursor, &cursor)
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
pub struct DevCursorV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The test seam that stands in for the migration, which creates the inbox cursor. Admin
/// only, on the next layout: creates the cursor closed, deciding from record 1, paid by
/// the exchange. A cursor that exists is `AccountExists`.
#[cfg(feature = "test-oracle")]
pub fn dev_cursor_v4(ctx: Context<DevCursorV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_cursor_v4")?;
    create_account::<CursorData>(
        &accounts.exchange,
        &accounts.cursor,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.cursor,
    )?;
    finalize_whole::<CursorData>(&accounts.cursor, Scope::Global, |bytes| {
        Cursor::new().write(bytes).map_err(inbox)
    })
}

/// The cursor that starts reading `account` (`Cursor::starting_at`), when it holds the
/// inbox of `mint`; where a new inbox starts when it holds no account. Anything else there
/// is `InboxWrongAccount`.
pub(crate) fn cursor_at_inbox(account: &AccountInfo, mint: &Pubkey) -> Result<Cursor> {
    if account.data_is_empty() {
        return Ok(Cursor::new());
    }
    let data = inbox_data(account)?;
    require_keys_eq!(
        key_at(&data, MINT_AT)?,
        *mint,
        OrderbookError::InboxWrongAccount
    );
    Cursor::starting_at(&InboxView::new(&data).map_err(inbox)?).map_err(inbox)
}
