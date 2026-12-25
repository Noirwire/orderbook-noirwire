use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{
    close_seat, deposit, exit_slots_of, release_empty_seats as engine_release_empty_seats,
    release_if_empty_listing, reset_seat_epoch, take_seat, withdraw_held, Asset, Env, Hold,
    LedgerMut, OverflowStore, Trader, INSURANCE_SEAT, SEAT_SLOTS,
};

use super::trading::now_before;
use crate::custody::{
    associated_token_address, checked_holding, custody_leg, require_within_ceiling, token_account,
    transfer_in, transfer_out,
};
use crate::ephemeral::{self, PermissionAccounts};
use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{finalize, load_ledger_mut, load_mut, load_view_mut, LedgerAccount, Scope};
use crate::market::env;
use crate::owner_auth;
use crate::risk::RiskTable;
use crate::state::{
    Exchange, ViewData, EXCHANGE_SEED, LEDGER_SEED, ORDER_KEYS, PERMISSION_SEED,
    RELEASE_SEATS_PER_CALL, VIEW_SEED,
};
use crate::view::{
    check_order_keys, is_seated, record_seat, refresh_seat, reset_order_keys, seated_index,
    set_order_keys as replace_keys, trader, unseat, use_order_key,
};

/// Which pool of a seat a deposit or a withdrawal moves.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub enum AssetKind {
    Collateral,
    Spot { token: u8 },
}

impl AssetKind {
    /// The token index behind the pool, and the engine's name for the pool.
    pub fn resolve(self, exchange: &Exchange) -> (u8, Asset) {
        match self {
            AssetKind::Collateral => (exchange.collateral_token, Asset::Collateral),
            AssetKind::Spot { token } => (token, Asset::Spot(token)),
        }
    }
}

#[derive(Accounts)]
pub struct OpenTrader<'info> {
    #[account(address = exchange.gate @ OrderbookError::GateMissing)]
    pub gate: Signer<'info>,
    pub owner: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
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

/// Creates the owner's view with its owner-only permission and its four order keys,
/// all at once, so the view is never readable by anyone else and never exists without
/// its keys. RULES 12: it takes no seat; the first deposit does.
pub fn open_trader(mut ctx: Context<OpenTrader>, order_keys: [Pubkey; ORDER_KEYS]) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "open_trader")?;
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

#[derive(Accounts)]
pub struct OpenTraderSigned<'info> {
    #[account(address = exchange.gate @ OrderbookError::GateMissing)]
    pub gate: Signer<'info>,
    /// CHECK: Bound to the verified Ed25519 public key and view seeds.
    pub owner: UncheckedAccount<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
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
    /// CHECK: Fixed instructions sysvar address.
    #[account(address = solana_instructions_sysvar::ID)]
    pub instructions: UncheckedAccount<'info>,
}

pub fn open_trader_signed(
    mut ctx: Context<OpenTraderSigned>,
    order_keys: [Pubkey; ORDER_KEYS],
    expires_at: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "open_trader_signed")?;
    let owner = ctx.accounts.owner.key();
    check_open_proof(
        &ctx.accounts.instructions.to_account_info(),
        &owner,
        &order_keys,
        expires_at,
    )?;
    let accounts = &mut ctx.accounts;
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
    )
}

/// The owner's authority to open a view without signing the transaction: `expires_at` is
/// within its window and the instruction before this one is the owner's Ed25519 signature
/// over the open message for `order_keys`.
pub(crate) fn check_open_proof(
    instructions: &AccountInfo,
    owner: &Pubkey,
    order_keys: &[Pubkey; ORDER_KEYS],
    expires_at: i64,
) -> Result<()> {
    owner_auth::check_expiry(expires_at)?;
    let message = owner_auth::message(true, owner, order_keys, None, expires_at);
    owner_auth::verify(instructions, owner, message.as_bytes())
}

