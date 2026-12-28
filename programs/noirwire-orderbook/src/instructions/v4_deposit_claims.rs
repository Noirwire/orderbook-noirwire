//! Deposit claims (docs/next-layout/03-deposits.md, 5.8): a record bound for credit that
//! waits on its depositor or on a seat leaves the inbox queue for its depositor's claim,
//! booked in the custody meter, so it never holds up the records behind it. The
//! depositor then credits the claim to a seat, or takes it back to a token account it
//! owns, and the emptied claim is closed, its rent back to the exchange that paid it.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::Asset;

use crate::custody::{checked_payee, custody_leg, transfer_out};
use crate::ephemeral;
use crate::errors::OrderbookError;
use crate::instructions::trader::credit_view;
use crate::instructions::v4_inbox::CURSOR_SEED;
use crate::instructions::v4_loss::after_deposit;
use crate::instructions::v4_reconcile::{book_outflow, coverage, METER_SEED};
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_next_ledger_mut, load_view_mut, Scope};
use crate::state::{Exchange, RollupAccount, EXCHANGE_SEED, LEDGER_SEED, VIEW_SEED};
use crate::v4::{Root4Data, INBOX_CREDIT, ROOT4_SEED};

pub const DEPOSIT_CLAIM_SEED: &[u8] = b"deposit-claim";

/// What custody owes one depositor from inbox records that could not be credited to a
/// seat, at `["deposit-claim", depositor]`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct DepositClaimData {
    pub depositor: [u8; 32],
    pub amount: u64,
    /// The inbox records the claim has taken, wrapping.
    pub records: u64,
}

impl RollupAccount for DepositClaimData {
    const TAG: [u8; 8] = *b"nwdclaim";
    const SEED: &'static [u8] = DEPOSIT_CLAIM_SEED;
}

const _: () = assert!(DepositClaimData::LEN == 64);

/// The accounts of `credit_claim_v4`: the depositor, its view and its claim, and the rent
/// vault and magic program that close the claim.
#[derive(Accounts)]
pub struct CreditClaimV4<'info> {
    pub owner: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: emptied and closed.
    #[account(mut, seeds = [DEPOSIT_CLAIM_SEED, owner.key().as_ref()], bump)]
    pub claim: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The depositor credits its whole claim to its seat, taking one first when its view has
/// none, as a credit from the inbox does (`SeatDepositTooSmall` below the seat minimum,
/// `SeatTableFull` with no seat free). The meter booked the claim when the record left the
/// queue, so it is not booked again. `DepositClaimEmpty` for a claim that holds nothing.
/// Behind gate bit 8 and refused while the exchange is paused, as a credit is. Once the
/// pool is on the credit is a deposit: it names the sidecar writable as its first
/// remaining account and raises the seat's principal (`PrincipalUnnamed` otherwise). The
/// emptied claim is closed, its rent back to the exchange; a later record that waits
/// opens it again.
pub fn credit_claim_v4(ctx: Context<CreditClaimV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "credit_claim_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(INBOX_CREDIT)?;
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let owner = accounts.owner.key();
    let amount = {
        let mut claim = load_mut::<DepositClaimData>(&accounts.claim, Scope::Owner(&owner))?;
        let amount = claim.amount;
        require!(amount > 0, OrderbookError::DepositClaimEmpty);
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut view = load_view_mut(&accounts.view)?;
        credit_view(
            accounts.exchange.min_seat_deposit,
            &mut view,
            &mut ledger.engine(),
            Asset::Collateral,
            amount,
        )?;
        claim.amount = 0;
        amount
    };
    after_deposit(
        &accounts.root4,
        &accounts.exchange,
        &accounts.ledger,
        &accounts.view,
        ctx.remaining_accounts,
        amount,
    )?;
    ephemeral::close(&accounts.exchange, &accounts.claim, &accounts.rent_vault)
}

/// The accounts of `refund_claim_v4`: the depositor, its claim, the collateral custody, a
/// token account of the depositor to pay, the meter and cursor a payout reads, and the
/// rent vault and magic program that close the claim.
#[derive(Accounts)]
pub struct RefundClaimV4<'info> {
    pub owner: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: emptied and closed.
    #[account(mut, seeds = [DEPOSIT_CLAIM_SEED, owner.key().as_ref()], bump)]
    pub claim: UncheckedAccount<'info>,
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
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The depositor takes its whole claim back out of collateral custody to `to`, a token
/// account of the collateral mint it holds with no delegate, booked out of the meter as a
/// withdrawal is (`CustodyShort` while custody and the unswept inbox credit hold less than
/// the meter books). `DepositClaimEmpty` for a claim that holds nothing. Behind no gate
/// bit and not refused while paused, so a claim can always go back to its depositor. The
/// emptied claim is closed, its rent back to the exchange.
pub fn refund_claim_v4(ctx: Context<RefundClaimV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "refund_claim_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let owner = accounts.owner.key();
    let amount = load::<DepositClaimData>(&accounts.claim, Scope::Owner(&owner))?.amount;
    require!(amount > 0, OrderbookError::DepositClaimEmpty);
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
    load_mut::<DepositClaimData>(&accounts.claim, Scope::Owner(&owner))?.amount = 0;
    ephemeral::close(exchange, &accounts.claim, &accounts.rent_vault)
}
