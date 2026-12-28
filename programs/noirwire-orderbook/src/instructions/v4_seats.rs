//! The next layout's seat calls: a new trader opens a view, deposits, replaces its order
//! keys, reads its seat into its view, moves collateral between its balances and closes.
//! Each runs the current layout's rules through the same functions. Opening, depositing
//! and moving between balances admit money or risk, so they need the core switch and stop
//! while the exchange is paused; replacing keys, reading the seat and closing read
//! neither, so a trader can always get out
//! (docs/next-layout/06-cutover-gates-and-instruction-index.md, 3.2).

use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};

use noirwire_orderbook_engine::{
    close_seat, close_seat_pooled, release_empty_seats_listing, LedgerMut, Trader,
};

use crate::ephemeral::PermissionAccounts;
use crate::errors::{engine, OrderbookError};
use crate::instructions::trader::{
    check_open_proof, close_own_trader, deposit_core, open_trader_core, replace_own_keys,
    replace_signed_keys, AssetKind, Closing, DepositAccounts, OwnView, OwnViewSigned, SignedKeys,
};
use crate::instructions::trading::{key_call_of, result, snapshot_view, TransferInput};
use crate::instructions::v4_exits::{cancel_pool_accounts, transfer_next, CancelV4};
use crate::instructions::v4_reconcile::{book_inflow, METER_SEED};
use crate::instructions::v4_vault::VAULT_SEED;
use crate::layout::require_gate;
use crate::loader::{load, load_next_ledger_mut, Scope};
use crate::pool::{named_pool, ready_sidecar, sidecar_rows_mut, PoolAccounts, SIDECAR_SEED};
use crate::state::{
    Exchange, EXCHANGE_SEED, LEDGER_SEED, ORDER_KEYS, PERMISSION_SEED, RELEASE_SEATS_PER_CALL,
    RESULT_SYNC, VIEW_SEED,
};
use crate::v4::{record_signed_open, require_signed_open_spent, Root4Data, ROOT4_SEED};
use crate::view::push_result;

/// Refuses with `FeatureGateClosed` while the core switch is off, then with
/// `ExchangePaused` while the exchange is paused: the order every call that admits money
/// or risk on the next layout refuses in.
fn require_admission(exchange: &Exchange, root4: &AccountInfo) -> Result<()> {
    load::<Root4Data>(root4, Scope::Global)?.require_core()?;
    require!(!exchange.paused, OrderbookError::ExchangePaused);
    Ok(())
}

/// The accounts of `open_trader_v4`: those of `open_trader` with the root record.
#[derive(Accounts)]
pub struct OpenTraderV4<'info> {
    #[account(address = exchange.gate @ OrderbookError::GateMissing)]
    pub gate: Signer<'info>,
    pub owner: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: The owner's view, created here inside the rollup.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: The view's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, view.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub permission: UncheckedAccount<'info>,
    /// CHECK: The permission program, by its fixed address.
    #[account(address = PERMISSION_PROGRAM_ID)]
    pub permission_program: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// `open_trader` on the next layout: creates the owner's view with its owner-only
/// permission and its four order keys, and takes no seat. Counted against the exchange's
/// daily seat limit as on the current layout (`DailySeatLimitReached`).
pub fn open_trader_v4(
    mut ctx: Context<OpenTraderV4>,
    order_keys: [Pubkey; ORDER_KEYS],
) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "open_trader_v4")?;
    require_admission(&accounts.exchange, &accounts.root4)?;
    open_trader_core(
        &mut accounts.exchange,
        &accounts.view,
        &accounts.permission,
        &accounts.permission_program,
        &accounts.vault,
        &accounts.magic_program,
        &accounts.owner.key(),
        ctx.bumps.view,
        order_keys,
    )
}