/// What every open does once its owner is known: refused while the exchange is paused,
/// counted against the daily seat limit, then the view is created with its owner-only
/// permission and its order keys.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_trader_core<'info>(
    exchange: &mut Account<'info, Exchange>,
    view_info: &AccountInfo<'info>,
    permission: &AccountInfo<'info>,
    permission_program: &AccountInfo<'info>,
    vault: &AccountInfo<'info>,
    magic_program: &AccountInfo<'info>,
    owner: &Pubkey,
    view_bump: u8,
    order_keys: [Pubkey; ORDER_KEYS],
) -> Result<()> {
    require!(!exchange.paused, OrderbookError::ExchangePaused);
    // Security: the exchange pays for every view, and every seat needs one, so a
    // stolen gate key is held to a daily number of them.
    let now = Clock::get()?.unix_timestamp;
    exchange.count_new_seat(now)?;
    check_order_keys(owner, &order_keys)?;

    ephemeral::create::<ViewData>(exchange, view_info, vault, Scope::Owner(owner), view_bump)?;
    ephemeral::reserve_for_owner::<ViewData>(
        exchange,
        view_info,
        &PermissionAccounts {
            permission,
            permission_program,
            vault,
            magic_program,
        },
        owner,
        view_bump,
    )?;

    finalize::<ViewData>(view_info, Scope::Owner(owner), |view| {
        view.owner = owner.to_bytes();
        replace_keys(view, &order_keys)?;
        unseat(view);
        view.owner_nonce = 0;
        view.used = 0;
        Ok(())
    })
}

#[derive(Accounts)]
pub struct OwnView<'info> {
    pub owner: Signer<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// `reset_keys_on` on the current layout's ledger.
#[cfg(test)]
pub(crate) fn reset_keys(
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &mut ViewData,
    order_keys: &[Pubkey; ORDER_KEYS],
) -> Result<()> {
    reset_keys_on(load_ledger_mut, exchange, ledger, view, order_keys)
}

/// RULES 12: replaces all four order keys of the view, and kills every trigger the seat
/// holds with them. Security: a trigger the owner's leaked key set must not outlive the
/// reset of that key. A trigger record carries the seat's epoch, so moving the seat to
/// its next epoch kills the records of every market at once, and no trigger book is
/// loaded. The keys are checked first, so a refused list changes nothing. A view that
/// holds no seat, or whose seat was released and maybe taken by another owner, rotates
/// only its own keys: its index may name someone else's seat, which is never written.
/// A seated reset also refreshes the view's copy of the seat, which drops the cached
/// trigger status. The layout supplies `load_ledger`, and nothing else differs.
pub(crate) fn reset_keys_on(
    load_ledger: LoadLedger,
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &mut ViewData,
    order_keys: &[Pubkey; ORDER_KEYS],
) -> Result<()> {
    check_order_keys(&Pubkey::new_from_array(view.owner), order_keys)?;
    let mut data = load_ledger(exchange, ledger)?;
    if is_seated(view, &data.seats) {
        reset_seat_epoch(&mut data.engine(), trader(view)).map_err(engine)?;
        let index = view.seat;
        let seat = *data
            .seats
            .get(usize::try_from(index).map_err(|_| OrderbookError::MathOverflow)?)
            .ok_or(OrderbookError::NotSeated)?;
        refresh_seat(view, index, &seat);
    }
    reset_order_keys(view, order_keys)
}

/// Replaces all four order keys. The way back in after a key leaked. Every trigger the
/// seat holds dies with them (`reset_keys`).
pub fn set_order_keys(ctx: Context<OwnView>, order_keys: [Pubkey; ORDER_KEYS]) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_order_keys")?;
    replace_own_keys(accounts, load_ledger_mut, &order_keys)
}

/// What `set_order_keys` and `set_order_keys_v4` do once the gate has passed: the signer
/// must own the view, then `reset_keys` runs on the ledger `load_ledger` loads.
pub(crate) fn replace_own_keys(
    accounts: &OwnView,
    load_ledger: LoadLedger,
    order_keys: &[Pubkey; ORDER_KEYS],
) -> Result<()> {
    let owner = accounts.owner.key();
    let mut view = load_mut::<ViewData>(&accounts.view, Scope::Owner(&owner))?;
    require!(view.owner == owner.to_bytes(), OrderbookError::NotViewOwner);
    reset_keys_on(
        load_ledger,
        &accounts.exchange,
        &accounts.ledger,
        &mut view,
        order_keys,
    )
}

#[derive(Accounts)]
pub struct OwnViewSigned<'info> {
    /// CHECK: Bound to the view and verified proof.
    pub owner: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: Fixed instructions sysvar address.
    #[account(address = solana_instructions_sysvar::ID)]
    pub instructions: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

