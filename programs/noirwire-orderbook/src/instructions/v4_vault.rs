//! The next layout's maker vault (docs/next-layout/04-vault.md): one vault account at
//! `["vault"]` holding the share accounting and a table of 64 holders, a trading seat and an
//! escrow seat both owned by the vault's address, and the calls that run it. Every money
//! rule is the engine's (`VaultState`); these handlers check the signer and the accounts,
//! value seats from the risk pages and the pool the caller names, and write.
//!
//! The vault ships closed: `vault_init_v4` leaves the door closed, and only the admin opens
//! it, to an allowlist and never to everyone. While it is closed every deposit request is
//! refused, the operator's included. `vault_bootstrap_v4` puts in a token amount, at most
//! `VAULT_BOOT_EQUITY_MAX`, whose shares are locked for ever; working capital that can come
//! out goes in as a holder's: the admin sets the allowlist mode, allows the operator's key
//! and opens the `vault` gate, and the operator requests a deposit like any holder. Only
//! the bot key the admin names trades the vault seat.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::program::set_return_data;
use bytemuck::{Pod, Zeroable};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::{
    self as engine_api, has_market, open_vault_seats, order_may_claim, order_needs_isolated_margin,
    session_trading, EngineError, Env, Fills, Journal, JournalEntry, MinimumNotional, NewOrder,
    OverflowStore, PlaceOutcome, Trader, Trading, TriggerHeap, Vault, VaultClose, VaultLimits,
    VaultState, MAX_OPEN_ORDERS, VAULT_MODE_OPEN, VAULT_SHARE_MAX,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::trading::{
    now_before, publish_open_interest, record_fills, result, OrderInput,
};
use crate::instructions::v4_attached_exits::split_published_heap;
use crate::instructions::v4_funding::{move_house, settle_market, HouseCount};
use crate::instructions::v4_loss::{bind_to_every_group, profit_wait_of};
use crate::instructions::v4_sessions::stored_session;
use crate::instructions::v4_triggers::{open_places, published_steps};
use crate::layout::require_gate;
use crate::loader::{finalize, load, load_mut, load_next_ledger_mut, LedgerAccount, Scope};
use crate::market::{env, exit_env, MarketAccounts};
use crate::pool::{
    every_seat_pool, named_pool, seats_of, split_remaining, PoolAccounts, SIDECAR_SEED,
};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, OrderResult, RollupAccount, Statistics, TapeData, BOOK_SEED, EXCHANGE_SEED,
    HEADER_LEN, LEDGER_SEED, MARKET_SEED, PRICE_SEED, RESULT_CANCEL, RESULT_CANCEL_ALL,
    STATUS_REFUSED, TAPE_SEED,
};
use crate::v4::{
    create_account, page_of, refresh_row, Root4Data, Stats4Data, CORE4, ISOLATED_MARGIN,
    NEW_CLAIMS, ROOT4_SEED, STATS4_SEED, VAULT,
};
use crate::view::{placed, refused};

pub const VAULT_SEED: &[u8] = b"vault";

/// The vault account's body after the account header.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct VaultData {
    pub state: VaultState,
}

impl RollupAccount for VaultData {
    const TAG: [u8; 8] = *b"nwvault_";
    const SEED: &'static [u8] = VAULT_SEED;
}

const _: () = assert!(VaultData::LEN == 5_376);
const _: () = assert!(HEADER_LEN == 16);

/// The model the engine runs each vault operation on, on the heap: its holder table is
/// larger than a frame may hold, so the model is moved once, straight from the result
/// into the box.
#[inline(never)]
fn scratch() -> Result<Box<Vault>> {
    Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX)
        .map(Box::new)
        .map_err(engine)
}

fn now() -> Result<i64> {
    Ok(Clock::get()?.unix_timestamp)
}

