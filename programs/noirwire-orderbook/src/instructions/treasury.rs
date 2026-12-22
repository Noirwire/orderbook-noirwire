use core::ops::Deref;

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    collect_fees as engine_collect, cover_shortfall as engine_cover,
    cover_shortfall_range as engine_cover_range, move_fees_to_insurance as engine_move,
    reconcile_shortfall as engine_reconcile, resume_market as engine_resume, MarketParams,
    KIND_PERP,
};

use crate::custody::{custody_leg, token_account, transfer_out};
use crate::errors::{engine, OrderbookError};
use crate::instructions::trader::AssetKind;
use crate::layout::require_gate;
use crate::loader::{load_ledger_mut, load_market_mut, load_market_ref, load_mut, Scope};
use crate::state::{Exchange, MarketData, EXCHANGE_SEED, LEDGER_SEED, MARKET_SEED};

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct CoverShortfall<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
}

/// RULES 8.6: anyone may ask the insurance seat to cover a flat seat's negative
/// collateral, down to what the market has recorded. A seat that does not
/// qualify changes nothing, so the call says nothing about it.
pub fn cover_shortfall(ctx: Context<CoverShortfall>, market_id: u8, seat: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cover_shortfall")?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut market = load_mut::<MarketData>(&accounts.market, Scope::Market(market_id))?;
    let mut seats = ledger.engine();
    engine_cover(&mut seats, &mut market.params, seat).map_err(engine)?;
    Ok(())
}

/// RULES 8.6: `cover_shortfall` for each seat of `start..start + count` that exists,
/// so a keeper can cover a table of thousands in calls that fit the compute limit.
/// The accounts are `cover_shortfall`'s. A seat that does not qualify changes nothing,
/// and the call returns nothing, so it says nothing about any seat.
pub fn cover_shortfall_range(
    ctx: Context<CoverShortfall>,
    market_id: u8,
    start: u32,
    count: u16,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "cover_shortfall_range")?;
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut market = load_mut::<MarketData>(&accounts.market, Scope::Market(market_id))?;
    let mut seats = ledger.engine();
    engine_cover_range(&mut seats, &mut market.params, start, count).map_err(engine)?;
    Ok(())
}

#[derive(Accounts)]
pub struct ReconcileShortfall<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the sweep fields of its header.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
}

/// The remaining accounts as every perp market the exchange has, by rising
/// id, each checked like any market account. A market left out is refused,
/// so nothing is decided against a partial picture.
fn every_perp_market<'a, 'info, M: Deref<Target = MarketData>>(
    exchange: &Exchange,
    remaining: &'a [AccountInfo<'info>],
    load_market: impl Fn(&'a AccountInfo<'info>) -> Result<(u8, M)>,
) -> Result<Vec<M>> {
    let mut loaded = Vec::with_capacity(remaining.len());
    let mut seen: u8 = 0;
    for account in remaining {
        let (market_id, market) = load_market(account)?;
        require!(
            market.params.kind == KIND_PERP && market_id as usize >= loaded.len(),
            OrderbookError::MalformedRemainingAccounts
        );
        require!(
            seen >> market_id == 0,
            OrderbookError::MalformedRemainingAccounts
        );
        seen |= 1 << market_id;
        loaded.push(market);
    }
    require!(
        seen == exchange.perp_markets,
        OrderbookError::MarketDataMissing
    );
    Ok(loaded)
}

/// RULES 8.6: anyone may lower the markets' recorded shortfalls to what flat
/// seats still owe, after a debtor repaid by deposit. The remaining accounts
/// are every perp market the exchange has, by rising id, so a record can
/// never be lowered against a partial picture. Reads the next `count` seats of the
/// table, so a call is sent as often as the table needs, and the records change on the
/// call that reads the last seat.
pub fn reconcile_shortfall(ctx: Context<ReconcileShortfall>, count: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reconcile_shortfall")?;
    let mut loaded = every_perp_market(
        &accounts.exchange,
        ctx.remaining_accounts,
        load_market_mut::<MarketData>,
    )?;
    let mut params: Vec<MarketParams> = loaded.iter().map(|market| market.params).collect();
    let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut seats = ledger.engine();
    engine_reconcile(&mut seats, &mut params, count).map_err(engine)?;
    for (market, after) in loaded.iter_mut().zip(params) {
        market.params.uncovered_shortfall = after.uncovered_shortfall;
    }
    Ok(())
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ResumeMarket<'info> {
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
}