pub fn set_order_keys_signed(
    ctx: Context<OwnViewSigned>,
    order_keys: [Pubkey; ORDER_KEYS],
    nonce: u32,
    expires_at: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_order_keys_signed")?;
    replace_signed_keys(
        ctx.accounts,
        load_ledger_mut,
        &SignedKeys {
            order_keys,
            nonce,
            expires_at,
        },
    )
}

/// What `set_order_keys_signed` and `set_order_keys_signed_v4` do once the gate has
/// passed: the expiry is accepted, then `reset_keys_signed` runs on the ledger
/// `load_ledger` loads.
pub(crate) fn replace_signed_keys(
    accounts: &OwnViewSigned,
    load_ledger: LoadLedger,
    signed: &SignedKeys,
) -> Result<()> {
    owner_auth::check_expiry(signed.expires_at)?;
    reset_keys_signed_on(
        load_ledger,
        &accounts.exchange,
        &accounts.ledger,
        &accounts.view,
        &accounts.instructions,
        &accounts.owner.key(),
        signed,
    )
}

/// What the owner signed for a key replacement.
pub(crate) struct SignedKeys {
    pub order_keys: [Pubkey; ORDER_KEYS],
    pub nonce: u32,
    pub expires_at: i64,
}

/// `reset_keys_signed_on` on the current layout's ledger.
#[cfg(test)]
pub(crate) fn reset_keys_signed(
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &AccountInfo,
    instructions: &AccountInfo,
    owner: &Pubkey,
    signed: &SignedKeys,
) -> Result<()> {
    reset_keys_signed_on(
        load_ledger_mut,
        exchange,
        ledger,
        view,
        instructions,
        owner,
        signed,
    )
}

/// The part of the signed key replacement that needs no clock: the owner's proof in the
/// instruction before this one, the view's owner and nonce, then `reset_keys_on`. A
/// refusal at any step changes nothing. The layout supplies `load_ledger`, and nothing
/// else differs.
pub(crate) fn reset_keys_signed_on(
    load_ledger: LoadLedger,
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &AccountInfo,
    instructions: &AccountInfo,
    owner: &Pubkey,
    signed: &SignedKeys,
) -> Result<()> {
    let message = owner_auth::message(
        false,
        owner,
        &signed.order_keys,
        Some(signed.nonce),
        signed.expires_at,
    );
    owner_auth::verify(instructions, owner, message.as_bytes())?;
    let mut view = load_mut::<ViewData>(view, Scope::Owner(owner))?;
    require!(view.owner == owner.to_bytes(), OrderbookError::NotViewOwner);
    require!(
        view.owner_nonce == signed.nonce,
        OrderbookError::WrongOwnerNonce
    );
    reset_keys_on(load_ledger, exchange, ledger, &mut view, &signed.order_keys)
}

#[derive(Accounts)]
pub struct CloseTrader<'info> {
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
}

/// Closes the owner's seat if the view holds one, then the view and its permission. The
/// rent goes back to the exchange. Security: a seat that holds anything is refused with
/// `SeatNotEmpty`, so a funded seat is never cut off from its view. A view that holds no
/// seat, or whose seat was released and maybe taken by another owner, touches no seat.
pub fn close_trader(ctx: Context<CloseTrader>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_trader")?;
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
        load_ledger_mut,
        ctx.bumps.view,
        |ledger, trader| close_seat(ledger, trader).map_err(engine),
    )
}

/// The accounts `close_own_trader` works on, whichever layout's call names them.
pub(crate) struct Closing<'a, 'info> {
    pub owner: Pubkey,
    pub exchange: &'a Account<'info, Exchange>,
    pub ledger: &'a AccountInfo<'info>,
    pub view: &'a AccountInfo<'info>,
    pub permission: PermissionAccounts<'a, 'info>,
}