/// The accounts of `open_trader_signed_v4`: those of `open_trader_signed` with the root
/// record, and the instructions sysvar after it.
#[derive(Accounts)]
pub struct OpenTraderSignedV4<'info> {
    #[account(address = exchange.gate @ OrderbookError::GateMissing)]
    pub gate: Signer<'info>,
    /// CHECK: Bound to the verified Ed25519 public key and view seeds.
    pub owner: UncheckedAccount<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Fixed instructions sysvar address.
    #[account(address = solana_instructions_sysvar::ID)]
    pub instructions: UncheckedAccount<'info>,
    /// CHECK: Created for the verified owner.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: Derived for the view.
    #[account(mut, seeds = [PERMISSION_SEED, view.key().as_ref()], bump, seeds::program = PERMISSION_PROGRAM_ID)]
    pub permission: UncheckedAccount<'info>,
    /// CHECK: Fixed program address.
    #[account(address = PERMISSION_PROGRAM_ID)]
    pub permission_program: UncheckedAccount<'info>,
    /// CHECK: Fixed rollup account.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Fixed program address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// `open_trader_signed` on the next layout: `open_trader_v4` for an owner who does not
/// sign the transaction, on the owner's Ed25519 proof in the instruction before it. The
/// view records the proof's expiry, before which `close_trader_v4` refuses it.
pub fn open_trader_signed_v4(
    mut ctx: Context<OpenTraderSignedV4>,
    order_keys: [Pubkey; ORDER_KEYS],
    expires_at: i64,
) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "open_trader_signed_v4")?;
    require_admission(&accounts.exchange, &accounts.root4)?;
    let owner = accounts.owner.key();
    check_open_proof(
        &accounts.instructions.to_account_info(),
        &owner,
        &order_keys,
        expires_at,
    )?;
    open_trader_core(
        &mut accounts.exchange,
        &accounts.view,
        &accounts.permission,
        &accounts.permission_program,
        &accounts.vault,
        &accounts.magic_program,
        &owner,
        ctx.bumps.view,
        order_keys,
    )?;
    record_signed_open(&accounts.view, &owner, expires_at)
}

/// The accounts of `deposit_v4`: those of `deposit` with the root record.
#[derive(Accounts)]
pub struct DepositV4<'info> {
    pub depositor: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The beneficiary's view. Its owner is read from its data and its address
    /// checked against that owner by the loader. Written when the deposit takes a seat.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the depositor.
    #[account(mut)]
    pub from: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: a collateral inflow.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
}

/// `deposit` on the next layout, by the same route and rules: anyone credits any view's
/// seat from a token account of their own, and a view that holds no seat takes one with
/// a collateral deposit of at least the exchange's seat minimum. A collateral deposit is
/// booked into the custody meter, and one past its cap is `CustodyCapReached`.
pub fn deposit_v4(ctx: Context<DepositV4>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "deposit_v4")?;
    require_admission(&accounts.exchange, &accounts.root4)?;
    deposit_core(
        &DepositAccounts {
            depositor: &accounts.depositor,
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            from: &accounts.from,
            token_program: &accounts.token_program,
        },
        load_next_ledger_mut,
        asset,
        amount,
    )?;
    if matches!(asset, AssetKind::Collateral) {
        crate::instructions::v4_loss::after_deposit(
            &accounts.root4,
            &accounts.exchange,
            &accounts.ledger,
            &accounts.view,
            ctx.remaining_accounts,
            amount,
        )?;
    }
    let (token_index, _) = asset.resolve(&accounts.exchange);
    book_inflow(&accounts.exchange, &accounts.meter, token_index, amount)
}

/// `set_order_keys` on the next layout, with its accounts: replaces all four order keys
/// and moves a seated owner's seat to its next epoch.
pub fn set_order_keys_v4(ctx: Context<OwnView>, order_keys: [Pubkey; ORDER_KEYS]) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_order_keys_v4")?;
    replace_own_keys(accounts, load_next_ledger_mut, &order_keys)
}

