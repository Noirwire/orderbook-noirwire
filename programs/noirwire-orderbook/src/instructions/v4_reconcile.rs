//! The custody meter on the next layout
//! (docs/next-layout/02-money-margin-and-liquidation.md, 7, 10.7 and 11): what every flow
//! of the collateral token into or out of custody books, the admin's cap, and the
//! shortfall sweep. A scan reads the seat table a range at a time and, on the call that
//! reads the last seat, sets how much the recorded shortfall holds beyond every flat
//! seat's debt; one apply per risk page then takes it off, market 0 first. Anyone may
//! call the scan or the apply, and each only lowers a record, so neither reads a feature
//! bit or the pause flag.

use anchor_lang::prelude::*;
#[cfg(feature = "test-oracle")]
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::{
    apply_sweep, market_bit, page_markets, scan_shortfall, Meter, RiskRow, MARKET_IDS,
};

use crate::custody::checked_custody;
use crate::errors::{engine, OrderbookError};
use crate::instructions::treasury::{every_perp_market, reconcile};
use crate::instructions::v4_inbox::{read_cursor, CURSOR_SEED};
use crate::layout::require_gate;
#[cfg(feature = "test-oracle")]
use crate::loader::finalize;
use crate::loader::{
    is_unready, load, load_market_mut, load_mut, load_next_ledger, load_next_ledger_mut,
    stated_market_id, Scope,
};
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::state::{Exchange, MarketData, RollupAccount, EXCHANGE_SEED, LEDGER_SEED};
#[cfg(feature = "test-oracle")]
use crate::v4::create_account;
use crate::v4::{read_rows, refresh_row, Root4Data, RISK_SEED, ROOT4_SEED};

pub const METER_SEED: &[u8] = b"meter";

impl RollupAccount for Meter {
    const TAG: [u8; 8] = *b"nwmeter_";
    const SEED: &'static [u8] = METER_SEED;
}

const _: () = assert!(Meter::LEN == 88);

/// File 02 7.3: books an inflow of `amount` of the token at `token_index` into custody.
/// Only the collateral token is metered; any other changes nothing. One that would book
/// past the cap is `CustodyCapReached`.
pub(crate) fn book_inflow(
    exchange: &Exchange,
    meter: &AccountInfo,
    token_index: u8,
    amount: u64,
) -> Result<()> {
    if token_index != exchange.collateral_token {
        return Ok(());
    }
    load_mut::<Meter>(meter, Scope::Global)?
        .book_inflow(amount)
        .map_err(engine)
}

/// `book_inflow` for collateral paid to the insurance seat, which may pass the cap by
/// what that seat owed before it.
pub(crate) fn book_insurance(meter: &AccountInfo, amount: u64, debt: u64) -> Result<()> {
    load_mut::<Meter>(meter, Scope::Global)?
        .book_insurance(amount, debt)
        .map_err(engine)
}

/// File 02 M2: what covers the meter before an outflow of the token at `token_index`:
/// `custody`'s balance, checked against the exchange's record of it, plus the cursor's
/// unswept credit. None for a token the meter does not book, whose custody is not read.
pub(crate) fn coverage(
    exchange: &Exchange,
    custody: &AccountInfo,
    cursor: &AccountInfo,
    token_index: u8,
) -> Result<Option<u128>> {
    if token_index != exchange.collateral_token {
        return Ok(None);
    }
    let token = exchange.token(token_index)?;
    let held = checked_custody(token, &token.custody_authority()?, custody)?.amount;
    let unswept = read_cursor(cursor)?.unswept();
    Ok(Some(u128::from(held) + u128::from(unswept)))
}

/// File 02 7.3 and M2: books an outflow of `amount` out of custody against `covered`, what
/// `coverage` read before it paid; refused with `CustodyShort` while that is below what the
/// meter books. Only the collateral token is metered: `covered` is None for any other.
pub(crate) fn book_outflow(meter: &AccountInfo, amount: u64, covered: Option<u128>) -> Result<()> {
    let Some(covered) = covered else {
        return Ok(());
    };
    load_mut::<Meter>(meter, Scope::Global)?
        .book_covered_outflow(amount, covered)
        .map_err(engine)
}