/// The admin's limits, the arguments of `vault_init_v4` and `vault_set_limits_v4`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct VaultLimitsInput {
    pub cap_total: u64,
    pub cap_holder: u64,
    pub min_dep: u64,
    pub floor: u64,
    pub epoch_seconds: i64,
    pub impair_grace: i64,
    pub mark_age: i64,
}

impl VaultLimitsInput {
    fn to_engine(self) -> VaultLimits {
        VaultLimits {
            cap_total: self.cap_total,
            cap_holder: self.cap_holder,
            min_dep: self.min_dep,
            floor: self.floor,
            epoch_seconds: self.epoch_seconds,
            impair_grace: self.impair_grace,
            mark_age: self.mark_age,
        }
    }
}

/// The accounts of `vault_init_v4`.
#[derive(Accounts)]
pub struct VaultInitV4<'info> {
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
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, with the `vault` gate open: creates the vault, paid by the exchange, closed
/// and not bootstrapped, with the admin's limits (`VaultOutOfBounds` outside their bounds,
/// R18), and takes its trading seat and its escrow seat, both owned by the vault's address,
/// which no key signs for. The first cutoff is one epoch away. A vault that exists is
/// `AccountExists`; while the exchange is paused it is `ExchangePaused`.
pub fn vault_init_v4(ctx: Context<VaultInitV4>, limits: VaultLimitsInput) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_init_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(VAULT)?;
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let limits = limits.to_engine();
    limits.check().map_err(engine)?;
    let now = now()?;
    let vault_owner = accounts.vault.key().to_bytes();
    create_account::<VaultData>(
        &accounts.exchange,
        &accounts.vault,
        &accounts.rent_vault,
        Scope::Global,
        ctx.bumps.vault,
    )?;
    let seats = {
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        open_vault_seats(&mut ledger.engine(), &vault_owner).map_err(engine)?
    };
    finalize::<VaultData>(&accounts.vault, Scope::Global, |data| {
        data.state.init(seats, &limits, now).map_err(engine)
    })
}

/// The accounts of the admin's settings calls: `vault_set_mode_v4`, `vault_allow_v4`,
/// `vault_set_bot_v4` and `vault_set_limits_v4`.
#[derive(Accounts)]
pub struct VaultAdminV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
}

/// Admin only: sets the door, 0 closed or 1 allowlist. 2, the open door, is
/// `VaultModeRefused`: open, any 64 owners could take every holder entry. Any other byte is
/// `InvalidSettings`. It touches no holder and no cash.
pub fn vault_set_mode_v4(ctx: Context<VaultAdminV4>, mode: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_set_mode_v4")?;
    require!(mode <= VAULT_MODE_OPEN, OrderbookError::InvalidSettings);
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .set_door(mode)
        .map_err(engine)
}

/// Admin only: lets `owner` request deposits while the door is an allowlist (`allowed` 1)
/// or takes that away (`allowed` 0, which never touches the holder's shares, requests or
/// claim). `VaultOwnerInvalid` for an all-zero owner, `VaultTableFull` when an allow needs
/// an entry and none is free, `InvalidSettings` for any other `allowed`.
pub fn vault_allow_v4(ctx: Context<VaultAdminV4>, owner: Pubkey, allowed: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_allow_v4")?;
    let allowed = match allowed {
        0 => false,
        1 => true,
        _ => return Err(OrderbookError::InvalidSettings.into()),
    };
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .allow(&owner.to_bytes(), allowed)
        .map_err(engine)
}

/// Admin only: names the one key that may trade the vault seat; all zero revokes it.
pub fn vault_set_bot_v4(ctx: Context<VaultAdminV4>, key: Pubkey) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_set_bot_v4")?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .set_bot(&key.to_bytes());
    Ok(())
}

/// Admin only: sets every limit (`VaultOutOfBounds` outside the bounds of R18). It moves no
/// cutoff and touches no pending or settled amount.
pub fn vault_set_limits_v4(ctx: Context<VaultAdminV4>, limits: VaultLimitsInput) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_set_limits_v4")?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .set_limits(&limits.to_engine())
        .map_err(engine)
}

