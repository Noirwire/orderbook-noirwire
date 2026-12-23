use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke;
use ephemeral_rollups_sdk::consts::MAGIC_PROGRAM_ID;
use magicblock_magic_program_api::args::ScheduleTaskArgs;
use magicblock_magic_program_api::instruction::MagicBlockInstruction;
use noirwire_orderbook_engine::{update_funding as engine_update, KIND_PERP};

use crate::errors::{engine, OrderbookError};
use crate::layout::require_gate;
use crate::loader::{load, Scope};
use crate::market::{env, MarketAccounts};
use crate::risk::RiskTable;
use crate::state::{Exchange, MarketData, BOOK_SEED, EXCHANGE_SEED, MARKET_SEED, PRICE_SEED};

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct UpdateFunding<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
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

/// RULES 7: anyone may call, and so may the scheduler. Does nothing, and
/// succeeds, inside the funding interval, while the price source is not
/// healthy, or while the price is missing or stale. The price feed's last
/// incident says whether the interval is discarded.
pub fn update_funding(ctx: Context<UpdateFunding>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "update_funding")?;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    apply_funding(
        &accounts.exchange,
        &mut loaded,
        RiskTable::new(),
        market_id,
        Clock::get()?.unix_timestamp,
    )
}

/// RULES 7 through the engine, on a market's loaded accounts, whichever layout it runs
/// under; `risk` is that layout's empty table. The exchange's pause refuses it with
/// `ExchangePaused`.
pub(crate) fn apply_funding(
    exchange: &Exchange,
    loaded: &mut MarketAccounts,
    mut risk: RiskTable,
    market_id: u8,
    now: i64,
) -> Result<()> {
    let incident = loaded.incident();
    risk.set(market_id, loaded.risk())?;
    let env = env(exchange, now, &risk.markets);
    engine_update(&mut loaded.as_engine(), &incident, &env).map_err(engine)?;
    Ok(())
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ScheduleFunding<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Asks the rollup's scheduler to call `update_funding` on a perp market every
/// `interval_ms`, `iterations` times. The admin is the task's authority, the
/// only key that can cancel it.
pub fn schedule_funding(
    ctx: Context<ScheduleFunding>,
    market_id: u8,
    task_id: i64,
    interval_ms: i64,
    iterations: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "schedule_funding")?;
    let schedule = Schedule {
        task_id,
        interval_ms,
        iterations,
    };
    require_schedulable(&accounts.market, market_id, &schedule)?;
    let tick = Instruction {
        program_id: crate::ID,
        accounts: vec![
            AccountMeta::new_readonly(accounts.exchange.key(), false),
            AccountMeta::new(accounts.market.key(), false),
            AccountMeta::new(accounts.book.key(), false),
            AccountMeta::new_readonly(accounts.price_feed.key(), false),
        ],
        data: anchor_lang::InstructionData::data(&crate::instruction::UpdateFunding { market_id }),
    };
    schedule_task(
        &accounts.admin.to_account_info(),
        tick,
        &[
            accounts.exchange.to_account_info(),
            accounts.market.to_account_info(),
            accounts.book.to_account_info(),
            accounts.price_feed.to_account_info(),
        ],
        &schedule,
    )
}

/// When the scheduler runs a funding task: every `interval_ms`, `iterations` times.
pub(crate) struct Schedule {
    pub task_id: i64,
    pub interval_ms: i64,
    pub iterations: i64,
}

/// Refuses a schedule that never runs, and a market that is not a perp.
pub(crate) fn require_schedulable(
    market: &AccountInfo,
    market_id: u8,
    schedule: &Schedule,
) -> Result<()> {
    require!(
        schedule.interval_ms > 0 && schedule.iterations > 0,
        OrderbookError::InvalidSchedule
    );
    let market = load::<MarketData>(market, Scope::Market(market_id))?;
    require!(
        market.params.kind == KIND_PERP,
        OrderbookError::NotPerpMarket
    );
    Ok(())
}

/// Asks the rollup's scheduler to send `tick` on `schedule`, with `admin` as the task's
/// authority, the only key that can cancel it. `accounts` are the tick's, in its order.
pub(crate) fn schedule_task<'info>(
    admin: &AccountInfo<'info>,
    tick: Instruction,
    accounts: &[AccountInfo<'info>],
    schedule: &Schedule,
) -> Result<()> {
    let metas = core::iter::once(AccountMeta::new(*admin.key, true))
        .chain(tick.accounts.iter().cloned())
        .collect();
    let task = Instruction::new_with_bincode(
        MAGIC_PROGRAM_ID,
        &MagicBlockInstruction::ScheduleTask(ScheduleTaskArgs {
            task_id: schedule.task_id,
            execution_interval_millis: schedule.interval_ms,
            iterations: schedule.iterations,
            instructions: vec![tick],
        }),
        metas,
    );
    let infos: Vec<AccountInfo<'info>> = core::iter::once(admin.clone())
        .chain(accounts.iter().cloned())
        .collect();
    invoke(&task, &infos)?;
    Ok(())
}