/// The accounts of `set_custody_cap_v4`: the exchange admin, the meter, and the custody
/// and cursor that together show what covers the meter.
#[derive(Accounts)]
pub struct SetCustodyCapV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: its cap and stage.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody, checked against the exchange's record of it.
    pub custody: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [CURSOR_SEED], bump)]
    pub cursor: UncheckedAccount<'info>,
}

/// File 02 7.2: the admin sets the custody cap and its stage. Behind no gate bit, so the
/// cap can always be lowered. Refused for a cap above `MAX_CUSTODY_CAP` or a stage that
/// is neither the meter's nor the next (`CustodyCapInvalid`), a cap below what the meter
/// books (`CustodyCapBelowBooked`), and a cap rise while custody's balance and the
/// cursor's unswept credit together hold less than it books (`CustodyShort`).
pub fn set_custody_cap_v4(ctx: Context<SetCustodyCapV4>, cap: u64, stage: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_custody_cap_v4")?;
    load::<Root4Data>(&accounts.root4, Scope::Global)?;
    let exchange = &accounts.exchange;
    let token = exchange.token(exchange.collateral_token)?;
    let custody = checked_custody(token, &token.custody_authority()?, &accounts.custody)?.amount;
    let unswept = read_cursor(&accounts.cursor)?.unswept();
    let covered = u128::from(custody) + u128::from(unswept);
    load_mut::<Meter>(&accounts.meter, Scope::Global)?
        .set_cap(cap, stage, covered)
        .map_err(engine)
}

/// The accounts of `reconcile_scan_v4`. The remaining accounts are exactly the risk pages
/// that hold the rows of the perp markets the root record names, by rising page number,
/// then, once the root record turns the pool on, the sidecar and all eight pool pages,
/// writable, so every seat is read whole.
#[derive(Accounts)]
pub struct ReconcileScanV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the sweep fields of its header.
    #[account(mut, seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the sweep it holds.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
}

/// Reads the next `count` seats, 1 to `SCAN_SEATS_PER_CALL`, of the sweep every reconcile
/// form shares. The call that reads the last seat sets the meter's sweep: what the perp
/// markets record, read from their rows, beyond what flat seats owe. While a sweep is
/// pending at the current `debt_epoch` every scan is `SweepPending`.
pub fn reconcile_scan_v4(ctx: Context<ReconcileScanV4>, count: u16) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reconcile_scan_v4")?;
    let (created_mask, perp_mask, home_pages) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (root.created_mask, root.perp_mask, root.home_pages)
    };
    let (pages, pool_accounts) = split_remaining(ctx.remaining_accounts, home_pages);
    let recorded = recorded_shortfall(pages, created_mask, perp_mask)?;
    let mut meter = load_mut::<Meter>(&accounts.meter, Scope::Global)?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger.seats.len())?;
    let overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    scan_shortfall(
        &mut ledger.engine(),
        &mut meter,
        overflow.as_ref(),
        perp_mask,
        recorded,
        count,
    )
    .map_err(engine)?;
    Ok(())
}

/// The sum, saturating, of the shortfall every perp market of `perp_mask` records, read
/// from its risk row: every instruction that changes a market's record rewrites its row in
/// the same instruction, so the two agree.
fn recorded_shortfall(pages: &[AccountInfo], created_mask: u64, perp_mask: u64) -> Result<u64> {
    let rows = read_rows(pages, created_mask, perp_mask, perp_mask)?;
    let mut recorded = 0u64;
    for market_id in (0u8..=u8::MAX).take(MARKET_IDS) {
        if market_bit(market_id).is_some_and(|bit| perp_mask & bit != 0) {
            let row = rows.get(market_id).map_err(engine)?;
            recorded = recorded.saturating_add(row.uncovered_shortfall);
        }
    }
    Ok(recorded)
}

/// The accounts of `reconcile_apply_v4`: the risk page the pending sweep goes to next,
/// writable. The remaining accounts are every perp market of that page the root record
/// names, by rising id and writable.
#[derive(Accounts)]
#[instruction(page: u8)]
pub struct ReconcileApplyV4<'info> {
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Read for its debt epoch.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written: the sweep it holds.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: Checked by `refresh_row` against its seeds, tag, size and readiness. Written: the rows of the markets whose record falls.
    #[account(mut, seeds = [RISK_SEED, &[page]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// Applies the pending sweep to risk page `page`, the one `sweep_next` names: each perp
