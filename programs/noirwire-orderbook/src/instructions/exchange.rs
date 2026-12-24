use anchor_lang::prelude::*;
use ephemeral_rollups_sdk::anchor::{commit, delegate};
use ephemeral_rollups_sdk::cpi::DelegateConfig;
use ephemeral_rollups_sdk::ephem::{FoldableIntentBuilder, MagicIntentBundleBuilder};

use crate::custody::{
    associated_token_address, checked_custody, require_public_custody, require_sealed_custody,
};
use crate::errors::OrderbookError;
use crate::layout::require_gate;
use crate::program::NoirwireOrderbook;
use crate::program_data::{programdata_address, ProgramData};
use crate::state::{
    CustodyVisibility, Exchange, ExchangeSettings, ExchangeUpdate, QuoteGuard, TokenInfo,
    CUSTODY_SEED, EXCHANGE_SEED, LAYOUT_V3, TOKENS,
};
use crate::v4::clocks_saw_pause;

#[derive(Accounts)]
pub struct InitializeExchange<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(
        init,
        payer = admin,
        space = 8 + Exchange::INIT_SPACE,
        seeds = [EXCHANGE_SEED],
        bump
    )]
    pub exchange: Account<'info, Exchange>,
    #[account(
        constraint = programdata_address(&program)? == Some(program_data.key())
            @ OrderbookError::NotUpgradeAuthority
    )]
    pub program: Program<'info, NoirwireOrderbook>,
    #[account(
        constraint = program_data.upgrade_authority_address == Some(admin.key())
            @ OrderbookError::NotUpgradeAuthority
    )]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// Creates the exchange on Solana. Only the program's upgrade authority may,
/// so nobody can claim the one exchange address before the deployer does. A new exchange
/// has no seat an earlier build wrote, so it starts on the active layout.
pub fn initialize_exchange(
    ctx: Context<InitializeExchange>,
    settings: ExchangeSettings,
) -> Result<()> {
    let exchange = &mut ctx.accounts.exchange;
    exchange.bump = ctx.bumps.exchange;
    exchange.admin = ctx.accounts.admin.key();
    exchange.pending_admin = None;
    exchange.paused = false;
    exchange.tokens = [TokenInfo::default(); TOKENS];
    exchange.perp_markets = 0;
    exchange.seats_day = 0;
    exchange.seats_opened = 0;
    exchange.public_custody = 0;
    exchange.quote = QuoteGuard::unbound();
    exchange.seat_capacity = 0;
    exchange.layout = LAYOUT_V3;
    exchange.pause_changes = 0;
    exchange.pause_gap = 0;
    exchange.pause_changed_at = 0;
    settings.apply_to(exchange)
}

/// The admin and the exchange, for what only changes what the exchange
/// stores. Sent to wherever the exchange lives: the rollup while delegated.
#[derive(Accounts)]
pub struct AdministerExchange<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
}

pub fn update_exchange(ctx: Context<AdministerExchange>, settings: ExchangeUpdate) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "update_exchange")?;
    settings.apply_to(&mut ctx.accounts.exchange)
}

/// While paused, no order that opens risk is placed and no funding advances, and
/// cancels and withdrawals stay open. On the current layout no liquidation runs
/// either. On the next layout everything that only lowers risk still runs:
/// liquidations, shortfall covers and reconciles, and reduce-only orders
/// (docs/next-layout/02-money-margin-and-liquidation.md, M18). On the next layout each
/// change is recorded with its time, so no funding clock charges a paused second, and a
/// resume names the root record and every market extension after the two accounts and
/// waits for each running clock to have settled in the pause (`clocks_saw_pause`), so
/// what a clock charges never depends on when anyone settled it
/// (docs/next-layout/05-markets-risk-funding-and-sessions.md, 6.9).
pub fn set_paused(ctx: Context<AdministerExchange>, paused: bool) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_paused")?;
    let exchange = &mut ctx.accounts.exchange;
    if exchange.records_pause(paused) && !paused {
        clocks_saw_pause(exchange, ctx.remaining_accounts)?;
    }
    let now = if exchange.records_pause(paused) {
        Clock::get()?.unix_timestamp
    } else {
        exchange.pause_changed_at
    };
    exchange.set_paused_at(paused, now)
}

/// Offers the admin role to `nominee`, replacing any earlier offer. `None`
/// withdraws it. Nothing changes hands until the nominee accepts.
pub fn propose_admin(ctx: Context<AdministerExchange>, nominee: Option<Pubkey>) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "propose_admin")?;
    ctx.accounts.exchange.pending_admin = nominee;
    Ok(())
}

#[derive(Accounts)]
pub struct AcceptAdmin<'info> {
    pub nominee: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        constraint = exchange.pending_admin == Some(nominee.key()) @ OrderbookError::NotNominee
    )]
    pub exchange: Account<'info, Exchange>,
}

/// Makes the nominee the admin. The admin before it keeps nothing.
pub fn accept_admin(ctx: Context<AcceptAdmin>) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "accept_admin")?;
    let exchange = &mut ctx.accounts.exchange;
    exchange.admin = ctx.accounts.nominee.key();
    exchange.pending_admin = None;
    Ok(())
}

#[derive(Accounts)]
#[instruction(index: u8, mint: Pubkey, custody_nonce: u64)]
pub struct RegisterToken<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: The owner of this token's custody account, for the nonce the admin chose. It never holds data.
    #[account(seeds = [CUSTODY_SEED, &custody_nonce.to_le_bytes()], bump)]
    pub custody_authority: UncheckedAccount<'info>,
    /// CHECK: Read as an SPL token account in the handler.
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Its address, owner and contents are checked in the handler.
    pub custody_permission: UncheckedAccount<'info>,
}