/// What `close_trader` and `close_trader_v4` do once the gate has passed, on the ledger
/// `load_ledger` loads, closing a seat the view holds with `close`. Whether the seat
/// holds anything is read from the seat alone: its balances, its position on every market
/// and its count of resting orders are all in its own bytes, so no market account is
/// needed to refuse a seat with a position.
pub(crate) fn close_own_trader(
    accounts: &Closing,
    load_ledger: LoadLedger,
    view_bump: u8,
    close: impl FnOnce(&mut LedgerMut<'_>, Trader<'_>) -> Result<()>,
) -> Result<()> {
    let owner = accounts.owner;
    {
        let view = load_mut::<ViewData>(accounts.view, Scope::Owner(&owner))?;
        require!(view.owner == owner.to_bytes(), OrderbookError::NotViewOwner);
        let mut ledger = load_ledger(accounts.exchange, accounts.ledger)?;
        if is_seated(&view, &ledger.seats) {
            let mut seats = ledger.engine();
            close(&mut seats, trader(&view))?;
        }
    }
    close_view(
        accounts.exchange,
        accounts.view,
        &accounts.permission,
        &owner,
        view_bump,
    )
}

fn close_view<'info>(
    exchange: &Account<'info, Exchange>,
    view: &AccountInfo<'info>,
    permission: &PermissionAccounts<'_, 'info>,
    owner: &Pubkey,
    bump: u8,
) -> Result<()> {
    ephemeral::close_permission::<ViewData>(exchange, view, permission, Scope::Owner(owner), bump)?;
    ephemeral::close(exchange, view, permission.vault)
}

#[derive(Accounts)]
#[instruction(owner: Pubkey)]
pub struct CloseUnusedTrader<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.as_ref()], bump)]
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

/// The admin closes a view nobody ever used, and its permission, so views opened
/// through a stolen gate key give their rent back. Security: only a view that never took
/// a seat qualifies, so a view that ever took one, and may hold order keys its owner
/// still needs, stays its owner's to close, even when the sweep has since released the
/// seat.
pub fn close_unused_trader(ctx: Context<CloseUnusedTrader>, owner: Pubkey) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_unused_trader")?;
    {
        let view = load_mut::<ViewData>(&accounts.view, Scope::Owner(&owner))?;
        let ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        require!(
            view.used == 0 && !is_seated(&view, &ledger.seats),
            OrderbookError::SeatUsed
        );
    }
    let permission = PermissionAccounts {
        permission: &accounts.permission,
        permission_program: &accounts.permission_program,
        vault: &accounts.vault,
        magic_program: &accounts.magic_program,
    };
    close_view(
        &accounts.exchange,
        &accounts.view,
        &permission,
        &owner,
        ctx.bumps.view,
    )
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    pub depositor: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The beneficiary's view. Its owner is read from its data and its
    /// address checked against that owner by the loader. Written when the deposit
    /// takes a seat.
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
}

/// RULES 11 and 12: credits a seat and moves the tokens into custody in one
/// instruction. The beneficiary is named by its view, whose address anyone
/// derives from the owner's key, so a depositor needs no seat number. Anyone
/// may deposit for any trader. A view that holds no seat takes one from the
/// free list with the deposit, which must then be collateral of at least the
/// exchange's `min_seat_deposit` (`SeatDepositTooSmall`), and a full table
/// refuses it (`SeatTableFull`); a view whose recorded seat is no longer its
/// owner's counts as holding none. Security: the fee seat and the insurance seat
/// have no view and are never taken or credited from here, so nobody but the
/// admin changes what the admin can collect or what insurance can pay.
///
/// RULES 11: the deposit is refused when custody would hold more than
/// `BALANCE_CAP` of the token afterwards, a fixed ceiling nothing configures.
/// Security: the tokens move first, then custody is checked against the
/// ceiling, and only then is the seat read and credited. So a depositor who
/// does not hold the amount is refused by the token program whatever the seat
/// holds, and the ceiling refusal speaks about the token's total. Every seat
/// holds less than custody does, so a seat's own balance limit never refuses a
/// credit (SECURITY.md, "What an observer can learn").
pub fn deposit_tokens(ctx: Context<Deposit>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "deposit")?;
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
        load_ledger_mut,
        asset,
        amount,
    )
}

/// The accounts every deposit pays in through and credits.
pub(crate) struct DepositAccounts<'a, 'info> {
    pub depositor: &'a AccountInfo<'info>,
    pub exchange: &'a Account<'info, Exchange>,
    pub ledger: &'a AccountInfo<'info>,
    pub view: &'a AccountInfo<'info>,
    pub custody_authority: &'a AccountInfo<'info>,
    pub custody: &'a AccountInfo<'info>,
    pub from: &'a AccountInfo<'info>,
    pub token_program: &'a AccountInfo<'info>,
}