/// The accounts of the calls that value a seat: `vault_request_deposit_v4` and
/// `vault_close_epoch_v4`. The remaining accounts are the risk pages of every perp market,
/// by rising page number, then, once the pool is on, the sidecar and the home page of the
/// seat valued.
#[derive(Accounts)]
pub struct VaultValuedV4<'info> {
    pub signer: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// The accounts of `vault_bootstrap_v4`: the admin, who authorises it, and the owner of
/// the seat that pays for it; then as `VaultValuedV4`.
#[derive(Accounts)]
pub struct VaultBootstrapV4<'info> {
    pub admin: Signer<'info>,
    pub funder: Signer<'info>,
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
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// What a valuing call needs besides the vault: the ledger, the markets' risk and the pool
/// the caller named.
struct Valued<'a, 'info> {
    ledger: LedgerAccount<'a>,
    risk: RiskTable,
    pool: Option<PoolAccounts<'a, 'info>>,
    now: i64,
}

impl<'a, 'info> Valued<'a, 'info> {
    /// Refuses with `FeatureGateClosed` unless every bit of `open` is open.
    fn load(
        exchange: &Exchange,
        root4: &AccountInfo<'info>,
        ledger: &'a AccountInfo<'info>,
        remaining: &'a [AccountInfo<'info>],
        open: u32,
    ) -> Result<Self> {
        let (created_mask, perp_mask, home_pages) = {
            let root = load::<Root4Data>(root4, Scope::Global)?;
            root.require_open(open)?;
            (root.created_mask, root.perp_mask, root.home_pages)
        };
        let seats = seats_of(ledger)?;
        let ledger = load_next_ledger_mut(exchange, ledger)?;
        let (pages, pool_accounts) = split_remaining(remaining, home_pages);
        let mut risk = RiskTable::next_layout();
        risk.add_pages(pages, created_mask, perp_mask, None)?;
        let pool = named_pool(pool_accounts, seats, false)?;
        Ok(Valued {
            ledger,
            risk,
            pool,
            now: now()?,
        })
    }

    fn parts(
        &mut self,
        exchange: &Exchange,
    ) -> Result<(Env<'_>, &mut LedgerAccount<'a>, Option<OverflowStore<'_>>)> {
        let store = self.pool.as_mut().map(PoolAccounts::store).transpose()?;
        Ok((
            env(exchange, self.now, &self.risk.markets),
            &mut self.ledger,
            store,
        ))
    }
}

/// Admin only, with the core switch on: the once-only bootstrap, signed by the admin and by
/// the owner of seat `funder_seat`, the operator's seat that pays for it. `boot_equity`
/// atoms move from that seat, through every check of a withdrawal, to the vault seat, and
/// the supply and its permanent locked minimum become `boot_locked` shares no holder owns
/// and nothing ever redeems (R5). It is a token amount: above `VAULT_BOOT_EQUITY_MAX` or
/// at more than an atom a share it is `VaultOutOfBounds`. Working capital goes in as an
/// allowed holder's deposit request, which redeems. Refused while the exchange is paused
/// (`ExchangePaused`).
pub fn vault_bootstrap_v4<'info>(
    ctx: Context<'info, VaultBootstrapV4<'info>>,
    funder_seat: u32,
    boot_equity: u64,
    boot_locked: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_bootstrap_v4")?;
    let mut valued = Valued::load(
        &accounts.exchange,
        &accounts.root4,
        &accounts.ledger,
        ctx.remaining_accounts,
        CORE4,
    )?;
    let (env, ledger, mut store) = valued.parts(&accounts.exchange)?;
    let vault_owner = accounts.vault.key().to_bytes();
    let funder = accounts.funder.key().to_bytes();
    let mut core = scratch()?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .bootstrap(
            &mut core,
            &mut ledger.engine(),
            store.as_mut(),
            &env,
            &vault_owner,
            Trader {
                seat: funder_seat,
                owner: &funder,
            },
            boot_equity,
            boot_locked,
        )
        .map_err(engine)
}