/// market of the page, by rising id, records what it held less what the sweep has left,
/// at most all of it, and its row takes the record in the same instruction. A sweep that a
/// recorded debt or a lowering by another reconcile form has made stale is cleared and
/// lowers nothing. A market `finalize_market` has not yet marked ready is named like the
/// others and passed over: it records nothing.
pub fn reconcile_apply_v4(ctx: Context<ReconcileApplyV4>, page: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "reconcile_apply_v4")?;
    let (perp_mask, stamp) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        (root.perp_mask, root.page_stamp())
    };
    let on_page = perp_mask & page_markets(page).map_err(engine)?;
    let (finished, markets) = finished_on_page(on_page, ctx.remaining_accounts)?;
    let debt_epoch = load_next_ledger(&accounts.exchange, &accounts.ledger)?
        .header
        .debt_epoch;
    let records: Vec<(u8, u64)> = {
        let mut meter = load_mut::<Meter>(&accounts.meter, Scope::Global)?;
        let mut loaded = every_perp_market(finished, &markets, load_market_mut::<MarketData>)?;
        let sweeping = (perp_mask & !on_page) | finished;
        reconcile(&mut loaded, |params| {
            apply_sweep(&mut meter, debt_epoch, sweeping, page, params)
        })?;
        loaded
            .iter()
            .map(|market| (market.params.market_id, market.params.uncovered_shortfall))
            .collect()
    };
    let now = Clock::get()?.unix_timestamp;
    for (market_id, recorded) in records {
        refresh_row(&accounts.risk_page, market_id, now, stamp, |row| {
            Ok(RiskRow {
                uncovered_shortfall: recorded,
                ..row
            })
        })?;
    }
    Ok(())
}

/// `named` as every perp market of `on_page`, by rising id, each once and checked like any
/// market account but for its readiness, with the ones not yet finalized set aside. Returns
/// the finished markets' mask and accounts.
fn finished_on_page<'info>(
    on_page: u64,
    named: &[AccountInfo<'info>],
) -> Result<(u64, Vec<AccountInfo<'info>>)> {
    let mut seen = 0u64;
    let mut finished_mask = 0u64;
    let mut finished = Vec::with_capacity(named.len());
    for account in named {
        let market_id = stated_market_id(account)?;
        let bit = market_bit(market_id)
            .filter(|bit| on_page & bit != 0 && seen < *bit)
            .ok_or(OrderbookError::MalformedRemainingAccounts)?;
        seen |= bit;
        if is_unready::<MarketData>(account, Scope::Market(market_id))? {
            continue;
        }
        finished_mask |= bit;
        finished.push(account.clone());
    }
    require!(seen == on_page, OrderbookError::MarketDataMissing);
    Ok((finished_mask, finished))
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
pub struct DevMeterV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [METER_SEED], bump)]
    pub meter: UncheckedAccount<'info>,
    /// CHECK: The collateral token's custody, checked against the exchange's record of it.
    pub custody: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The test seam that stands in for the migration, which creates the custody meter with
/// what the seats are owed at activation. Admin only, on the next layout: creates the
/// meter with `cap`, booking what collateral custody holds now as its baseline and high
/// water mark, paid by the exchange. A cap below that is `CustodyCapBelowBooked`; a meter
/// that exists is `AccountExists`.
#[cfg(feature = "test-oracle")]
pub fn dev_meter_v4(ctx: Context<DevMeterV4>, cap: u64) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_meter_v4")?;
    let exchange = &accounts.exchange;
    let token = exchange.token(exchange.collateral_token)?;
    let held = checked_custody(token, &token.custody_authority()?, &accounts.custody)?.amount;
    require!(cap >= held, OrderbookError::CustodyCapBelowBooked);
    create_account::<Meter>(
        &accounts.exchange,
        &accounts.meter,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.meter,
    )?;
    finalize::<Meter>(&accounts.meter, Scope::Global, |meter| {
        meter.cap = cap;
        meter.booked = held;
        meter.baseline = held;
        meter.high_water = held;
        Ok(())
    })
}