/// RULES 11 and 12: every deposit's rules, whichever layout it runs under. The layout
/// supplies `load_ledger`; nothing else differs.
pub(crate) fn deposit_core(
    accounts: &DepositAccounts<'_, '_>,
    load_ledger: LoadLedger,
    asset: AssetKind,
    amount: u64,
) -> Result<()> {
    let (token_index, pool) = asset.resolve(accounts.exchange);
    let token = custody_leg(
        accounts.exchange,
        token_index,
        accounts.custody_authority,
        accounts.custody,
        accounts.token_program,
    )?;
    checked_holding(accounts.from, &token.mint, accounts.depositor.key)?;

    transfer_in(accounts.from, accounts.custody, accounts.depositor, amount)?;
    require_within_ceiling(token_account(accounts.custody)?.amount)?;
    let mut view = load_view_mut(accounts.view)?;
    let mut ledger = load_ledger(accounts.exchange, accounts.ledger)?;
    let mut seats = ledger.engine();
    credit_view(
        accounts.exchange.min_seat_deposit,
        &mut view,
        &mut seats,
        pool,
        amount,
    )
}

/// Credits the view's seat, taking one first when the view holds none. Security: the
/// seat credited is the one `is_seated` proves is the view's owner's, never an index a
/// view merely records; and a take needs collateral of at least `min_seat_deposit`, so
/// a spot deposit or a dust one cannot fill the table.
pub(crate) fn credit_view(
    min_seat_deposit: u64,
    view: &mut ViewData,
    ledger: &mut LedgerMut<'_>,
    pool: Asset,
    amount: u64,
) -> Result<()> {
    let seated = is_seated(view, ledger.seats);
    let index = if seated {
        view.seat
    } else {
        require!(amount > 0, OrderbookError::ZeroAmount);
        require!(
            matches!(pool, Asset::Collateral) && amount >= min_seat_deposit,
            OrderbookError::SeatDepositTooSmall
        );
        take_seat(ledger, &view.owner).map_err(engine)?
    };
    deposit(ledger, index, pool, amount).map_err(engine)?;
    let seat = *ledger
        .seats
        .get(index as usize)
        .ok_or(OrderbookError::SeatOutOfRange)?;
    if seated {
        refresh_seat(view, index, &seat);
    } else {
        record_seat(view, index, &seat);
    }
    Ok(())
}

#[derive(Accounts)]
pub struct FundInsurance<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the admin.
    #[account(mut)]
    pub from: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// The admin adds collateral to the insurance seat, moving the same amount of
/// the collateral token from the admin's own token account into custody.
pub fn fund_insurance(ctx: Context<FundInsurance>, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "fund_insurance")?;
    insure(accounts, load_ledger_mut, amount)
}

/// What `fund_insurance` does, whichever layout it runs under: the layout supplies
/// `load_ledger`, and nothing else differs.
pub(crate) fn insure(accounts: &FundInsurance, load_ledger: LoadLedger, amount: u64) -> Result<()> {
    let token = custody_leg(
        &accounts.exchange,
        accounts.exchange.collateral_token,
        &accounts.custody_authority,
        &accounts.custody,
        &accounts.token_program,
    )?;
    checked_holding(&accounts.from, &token.mint, accounts.admin.key)?;

    let mut ledger = load_ledger(&accounts.exchange, &accounts.ledger)?;
    let mut seats = ledger.engine();
    deposit(&mut seats, INSURANCE_SEAT, Asset::Collateral, amount).map_err(engine)?;
    transfer_in(&accounts.from, &accounts.custody, &accounts.admin, amount)
}

#[derive(Accounts)]
pub struct Withdraw<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VIEW_SEED, owner.key().as_ref()], bump)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: The token's custody authority, checked against its registered seeds. It never holds data.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Compared with the registered custody account and read as an SPL token account.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account of the owner.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// RULES 6, 9 and 11: debits the seat if margin allows and pays the owner's
/// own token account out of custody in one instruction. The remaining
/// accounts are the other perp markets, as `risk.rs` describes.
pub fn withdraw_tokens(ctx: Context<Withdraw>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "withdraw")?;
    let owner = accounts.owner.key();
    withdraw_core(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_markets_named(&accounts.exchange, ctx.remaining_accounts),
        load_ledger_mut,
        &owner,
        false,
        asset,
        amount,
        SeatPool::Off,
        &Hold::default(),
    )
}