/// RULES 8.6 and 9: returns a market to normal status, only while no market
/// records a shortfall. The remaining accounts are every perp market the
/// exchange has, by rising id, the one resumed included when it is a perp.
/// They are read and let go before the resumed market is written. Security: a market whose
/// reserved bytes are not zero still holds the earlier build's liquidation age, which only
/// `set_price_source_v2` clears, so it has not been rebound to the oracle and is refused
/// with `MarketNotRebound`.
pub fn resume_market(ctx: Context<ResumeMarket>, market_id: u8) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "resume_market")?;
    let markets: Vec<MarketParams> = every_perp_market(
        &ctx.accounts.exchange,
        ctx.remaining_accounts,
        load_market_ref::<MarketData>,
    )?
    .iter()
    .map(|market| market.params)
    .collect();
    let mut market = load_mut::<MarketData>(&ctx.accounts.market, Scope::Market(market_id))?;
    resume(&mut market, &markets)
}

/// What `resume_market` writes to a market once `markets`, the parameters of every perp
/// market, are known.
pub(crate) fn resume(market: &mut MarketData, markets: &[MarketParams]) -> Result<()> {
    require!(
        market.params._reserved == [0; 8],
        OrderbookError::MarketNotRebound
    );
    engine_resume(&mut market.params, markets).map_err(engine)
}

#[derive(Accounts)]
pub struct MoveFees<'info> {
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
}

/// RULES 12a: collected perp fees go from the fee seat to the insurance seat.
/// Nothing leaves custody.
pub fn move_fees_to_insurance(ctx: Context<MoveFees>, amount: u64) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "move_fees_to_insurance")?;
    let mut ledger = load_ledger_mut(&ctx.accounts.exchange, &ctx.accounts.ledger)?;
    let mut seats = ledger.engine();
    engine_move(&mut seats, amount).map_err(engine)
}

#[derive(Accounts)]
pub struct CollectFees<'info> {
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
    /// CHECK: Read as an SPL token account of the registered mint, never a custody account; the admin chooses it.
    #[account(mut)]
    pub to: UncheckedAccount<'info>,
    /// CHECK: Must be the SPL Token program.
    pub token_program: UncheckedAccount<'info>,
}

/// RULES 12a and 11: the admin takes collected fees out of the fee seat and
/// custody in one instruction, to a token account of the admin's choosing
/// that is not a custody account.
/// RULES 6: the remaining accounts are every perp market the exchange has, by
/// rising id, and collateral is refused while any of them records a shortfall.
pub fn collect_fees(ctx: Context<CollectFees>, asset: AssetKind, amount: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "collect_fees")?;
    let (token_index, pool) = asset.resolve(&accounts.exchange);
    let token = custody_leg(
        &accounts.exchange,
        token_index,
        &accounts.custody_authority,
        &accounts.custody,
        &accounts.token_program,
    )?;
    accounts.exchange.require_not_custody(accounts.to.key)?;
    let to = token_account(&accounts.to)?;
    require_keys_eq!(to.mint, token.mint, OrderbookError::WrongMint);
    let markets: Vec<MarketParams> = every_perp_market(
        &accounts.exchange,
        ctx.remaining_accounts,
        load_market_ref::<MarketData>,
    )?
    .iter()
    .map(|market| market.params)
    .collect();
    {
        let mut ledger = load_ledger_mut(&accounts.exchange, &accounts.ledger)?;
        let mut seats = ledger.engine();
        engine_collect(&mut seats, &markets, pool, amount).map_err(engine)?;
    }
    transfer_out(
        &accounts.custody,
        &accounts.to,
        &accounts.custody_authority,
        token,
        amount,
    )
}
