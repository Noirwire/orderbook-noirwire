//! The next layout's funding: the current funding rule, applied to a perp market, with
//! the funding index written to its risk row in the same instruction, and the scheduler's
//! task that applies it. Like the current layout's, it is refused while the exchange is
//! paused, and it reads no feature gate.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use ephemeral_rollups_sdk::consts::MAGIC_PROGRAM_ID;

use crate::errors::OrderbookError;
use crate::instructions::funding::{apply_funding, require_schedulable, schedule_task, Schedule};
use crate::layout::require_gate;
use crate::market::MarketAccounts;
use crate::risk::RiskTable;
use crate::state::{Exchange, BOOK_SEED, EXCHANGE_SEED, MARKET_SEED, PRICE_SEED};
use crate::v4::{refresh_row, RISK_SEED};

/// The accounts of `update_funding_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct UpdateFundingV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// `update_funding` on the next layout: the same rule, and the market's risk row takes the
/// funding index it leaves, in the same instruction, so a seat valued through the row
/// settles at it. Anyone may call, and so may the scheduler.
pub fn update_funding_v4(ctx: Context<UpdateFundingV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "update_funding_v4")?;
    let now = Clock::get()?.unix_timestamp;
    let mut loaded = MarketAccounts::load(
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    apply_funding(
        &accounts.exchange,
        &mut loaded,
        RiskTable::next_layout(),
        market_id,
        now,
    )?;
    refresh_row(&accounts.risk_page, market_id, now, |row| {
        loaded.mirror(row)
    })
}

/// The accounts of `schedule_funding_v4`: the admin, then those of `update_funding_v4`,
/// then the magic program.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ScheduleFundingV4<'info> {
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
    /// CHECK: Checked by the loader of `update_funding_v4` when the task runs; the page the
    /// market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// `schedule_funding` on the next layout: asks the rollup's scheduler to call
/// `update_funding_v4` on a perp market every `interval_ms`, `iterations` times. The admin
/// is the task's authority, the only key that can cancel it.
pub fn schedule_funding_v4(
    ctx: Context<ScheduleFundingV4>,
    market_id: u8,
    task_id: i64,
    interval_ms: i64,
    iterations: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "schedule_funding_v4")?;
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
            AccountMeta::new(accounts.risk_page.key(), false),
        ],
        data: anchor_lang::InstructionData::data(&crate::instruction::UpdateFundingV4 {
            market_id,
        }),
    };
    schedule_task(
        &accounts.admin.to_account_info(),
        tick,
        &[
            accounts.exchange.to_account_info(),
            accounts.market.to_account_info(),
            accounts.book.to_account_info(),
            accounts.price_feed.to_account_info(),
            accounts.risk_page.to_account_info(),
        ],
        &schedule,
    )
}