/// The current layout's risk table for a withdrawal: every perp market the exchange has,
/// each from its own accounts among `remaining`, as `risk.rs` describes.
fn perp_markets_named(exchange: &Exchange, remaining: &[AccountInfo]) -> Result<RiskTable> {
    let mut risk = RiskTable::new();
    risk.add_remaining(remaining)?;
    risk.require_all(exchange.perp_markets)?;
    Ok(risk)
}

#[derive(Accounts)]
pub struct WithdrawByKey<'info> {
    pub order_key: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The loader derives its address from its stored owner.
    #[account(mut)]
    pub view: UncheckedAccount<'info>,
    /// CHECK: Checked against registered custody seeds.
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Checked against registered custody.
    #[account(mut)]
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Must be the owner's associated token account.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Checked by custody_leg.
    pub token_program: UncheckedAccount<'info>,
}

/// RULES 3.0 and 11: expiry is accepted before the key is consumed. A refusal
/// rolls back the key swap along with the seat and custody changes.
pub fn withdraw_tokens_by_key(
    ctx: Context<WithdrawByKey>,
    expires_at: i64,
    replacement: Pubkey,
    asset: AssetKind,
    amount: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "withdraw_by_key")?;
    let owner = keyed_owner(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    withdraw_core(
        &WithdrawAccounts {
            exchange: &accounts.exchange,
            ledger: &accounts.ledger,
            view: &accounts.view,
            custody_authority: &accounts.custody_authority,
            custody: &accounts.custody,
            to: &accounts.to,
            token_program: &accounts.token_program,
        },
        || perp_markets_named(&accounts.exchange, ctx.remaining_accounts),
        load_ledger_mut,
        &owner,
        true,
        asset,
        amount,
        SeatPool::Off,
        &Hold::default(),
    )
}

/// RULES 3.0: what a withdrawal an order key signs does first. The expiry is accepted,
/// then the key is consumed, and the owner of the view it acts on is returned.
pub(crate) fn keyed_owner(
    view: &AccountInfo,
    order_key: &Pubkey,
    expires_at: i64,
    replacement: &Pubkey,
) -> Result<Pubkey> {
    now_before(expires_at)?;
    let mut view = load_view_mut(view)?;
    use_order_key(&mut view, order_key, replacement)?;
    Ok(Pubkey::new_from_array(view.owner))
}

/// The accounts every withdrawal reads and pays out through.
pub(crate) struct WithdrawAccounts<'a, 'info> {
    pub exchange: &'a Account<'info, Exchange>,
    pub ledger: &'a AccountInfo<'info>,
    pub view: &'a AccountInfo<'info>,
    pub custody_authority: &'a AccountInfo<'info>,
    pub custody: &'a AccountInfo<'info>,
    pub to: &'a AccountInfo<'info>,
    pub token_program: &'a AccountInfo<'info>,
}

/// How a layout loads the ledger for writing; it refuses a layout it is not for.
pub(crate) type LoadLedger =
    for<'a, 'b> fn(&Exchange, &'a AccountInfo<'b>) -> Result<LedgerAccount<'a>>;