/// The owner of `seat`, with the `vault` gate open: requests a deposit of `amount`, which
/// moves at once from `seat`, through every check of a withdrawal, to the escrow seat and
/// is priced at the next close. Refused at or after the cutoff (`VaultCutoff`), from either
/// vault seat (`VaultSeat`), from a seat the signer does not own, by the model's checks in
/// the order of R1 (`VaultClosed` while the door is closed, whoever asks), when it would
/// leave `seat` with no collateral (`VaultSeatWouldEmpty`) and, first of all, while the
/// exchange is paused (`ExchangePaused`).
pub fn vault_request_deposit_v4<'info>(
    ctx: Context<'info, VaultValuedV4<'info>>,
    amount: u64,
    seat: u32,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_request_deposit_v4")?;
    let mut valued = Valued::load(
        &accounts.exchange,
        &accounts.root4,
        &accounts.ledger,
        ctx.remaining_accounts,
        VAULT,
    )?;
    let (env, ledger, mut store) = valued.parts(&accounts.exchange)?;
    let vault_owner = accounts.vault.key().to_bytes();
    let owner = accounts.signer.key().to_bytes();
    let mut core = scratch()?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .request_deposit(
            &mut core,
            &mut ledger.engine(),
            store.as_mut(),
            &env,
            &vault_owner,
            Trader {
                seat,
                owner: &owner,
            },
            amount,
        )
        .map_err(engine)
}

/// Anyone, at or after the cutoff (`VaultCutoff` before): closes the epoch. Every pending
/// deposit and withdrawal is priced at one equity, struck from the vault seat at marks no
/// older than `mark_age` and published from the cutoff to `mark_age` after it; a close with
/// nothing pending reads no mark; one that cannot be struck waits for `impair_grace`
/// (`StalePrice`) and then strikes zero. One net amount moves between the escrow seat and
/// the vault seat. Return data: `minted`, `burned`, `refunded`, `priced`, `paid` and the
/// struck equity, eight bytes each, little-endian.
pub fn vault_close_epoch_v4<'info>(ctx: Context<'info, VaultValuedV4<'info>>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_close_epoch_v4")?;
    let no_gate = 0;
    let mut valued = Valued::load(
        &accounts.exchange,
        &accounts.root4,
        &accounts.ledger,
        ctx.remaining_accounts,
        no_gate,
    )?;
    let (env, ledger, mut store) = valued.parts(&accounts.exchange)?;
    let vault_owner = accounts.vault.key().to_bytes();
    let mut core = scratch()?;
    let closed = load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .close_epoch(
            &mut core,
            &mut ledger.engine(),
            store.as_mut(),
            &env,
            &vault_owner,
        )
        .map_err(engine)?;
    publish_close(&closed);
    Ok(())
}

fn publish_close(closed: &VaultClose) {
    let seal = &closed.seal;
    let numbers = [
        seal.minted,
        seal.burned,
        seal.refunded,
        seal.priced,
        seal.paid,
        closed.struck,
    ];
    let mut bytes = [0u8; 48];
    for (chunk, number) in bytes.chunks_exact_mut(8).zip(numbers) {
        chunk.copy_from_slice(&number.to_le_bytes());
    }
    msg!(
        "vault close: minted {} burned {} refunded {} priced {} paid {} equity {}",
        seal.minted,
        seal.burned,
        seal.refunded,
        seal.priced,
        seal.paid,
        closed.struck
    );
    set_return_data(&bytes);
}

/// The accounts of a holder's calls that move no cash: `vault_cancel_deposit_v4` and
/// `vault_request_withdraw_v4`.
#[derive(Accounts)]
pub struct VaultHolderV4<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
}