/// `set_order_keys_signed` on the next layout, with its accounts: `set_order_keys_v4` on
/// the owner's Ed25519 proof and nonce instead of the owner's signature.
pub fn set_order_keys_signed_v4(
    ctx: Context<OwnViewSigned>,
    order_keys: [Pubkey; ORDER_KEYS],
    nonce: u32,
    expires_at: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_order_keys_signed_v4")?;
    replace_signed_keys(
        ctx.accounts,
        load_next_ledger_mut,
        &SignedKeys {
            order_keys,
            nonce,
            expires_at,
        },
    )
}

/// `sync_view` on the next layout, with the accounts of the cancels: copies the seat and
/// its orders on one market into the view, or repairs a view that holds no seat. The
/// view's trigger status stays clear: the next layout keeps no trigger book. After the
/// risk pages an order names, skipped unread, the remaining accounts, if any, are the
/// sidecar and the pool pages the seat's slots live on: with
/// them, a position the seat keeps in the pool on that market is copied too, as
/// `snapshot_seat` lays it out with the pool; without them the view shows the seat's count of
/// such positions and no position on that market.
pub fn sync_view_v4(
    ctx: Context<CancelV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "sync_view_v4")?;
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let pool_accounts = cancel_pool_accounts(&accounts.root4, ctx.remaining_accounts)?;
    let mut pool = named_pool(pool_accounts, ledger.seats.len(), false)?;
    let overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    snapshot_view(
        &mut view,
        &ledger.seats,
        &owner,
        || accounts.market(market_id),
        overflow.as_ref(),
    )?;
    push_result(&mut view, result(client_order_id, RESULT_SYNC))
}

/// The accounts of `transfer_between_balances_v4`. The remaining accounts are the risk
/// pages that hold the rows of the perp markets, by rising page number, then, once the
/// pool is on, the sidecar, writable, whose row keeps the seat's principal, and the pool
/// pages the seat's slots live on; a seat that holds a position in the pool must name
/// them.
#[derive(Accounts)]
pub struct TransferV4<'info> {
    pub order_key: Signer<'info>,
    /// CHECK: Its owner is read from its data and its address checked against that owner by the loader.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// `transfer_between_balances` on the next layout: moves collateral between the seat's
/// perpetuals collateral and its spot balance of the same mint, the debit valued against
/// every perp market from its risk row as `withdraw_v4` values a withdrawal while bit 9
/// `sessions` is clear: every position needs a fresh mark, whatever the bit. It names no
/// market account.
pub fn transfer_between_balances_v4(
    ctx: Context<TransferV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    transfer: TransferInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "transfer_between_balances_v4")?;
    require_admission(&accounts.exchange, &accounts.root4)?;
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    transfer_next(
        &accounts.exchange,
        &accounts.root4,
        &accounts.ledger,
        &mut view,
        &owner,
        now,
        ctx.remaining_accounts,
        client_order_id,
        transfer,
    )
}

/// The accounts of `close_trader_v4`: those of `close_trader`, then the root record and
/// the sidecar, whose row says whether the seat still lists an exit and holds its
/// principal. The sidecar is used only once the root record has turned the pool on, so
/// before that it need not exist and is named read only, since the rollup refuses a
/// writable account that does not exist; once the pool is on, a close of a seat names it
/// writable, which `close_next_seat` checks.
#[derive(Accounts)]
pub struct CloseTraderV4<'info> {
    pub owner: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: The view's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, view.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub permission: UncheckedAccount<'info>,
    /// CHECK: The permission program, by its fixed address.
    #[account(address = PERMISSION_PROGRAM_ID)]
    pub permission_program: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Used only once the pool is on, and then checked by the loader against its
    /// seeds, tag, size and readiness, and writable by `close_next_seat`.
    #[account(seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
}