/// What a withdrawal reads of the seat's pool: nothing while the pool is off, when no
/// seat holds an overflow position or lists an exit; once it is on, the sidecar's rows
/// alone, for the seat's exit lists, or the named pool, with its overflow positions too.
pub(crate) enum SeatPool<'s, 'o> {
    Off,
    Lists(&'s [u8]),
    Named(&'s mut OverflowStore<'o>),
}

/// RULES 6, 9 and 11: every withdrawal's rules, whichever layout it runs under. The
/// destination is checked, then the risk of every perp market is read through `risk_of`,
/// then the seat is debited if margin allows and the owner paid from custody. The layout
/// supplies `risk_of`, `load_ledger` and, on the next layout, what the call names of the
/// seat's pool (`seat_pool`); nothing else differs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn withdraw_core(
    accounts: &WithdrawAccounts<'_, '_>,
    risk_of: impl FnOnce() -> Result<RiskTable>,
    load_ledger: LoadLedger,
    owner: &Pubkey,
    require_ata: bool,
    asset: AssetKind,
    amount: u64,
    seat_pool: SeatPool<'_, '_>,
    hold: &Hold<'_>,
) -> Result<()> {
    let exchange = accounts.exchange;
    let (token_index, pool) = asset.resolve(exchange);
    let token = custody_leg(
        exchange,
        token_index,
        accounts.custody_authority,
        accounts.custody,
        accounts.token_program,
    )?;
    checked_holding(accounts.to, &token.mint, owner)?;
    if require_ata {
        require_keys_eq!(
            *accounts.to.key,
            associated_token_address(owner, &token.mint),
            OrderbookError::WrongWithdrawDestination
        );
    }

    let risk = risk_of()?;
    let env = env(exchange, Clock::get()?.unix_timestamp, &risk.markets);
    {
        let mut view = load_mut::<ViewData>(accounts.view, Scope::Owner(owner))?;
        require!(view.owner == owner.to_bytes(), OrderbookError::NotViewOwner);
        let mut ledger = load_ledger(exchange, accounts.ledger)?;
        debit_view_held(
            &env,
            &mut view,
            &mut ledger.engine(),
            pool,
            amount,
            seat_pool,
            hold,
        )?;
    }
    transfer_out(
        accounts.custody,
        accounts.to,
        accounts.custody_authority,
        token,
        amount,
    )
}

/// Debits the view's seat, and gives the seat back when that left it empty and unpinned.
/// Security: a view that does not hold the seat it records is refused with `NotSeated`
/// before the engine runs, so a withdrawal never touches another owner's seat. With the
/// named pool, the withdrawal is valued with the seat's overflow positions; without it, a
/// seat that holds any is refused with `ChainIncomplete`. A seat that holds any is never
/// given back, and neither is one whose inline slots still list an exit, which the
/// sidecar's rows say once the pool is on (`seat_pool`).
#[cfg(test)]
pub(crate) fn debit_view(
    env: &Env<'_>,
    view: &mut ViewData,
    ledger: &mut LedgerMut<'_>,
    pool: Asset,
    amount: u64,
    seat_pool: SeatPool<'_, '_>,
) -> Result<()> {
    debit_view_held(env, view, ledger, pool, amount, seat_pool, &Hold::default())
}

/// `debit_view` under `hold`, the withdrawal hold of the loss bounds
/// (`withdraw_held`); the default hold is the current one.
pub(crate) fn debit_view_held(
    env: &Env<'_>,
    view: &mut ViewData,
    ledger: &mut LedgerMut<'_>,
    pool: Asset,
    amount: u64,
    mut seat_pool: SeatPool<'_, '_>,
    hold: &Hold<'_>,
) -> Result<()> {
    let index = seated_index(view, ledger.seats)?;
    let overflow = match &mut seat_pool {
        SeatPool::Named(store) => Some(&mut **store),
        SeatPool::Off | SeatPool::Lists(_) => None,
    };
    withdraw_held(ledger, overflow, env, trader(view), pool, amount, hold).map_err(engine)?;
    let listing = match seat_pool {
        SeatPool::Off => [false; SEAT_SLOTS],
        SeatPool::Lists(rows) => exit_slots_of(rows, index).map_err(engine)?,
        SeatPool::Named(store) => store.exit_slots(index).map_err(engine)?,
    };
    if release_if_empty_listing(ledger, index, Some(&listing)) {
        unseat(view);
        return Ok(());
    }
    let seat = *ledger
        .seats
        .get(index as usize)
        .ok_or(OrderbookError::SeatOutOfRange)?;
    refresh_seat(view, index, &seat);
    Ok(())
}

#[derive(Accounts)]
pub struct ReleaseEmptySeats<'info> {
    pub caller: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// RULES 12: anyone may release the seats of `start..start + count` that hold nothing
/// and carry no list entry or block, so seats left empty by a view that was never
/// withdrawn from go back on the free list. The accounts are the same for every call
/// and the call returns nothing, so it tells nobody which seats it released. The owner
/// loses an index, not money: the next deposit takes another.
pub fn release_empty_seats(ctx: Context<ReleaseEmptySeats>, start: u32, count: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "release_empty_seats")?;
    require!(
        (1..=RELEASE_SEATS_PER_CALL).contains(&count),
        OrderbookError::InvalidSettings
    );
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    engine_release_empty_seats(&mut ledger.engine(), start, count);
    Ok(())
}