/// The signer's pending deposit becomes its claim, before the cutoff (`VaultCutoff`
/// after). `VaultNothingPending` when it has none. In every mode, with any gate.
pub fn vault_cancel_deposit_v4(ctx: Context<VaultHolderV4>) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_cancel_deposit_v4")?;
    let owner = accounts.owner.key().to_bytes();
    let mut core = scratch()?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .cancel_deposit(&mut core, &owner, now()?)
        .map_err(engine)
}

/// `shares` of the signer's free shares wait to be paid at the next close, before the
/// cutoff (`VaultCutoff` after). `ZeroAmount` for none, `VaultInsufficientShares` for more
/// than it holds free. In every mode, with any gate. A close that cannot pay every
/// withdrawal of the epoch from the cash the vault seat can give up returns them all.
pub fn vault_request_withdraw_v4(ctx: Context<VaultHolderV4>, shares: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_request_withdraw_v4")?;
    let owner = accounts.owner.key().to_bytes();
    let mut core = scratch()?;
    load_mut::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .request_withdraw(&mut core, &owner, shares, now()?)
        .map_err(engine)
}

/// The accounts of `vault_claim_v4`. The sidecar is read and written only once the root
/// record has turned the pool on, so before that it need not exist and is named read only;
/// once it is on, the claim writes the claimant's wait bits to it and so names it writable
/// (`PrincipalUnnamed` otherwise).
#[derive(Accounts)]
pub struct VaultClaimV4<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Read and written only once the pool is on, and then checked by the loader
    /// against its seeds, tag, size and readiness.
    #[account(seeds = [SIDECAR_SEED], bump)]
    pub sidecar: UncheckedAccount<'info>,
}

/// Everything owed to the signer moves from the escrow seat to `seat`, which must be open,
/// the signer's own and neither vault seat. Never refused by the cutoff, the door or a
/// gate; `VaultNothingPending` when nothing is owed. The claim reads no risk row, so once
/// the pool is on it binds `seat` to every group, whatever the gates (08, 4.2): its next
/// withdrawal waits on exactly the groups then waiting.
pub fn vault_claim_v4(ctx: Context<VaultClaimV4>, seat: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_claim_v4")?;
    let owner = accounts.owner.key().to_bytes();
    let vault_owner = accounts.vault.key().to_bytes();
    let pooled = load::<Root4Data>(&accounts.root4, Scope::Global)?.home_pages != 0;
    if pooled {
        require!(
            accounts.sidecar.is_writable,
            OrderbookError::PrincipalUnnamed
        );
    }
    {
        let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut core = scratch()?;
        load_mut::<VaultData>(&accounts.vault, Scope::Global)?
            .state
            .claim(
                &mut core,
                &mut ledger.engine(),
                &vault_owner,
                Trader {
                    seat,
                    owner: &owner,
                },
            )
            .map_err(engine)?;
    }
    if pooled {
        bind_to_every_group(&accounts.sidecar, &accounts.ledger, seat)?;
    }
    Ok(())
}