/// `close_trader` on the next layout: closes the owner's seat if the view holds one, then
/// the view and its permission, with the rent back to the exchange. A seat that holds a
/// balance, a position or a resting order on any market is refused with `SeatNotEmpty`;
/// that is read from the seat's own bytes, so no market account is named. Once the pool
/// is on, a seat whose inline slots still list an exit is `SeatNotEmpty` too, read from
/// its sidecar row, until the exit is cancelled or reaped, and the seat given back has its
/// principal set to zero. A view opened on its owner's signed message is refused with
/// `SignedOpenStillValid` until that message has expired.
pub fn close_trader_v4(ctx: Context<CloseTraderV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_trader_v4")?;
    require_signed_open_spent(&accounts.view, &accounts.owner.key())?;
    let pool_on = load::<Root4Data>(&accounts.root4, Scope::Global)?.home_pages != 0;
    close_own_trader(
        &Closing {
            owner: accounts.owner.key(),
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            permission: PermissionAccounts {
                permission: &accounts.permission,
                permission_program: &accounts.permission_program,
                vault: &accounts.vault,
                magic_program: &accounts.magic_program,
            },
        },
        load_next_ledger_mut,
        ctx.bumps.view,
        |ledger, trader| close_next_seat(pool_on, &accounts.sidecar, ledger, trader),
    )
}

/// What `close_trader_v4` does to the seat its view holds: before the pool is on, the
/// current close; once it is, `close_seat_pooled` on the sidecar's rows, which must be
/// named writable (`PrincipalUnnamed`), since the seat given back has its principal set
/// to zero (`docs/next-layout/08-loss-bounds.md`, 4.1).
pub(crate) fn close_next_seat(
    pool_on: bool,
    sidecar: &AccountInfo,
    ledger: &mut LedgerMut<'_>,
    trader: Trader<'_>,
) -> Result<()> {
    if !pool_on {
        return close_seat(ledger, trader).map_err(engine);
    }
    require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
    let mut data = ready_sidecar(sidecar, ledger.seats.len())?;
    close_seat_pooled(ledger, trader, sidecar_rows_mut(&mut data)?).map_err(engine)
}

#[derive(Accounts)]
pub struct ReleaseEmptySeatsV4<'info> {
    #[account(mut)]
    pub caller: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Used only once the pool is on, and then checked by the loader against its
    /// seeds, tag, size and readiness.
    #[account(mut, seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
}

/// `release_empty_seats` on the next layout: anyone may give back the seats of
/// `start..start + count` that hold nothing and are not pinned, as the current call does,
/// keeping a seat whose row lists an exit or holds a placeholder, whose row flags name it a
/// house, vault, shared budget or escrow seat, that the root record names its house seat,
/// or that the vault owns. Once the pool is on it reads each seat's row and sets the
/// principal of each seat it gives back to zero, and nothing else; the accounts are the
/// same for every call and it returns nothing, so it tells nobody which seats it released.
pub fn release_empty_seats_v4(
    ctx: Context<ReleaseEmptySeatsV4>,
    start: u32,
    count: u16,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "release_empty_seats_v4")?;
    require!(
        (1..=RELEASE_SEATS_PER_CALL).contains(&count),
        OrderbookError::InvalidSettings
    );
    let (pool_on, house) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (
            root.home_pages != 0,
            root.house().seat_plus_one.checked_sub(1),
        )
    };
    let vault_owner = Pubkey::find_program_address(&[VAULT_SEED], &crate::ID)
        .0
        .to_bytes();
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut sidecar = pool_on
        .then(|| ready_sidecar(&accounts.sidecar, ledger.seats.len()))
        .transpose()?;
    let rows = sidecar
        .as_mut()
        .map(|data| sidecar_rows_mut(data))
        .transpose()?;
    release_empty_seats_listing(&mut ledger.engine(), start, count, rows, |seat, stored| {
        Some(seat) == house || stored.owner == vault_owner
    })
    .map_err(engine)
}