/// Records a token's mint, its custody nonce and its custody token account at
/// `index`. The custody account must already exist inside the rollup, owned
/// by the custody authority of `custody_nonce`, so a deposit never credits a
/// seat for tokens that went nowhere. Its balance is sealed, so the sum of all
/// seats is not public, or public with no private permission at all, as
/// `visibility` says. Neither the token, its custody nor its visibility
/// changes once recorded, and a mint already recorded at another index keeps
/// the custody it has there. A deposit is limited by what the depositor holds
/// and by the fixed ceiling of `BALANCE_CAP` on custody, so a seat's own
/// balance limit stays out of any deposit's reach whatever the token's supply.
pub fn register_token(
    ctx: Context<RegisterToken>,
    index: u8,
    mint: Pubkey,
    custody_nonce: u64,
    visibility: CustodyVisibility,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "register_token")?;
    require!(usize::from(index) < TOKENS, OrderbookError::InvalidSettings);
    require!(mint != Pubkey::default(), OrderbookError::InvalidSettings);
    let custody_authority = accounts.custody_authority.key();
    let token = TokenInfo {
        mint,
        custody: associated_token_address(&custody_authority, &mint),
        custody_nonce,
        custody_bump: ctx.bumps.custody_authority,
    };
    checked_custody(&token, &custody_authority, &accounts.custody)?;
    match visibility {
        CustodyVisibility::Sealed => {
            require_sealed_custody(&custody_authority, &mint, &accounts.custody_permission)?
        }
        CustodyVisibility::Public => {
            require_public_custody(&custody_authority, &mint, &accounts.custody_permission)?
        }
    }
    let exchange = &mut ctx.accounts.exchange;
    let recorded = exchange.tokens[usize::from(index)];
    require!(
        !recorded.is_set()
            || (recorded == token && exchange.custody_visibility(index) == visibility),
        OrderbookError::InvalidSettings
    );
    exchange.require_one_custody_per_mint(&token)?;
    exchange.tokens[usize::from(index)] = token;
    if visibility == CustodyVisibility::Public {
        exchange.public_custody |= 1 << index;
    }
    Ok(())
}

#[delegate]
#[derive(Accounts)]
pub struct DelegateExchange<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    /// CHECK: The exchange PDA. Its seeds are checked here and again by the
    /// delegation call; its stored admin is compared in the handler. Left
    /// unchecked so Anchor does not write stale data back after ownership moves.
    #[account(mut, del, seeds = [EXCHANGE_SEED], bump)]
    pub exchange: UncheckedAccount<'info>,
}

/// Moves the exchange, with its balance, to the rollup run by `validator`.
pub fn delegate_exchange(ctx: Context<DelegateExchange>, validator: Pubkey) -> Result<()> {
    let accounts = &ctx.accounts;
    let stored = stored_exchange(&accounts.exchange)?;
    require_gate!(stored, "delegate_exchange")?;
    require_keys_eq!(stored.admin, accounts.admin.key(), OrderbookError::NotAdmin);
    accounts.delegate_exchange(
        &accounts.admin,
        &[EXCHANGE_SEED],
        DelegateConfig {
            validator: Some(validator),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn stored_exchange(exchange: &AccountInfo) -> Result<Exchange> {
    require_keys_eq!(
        *exchange.owner,
        crate::ID,
        ErrorCode::AccountOwnedByWrongProgram
    );
    let data = exchange.try_borrow_data()?;
    Exchange::try_deserialize(&mut &data[..])
}

#[commit]
#[derive(Accounts)]
pub struct UndelegateExchange<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
}

/// Sent to the rollup. Brings the exchange back to Solana with the balance it
/// has there. Everything it paid for stays in the rollup.
pub fn undelegate_exchange(ctx: Context<UndelegateExchange>) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "undelegate_exchange")?;
    MagicIntentBundleBuilder::new(
        ctx.accounts.admin.to_account_info(),
        ctx.accounts.magic_context.to_account_info(),
        ctx.accounts.magic_program.to_account_info(),
    )
    .commit_and_undelegate(&[ctx.accounts.exchange.to_account_info()])
    .build_and_invoke()?;
    Ok(())
}

#[derive(Accounts)]
pub struct WithdrawExchange<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
}

/// Pays the admin out of the exchange's balance, down to its own rent and no
/// further. Meant for the undelegated exchange on Solana: undelegate first.
///
/// The program owns the exchange, so it moves the lamports itself. The system
/// program would refuse to debit an account that carries data.
pub fn withdraw_exchange(ctx: Context<WithdrawExchange>, lamports: u64) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "withdraw_exchange")?;
    let exchange = ctx.accounts.exchange.to_account_info();
    let admin = ctx.accounts.admin.to_account_info();

    let rent = Rent::get()?.minimum_balance(exchange.data_len());
    let remaining = exchange
        .lamports()
        .checked_sub(lamports)
        .ok_or(OrderbookError::BelowRent)?;
    require!(remaining >= rent, OrderbookError::BelowRent);
    let paid = admin
        .lamports()
        .checked_add(lamports)
        .ok_or(OrderbookError::MathOverflow)?;

    **exchange.try_borrow_mut_lamports()? = remaining;
    **admin.try_borrow_mut_lamports()? = paid;
    Ok(())
}