/// The accounts of `vault_place_v4`: those of `place_order_v4` with the vault, read only, in
/// place of the view. The remaining accounts are as `place_order_v4` names them.
#[derive(Accounts)]
#[instruction(expires_at: i64, client_order_id: u64, market_id: u8)]
pub struct VaultPlaceV4<'info> {
    pub bot_key: Signer<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [TAPE_SEED, &[market_id]], bump)]
    pub tape: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`.
    pub market_ext: UncheckedAccount<'info>,
}

/// The vault's bot key places an order for the vault seat (section 7.2), the seat the vault
/// names and never one the signer does: `VaultBotKey` unless the signer is the vault's
/// non-zero bot key. From there it is `place_order_v4` for that seat, every check the same:
/// the market's funding clock settled first, the core switch, the pause and the session for
/// an order that opens risk, gate bit 1 for one that claims a slot, gate bit 4 for one that
/// needs isolated margin, the seat's own margin for every fill, and the house seats' net
/// position moved by its fills. It carries no exits, but its fills arm the exits of the
/// makers it fills, so it names the market's published heap as `place_order_v4` does. No
/// view is read or written, and its `OrderResult` is the return data. The bot cannot take
/// money out this way or any other: every withdrawal and transfer needs the seat's owner,
/// the vault's address, which no key signs for.
pub fn vault_place_v4(
    ctx: Context<VaultPlaceV4>,
    expires_at: i64,
    client_order_id: u64,
    market_id: u8,
    order: OrderInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_place_v4")?;
    let now = now_before(expires_at)?;
    let seat = load::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .trading_seat(&accounts.bot_key.key.to_bytes())
        .map_err(engine)?;
    let new_order = order.to_engine()?;
    let (created_mask, perp_mask, trading, home_pages, extended, heaped, stamp, wait) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        if !new_order.reduce_only {
            root.require_core()?;
        }
        let stopped = accounts.exchange.paused || root.gates & CORE4 == 0;
        let trading = if stopped {
            Trading::Stopped
        } else {
            Trading::Open
        };
        let extended = has_market(root.market_ext_mask, market_id);
        (
            root.created_mask,
            root.perp_mask,
            trading,
            root.home_pages,
            extended,
            published_steps(&root, usize::from(market_id)) != 0,
            root.page_stamp(),
            profit_wait_of(&root),
        )
    };
    let vault_owner = accounts.vault.key().to_bytes();
    let trader = Trader {
        seat,
        owner: &vault_owner,
    };
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let (remaining, mut heap_data) =
        split_published_heap(ctx.remaining_accounts, heaped, market_id)?;
    let mut heap = heap_data
        .as_mut()
        .map(|data| TriggerHeap::open(data).map_err(engine))
        .transpose()?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    settle_market(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.book,
        market_id,
        &mut loaded,
        now,
    )?;
    let mut risk = RiskTable::next_layout();
    risk.set(market_id, loaded.risk())?;
    if !has_market(created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    let needed = if loaded.is_perp() { perp_mask } else { 0 };
    let (pages, pool_accounts) = split_remaining(remaining, home_pages);
    risk.add_pages(pages, created_mask, needed, Some(market_id))?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    if let Some(store) = overflow.as_mut() {
        store.set_group_waits(risk.group_waits(perp_mask, now, wait)?);
    }
    open_places(&accounts.root4, market_id, overflow.as_mut())?;
    let claims = order_may_claim(
        &ledger.seats,
        overflow.as_ref(),
        seat,
        loaded.as_engine().params,
        new_order.reduce_only,
    )
    .map_err(engine)?;
    if claims {
        load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(NEW_CLAIMS)?;
    }
    let isolated = order_needs_isolated_margin(
        &ledger.seats,
        overflow.as_ref(),
        seat,
        loaded.as_engine().params,
        new_order.reduce_only,
    )
    .map_err(engine)?;
    if isolated {
        load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(ISOLATED_MARGIN)?;
    }
    let env = if new_order.reduce_only {
        exit_env(&accounts.exchange, now, &risk.markets)
    } else {
        env(&accounts.exchange, now, &risk.markets)
    };
    let env = Env {
        max_steps: u32::from(accounts.exchange.place_steps(extended)),
        ..env
    };
    let trading = session_trading(
        stored_session(pages, market_id)?,
        new_order.reduce_only,
        loaded.trading(trading),
    )
    .map_err(engine)?;
    let house = HouseCount::before(&accounts.root4, &ledger.seats, overflow.as_ref(), market_id)?;
    let outcome = {
        let mut tape = load_mut::<TapeData>(&accounts.tape, Scope::Market(market_id))?;
        let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;
        let mut call = VaultOrder {
            env: &env,
            trader,
            order: &new_order,
            trading,
            market_id,
            ledger: &mut ledger,
            loaded: &mut loaded,
            tape: &mut tape,
            stats: &mut stats,
            overflow: overflow.as_mut(),
            heap: heap.as_mut(),
        };
        place_for_vault(&mut call)?
    };
    let house_lots = house.moved(&ledger.seats, overflow.as_ref())?;
    move_house(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        market_id,
        &mut loaded,
        now,
        house_lots,
    )?;
    set_return_data(bytemuck::bytes_of(&placed(client_order_id, &outcome)));
    refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
        loaded.mirror(row)
    })
}

/// What one vault order needs, by reference, so the frame that holds its fills is its own.
struct VaultOrder<'a, 'b, 'l, 'o, 'h> {
    env: &'a Env<'a>,
    trader: Trader<'a>,
    order: &'a NewOrder,
    trading: Trading,
    market_id: u8,
    ledger: &'a mut LedgerAccount<'l>,
    loaded: &'a mut MarketAccounts<'b>,
    tape: &'a mut TapeData,
    stats: &'a mut Stats4Data,
    overflow: Option<&'a mut OverflowStore<'o>>,
    heap: Option<&'a mut TriggerHeap<'h>>,
}

/// The vault order's outcome.
#[inline(never)]
fn place_for_vault(call: &mut VaultOrder<'_, '_, '_, '_, '_>) -> Result<PlaceOutcome> {
    let is_perp = call.loaded.is_perp();
    let mut entries = vec![
        JournalEntry::zeroed();
        engine_api::place_journal_entries(
            call.env.max_steps,
            call.trading,
            call.order.reduce_only
        )
        .ok_or(OrderbookError::MathOverflow)?
    ];
    let mut journal = Journal::new(&mut entries);
    let mut fills = Fills::new();
    let mut market = call.loaded.as_engine();
    let outcome = engine_api::place_order_within(
        &mut call.ledger.engine(),
        &mut market,
        &mut journal,
        call.overflow.as_deref_mut(),
        call.env,
        call.trader,
        call.order,
        MinimumNotional::ClosingExempt,
        call.trading,
        true,
        call.heap.as_deref_mut(),
        &mut fills,
    )
    .map_err(engine)?;
    record_fills(
        &mut *call.tape,
        &mut *call.stats,
        call.market_id,
        fills.as_slice(),
        call.env.now,
    )?;
    if is_perp {
        publish_open_interest(&mut *call.stats, call.market_id, market.book.open_interest)?;
    }
    call.stats.count_order();
    Ok(outcome)
}

/// The accounts of `vault_cancel_v4`. The remaining accounts are the sidecar and the vault
/// seat's home page once the pool is on, as `cancel_order_v4` names them.
#[derive(Accounts)]
#[instruction(expires_at: i64, client_order_id: u64, market_id: u8)]
pub struct VaultCancelV4<'info> {
    pub signer: Signer<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [VAULT_SEED], bump)]
    pub vault: UncheckedAccount<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
}

/// The vault's bot key or the exchange admin cancels the vault seat's order `order_seq`
/// (`cancel_all` 0) or every order it rests on the market (`cancel_all` 1, at most 32);
/// `InvalidOrderFlags` for any other byte and `VaultBotKey` for any other signer. No gate,
/// no pause and no market state refuses it, so the admin can always pull the vault's
/// quotes. An order not on the book is answered in the result, which is the return data.
pub fn vault_cancel_v4(
    ctx: Context<VaultCancelV4>,
    expires_at: i64,
    client_order_id: u64,
    market_id: u8,
    cancel_all: u8,
    order_seq: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "vault_cancel_v4")?;
    now_before(expires_at)?;
    let every = match cancel_all {
        0 => false,
        1 => true,
        _ => return Err(OrderbookError::InvalidOrderFlags.into()),
    };
    let seat = load::<VaultData>(&accounts.vault, Scope::Global)?
        .state
        .cancelling_seat(
            &accounts.signer.key.to_bytes(),
            &accounts.exchange.admin.to_bytes(),
        )
        .map_err(engine)?;
    let vault_owner = accounts.vault.key().to_bytes();
    let trader = Trader {
        seat,
        owner: &vault_owner,
    };
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut pool = named_pool(ctx.remaining_accounts, ledger.seats.len(), false)?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let mut market = loaded.as_engine();
    let outcome = if every {
        let most = u32::try_from(MAX_OPEN_ORDERS).map_err(|_| OrderbookError::MathOverflow)?;
        let cancelled = engine_api::cancel_all(
            &mut ledger.engine(),
            &mut market,
            overflow.as_mut(),
            trader,
            most,
        )
        .map_err(engine)?;
        OrderResult {
            cancelled: u64::from(cancelled),
            ..result(client_order_id, RESULT_CANCEL_ALL)
        }
    } else {
        let cancelled = engine_api::cancel_order(
            &mut ledger.engine(),
            &mut market,
            overflow.as_mut(),
            trader,
            order_seq,
        );
        match cancelled {
            Ok(()) => OrderResult {
                order_seq,
                cancelled: 1,
                ..result(client_order_id, RESULT_CANCEL)
            },
            Err(EngineError::OrderNotFound) => OrderResult {
                order_seq,
                ..refused(
                    client_order_id,
                    RESULT_CANCEL,
                    STATUS_REFUSED,
                    EngineError::OrderNotFound.code() as u16,
                    0,
                )
            },
            Err(error) => return Err(engine(error)),
        }
    };
    set_return_data(bytemuck::bytes_of(&outcome));
    Ok(())
}

#[cfg(test)]
mod tests {
    fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
        let start = source.find(name).unwrap();
        let rest = &source[start..];
        &rest[..rest.find("\n}\n").unwrap()]
    }

    const SOURCE: &str = include_str!("v4_vault.rs");

    #[test]
    fn the_bot_key_alone_places_and_the_admin_may_also_cancel_on_the_vault_seat_only() {
        let place = body_of(SOURCE, "pub fn vault_place_v4(");
        assert!(place.contains(".trading_seat(&accounts.bot_key.key.to_bytes())"));
        assert!(place.contains("owner: &vault_owner"));
        let cancel = body_of(SOURCE, "pub fn vault_cancel_v4(");
        assert!(cancel.contains(".cancelling_seat("));
        assert!(cancel.contains("&accounts.exchange.admin.to_bytes()"));
        assert!(cancel.contains("owner: &vault_owner"));
        for accounts in [
            "pub struct VaultPlaceV4<'info> {",
            "pub struct VaultCancelV4<'info> {",
        ] {
            let body = body_of(SOURCE, accounts);
            assert!(
                body.contains("#[account(seeds = [VAULT_SEED], bump)]\n    pub vault:"),
                "{accounts} names the vault read only"
            );
        }
    }

    #[test]
    fn vault_place_v4_names_the_markets_heap_whenever_it_is_published() {
        let place = body_of(SOURCE, "pub fn vault_place_v4(");
        assert!(place.contains("published_steps(&root, usize::from(market_id)) != 0"));
        assert!(
            place.find("split_published_heap(") < place.find("MarketAccounts::load("),
            "the heap is checked before the book is read"
        );
        assert!(place.contains("split_published_heap("));
        assert!(body_of(SOURCE, "fn place_for_vault(").contains("call.heap.as_deref_mut(),"));
    }

    #[test]
    fn the_door_is_set_through_the_engine_which_never_opens_it_to_everyone() {
        let set_mode = body_of(SOURCE, "pub fn vault_set_mode_v4(");
        assert!(set_mode.contains(".set_door(mode)"));
    }

    #[test]
    fn an_order_sizes_its_journal_for_the_orders_it_may_remove_under_a_stop() {
        for (call, source, start) in [
            ("place_for_vault", SOURCE, "fn place_for_vault("),
            ("matched", include_str!("trading.rs"), "fn matched("),
        ] {
            assert!(
                body_of(source, start).contains("engine_api::place_journal_entries("),
                "{call}: the journal the engine checks, removals included"
            );
        }
    }
}
