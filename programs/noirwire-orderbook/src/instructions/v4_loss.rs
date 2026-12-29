//! The next layout's loss bounds (`docs/next-layout/08-loss-bounds.md`, 3 to 6): the
//! rules a liquidation, a cover, a withdrawal and a deposit read from the root record's
//! gates, what they record in the risk rows and the sidecar, and the admin's two settings.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    group_of, group_room, market_bit, principal_after_deposit, principal_after_withdrawal,
    principal_of, set_principal, spent_by_group, DebtMarks, Hold, LossRules, LossTally,
    PlannedGaps, ProfitWait, RiskRow, Seat, GROUPS, MARKET_IDS, NO_GROUP, STATUS_PAUSED,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::trader::AssetKind;
use crate::instructions::v4_liquidation::with_shortfall;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_view_mut, Scope};
use crate::pool::{read_sidecar, seats_of, sidecar_rows, sidecar_rows_mut};
use crate::state::{Exchange, ViewData, EXCHANGE_SEED};
use crate::v4::{
    each_row, refresh_row, Root4Data, GROUP_CAPS, HOUSE_FIRST, PROFIT_WAIT, RISK_SEED, ROOT4_SEED,
    SESSIONS,
};
use crate::view::seated_index;

/// The longest profit wait the admin may set: seven days.
pub const MAX_PROFIT_WAIT: u32 = 7 * 24 * 3_600;
/// The shortest profit wait that applies: a setting below it waits this long, so profit
/// never leaves the moment the last market settles.
pub const MIN_PROFIT_WAIT: u32 = 3_600;
/// The shortest dead feed limit the admin may set: one hour.
pub const MIN_DEAD_AFTER: u32 = 3_600;
/// The longest dead feed limit the admin may set: seven days.
pub const MAX_DEAD_AFTER: u32 = 7 * 24 * 3_600;

/// What a liquidation did under the loss rules, which its market's row records.
#[derive(Clone, Copy, Default)]
pub struct LiquidationLoss {
    pub tally: LossTally,
    /// The call recorded a shortfall while the group cap applied.
    pub capped: bool,
}

impl LiquidationLoss {
    /// The markets whose rows the call marks for a debt (08, 4.5).
    pub(crate) fn debt_marks(&self) -> DebtMarks {
        DebtMarks {
            debt_waits: self.tally.debt_waits,
            owing: self.tally.owing,
        }
    }
}

/// The loss rules of a liquidation of `market_id`: with `GROUP_CAPS`, the room of the
/// market's group from every perp market's row in `pages` and the insurance seat's
/// collateral, the paused markets, and a settling mark may act; with `PROFIT_WAIT` as
/// well, each group's planned gap and markets, by which a takeover marks a debt it leaves
/// on closed markets (`docs/next-layout/08-loss-bounds.md`, 4.5); with `HOUSE_FIRST`, the
/// house seat.
pub(crate) fn liquidation_rules(
    root: &Root4Data,
    pages: &[AccountInfo],
    market_id: u8,
    insurance: i64,
) -> Result<LossRules> {
    let mut rules = LossRules::default();
    if root.require_open(GROUP_CAPS).is_ok() {
        let mut spends = [(0u8, 0u64); MARKET_IDS];
        let mut group = None;
        let mut paused = 0u64;
        let mut groups = [0u64; GROUPS];
        let traded = market_bit(market_id).unwrap_or(0);
        each_row(
            pages,
            root.created_mask,
            root.perp_mask,
            traded,
            |id, row| {
                if let Some(slot) = spends.get_mut(usize::from(id)) {
                    *slot = (row.asset_class, row.insurance_spent);
                }
                let row_group = group_of(row.asset_class)?;
                if let Some(markets) = groups.get_mut(row_group) {
                    *markets |= market_bit(id).unwrap_or(0);
                }
                if id == market_id {
                    group = Some(row_group);
                }
                if row.status == STATUS_PAUSED {
                    paused |= market_bit(id).unwrap_or(0);
                }
                Ok(())
            },
        )?;
        rules.paused = paused;
        let group = group.ok_or(engine(
            noirwire_orderbook_engine::EngineError::RiskRowMissing,
        ))?;
        let perps = (0..MARKET_IDS).filter(|id| root.perp_mask >> id & 1 == 1);
        let spent =
            spent_by_group(perps.filter_map(|id| spends.get(id).copied())).map_err(engine)?;
        let room = group_room(&root.sizing(), group, insurance, &spent).map_err(engine)?;
        rules.insurance_room = Some(room);
        rules.settling = true;
        if root.require_open(PROFIT_WAIT).is_ok() {
            rules.debt_marks = Some(PlannedGaps {
                gap_bps: root.gap_bps,
                markets: groups,
            });
        }
    }
    if root.require_open(HOUSE_FIRST).is_ok() {
        rules.house = root.house().seat_plus_one.checked_sub(1);
    }
    Ok(rules)
}

/// Adds a liquidation's insurance spend to its market's row and marks a shortfall it
/// recorded under the cap, after the row was mirrored from the market's accounts.
pub(crate) fn record_liquidation(
    page: &AccountInfo,
    market_id: u8,
    now: i64,
    loss: &LiquidationLoss,
) -> Result<()> {
    if loss.tally.insurance_spent == 0 && !loss.capped {
        return Ok(());
    }
    refresh_row(page, market_id, now, |row| {
        let spent = row
            .insurance_spent
            .checked_add(loss.tally.insurance_spent)
            .ok_or(OrderbookError::MathOverflow)?;
        Ok(RiskRow {
            insurance_spent: spent,
            loss_capped: u8::from(loss.capped || row.loss_capped != 0),
            ..row
        })
    })
}

/// The insurance room of a cover of `market_id`: none while its row holds no shortfall
/// recorded under the cap, else nothing, so the fee seat alone pays it until the admin
/// clears the mark (`clear_insurance_spent_v4`).
pub(crate) fn cover_room(page: &AccountInfo, market_id: u8) -> Result<Option<u64>> {
    let mut capped = false;
    refresh_row(page, market_id, 0, |row| {
        capped = row.loss_capped != 0;
        Ok(row)
    })?;
    Ok(capped.then_some(0))
}

/// A cover's lowered record and its insurance spend in the market's row; the mark of a
/// capped shortfall goes once the record is paid.
pub(crate) fn record_cover(
    page: &AccountInfo,
    market_id: u8,
    now: i64,
    recorded: u64,
    insurance_spent: u64,
) -> Result<()> {
    refresh_row(page, market_id, now, |row| {
        let spent = row
            .insurance_spent
            .checked_add(insurance_spent)
            .ok_or(OrderbookError::MathOverflow)?;
        Ok(RiskRow {
            insurance_spent: spent,
            ..with_shortfall(row, recorded)
        })
    })
}

/// The hold of a withdrawal (`noirwire_orderbook_engine::Hold`) and the seat whose
/// principal it writes back, once the pool is on.
pub(crate) struct WithdrawLoss {
    groups: [u8; MARKET_IDS],
    gap_bps: [u16; GROUPS],
    scoped: bool,
    wait: Option<ProfitWait>,
    seat: Option<u32>,
}

/// Whether payments keep the principal (08, 4.1): from the moment the pool is on, which
/// the census turns on with every principal seeded, whatever the loss bits, so the
/// principal is true whenever `PROFIT_WAIT` is set.
fn keeps_principal(root: &Root4Data) -> bool {
    root.home_pages != 0
}

/// The wait `PROFIT_WAIT` applies: the setting, never below `MIN_PROFIT_WAIT`.
fn profit_wait_of(root: &Root4Data) -> u32 {
    root.profit_wait.max(MIN_PROFIT_WAIT)
}

/// The seat a view holds, the view loaded at the address its stated owner derives.
fn seat_of_view(exchange: &Exchange, ledger: &AccountInfo, view: &AccountInfo) -> Result<u32> {
    let view = load_view_mut(view)?;
    let ledger = crate::loader::load_next_ledger_mut(exchange, ledger)?;
    seated_index(&view, &ledger.seats)
}

impl WithdrawLoss {
    pub(crate) fn hold(&self) -> Hold<'_> {
        Hold {
            groups: &self.groups,
            gap_bps: self.gap_bps,
            scoped: self.scoped,
            profit_wait: self.wait,
            ..Hold::default()
        }
    }
}

/// The hold of a withdrawal: the current one while `GROUP_CAPS` is clear; else scoped by
/// the perp rows' groups in `pages`, and with `PROFIT_WAIT` the profit wait from the
/// seat's principal, which the sidecar holds. Only a collateral withdrawal, or one that
/// gives the seat back, writes the principal back, so only they need the sidecar writable
/// (`after_payout`). While `SESSIONS` is set the groups and the root record's planned gaps
/// are read whatever the caps, so a closed market's leg is valued across its group's gap
/// (`docs/next-layout/05-markets-risk-funding-and-sessions.md`, 7.5). Once the pool is on
/// the seat's principal is read whatever the bits, for the withdrawal to lower it. A row
/// unsettled at `now`, a debt marked on it or an `owing` mark while its mark may not act
/// among the rest (08, 4.5), is seen unsettled now and to the end of time, so profit
/// waits for as long as it stays so.
#[allow(clippy::too_many_arguments)]
pub(crate) fn withdraw_loss(
    root: &Root4Data,
    pages: &[AccountInfo],
    sidecar: &AccountInfo,
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &AccountInfo,
    owner: &Pubkey,
    now: i64,
) -> Result<WithdrawLoss> {
    let mut loss = WithdrawLoss {
        groups: [NO_GROUP; MARKET_IDS],
        gap_bps: [0; GROUPS],
        scoped: false,
        wait: None,
        seat: None,
    };
    let mut principal = 0;
    if keeps_principal(root) {
        let seat = {
            let view = load::<ViewData>(view, Scope::Owner(owner))?;
            let ledger = crate::loader::load_next_ledger_mut(exchange, ledger)?;
            seated_index(&view, &ledger.seats)?
        };
        let data = read_sidecar(sidecar, seats_of(ledger)?)?;
        principal = principal_of(sidecar_rows(&data)?, seat).map_err(engine)?;
        loss.seat = Some(seat);
    }
    let caps = root.require_open(GROUP_CAPS).is_ok();
    if !caps && root.require_open(SESSIONS).is_err() {
        return Ok(loss);
    }
    loss.gap_bps = root.gap_bps;
    let mut last_unsettled = 0i64;
    let groups = &mut loss.groups;
    each_row(pages, root.created_mask, root.perp_mask, 0, |id, row| {
        if let Some(slot) = groups.get_mut(usize::from(id)) {
            *slot = u8::try_from(group_of(row.asset_class)?).unwrap_or(NO_GROUP);
        }
        let seen = if row.is_unsettled_at(now) {
            i64::MAX
        } else {
            row.settled_at
        };
        last_unsettled = last_unsettled.max(seen);
        Ok(())
    })?;
    if !caps {
        return Ok(loss);
    }
    loss.scoped = true;
    if root.require_open(PROFIT_WAIT).is_err() {
        return Ok(loss);
    }
    loss.wait = Some(ProfitWait {
        principal,
        wait: profit_wait_of(root),
        last_unsettled,
    });
    Ok(loss)
}

/// Writes seat `seat`'s principal after a payment: `deposited` paid in or else paid out,
/// `amount` of it, reading the seat's collateral once it was made.
pub(crate) fn write_principal(
    sidecar: &AccountInfo,
    exchange: &Exchange,
    ledger: &AccountInfo,
    seat: u32,
    amount: u64,
    deposited: bool,
) -> Result<()> {
    let after = collateral_of(exchange, ledger, seat)?;
    rewrite_principal(sidecar, ledger, seat, |principal| {
        let signed = i64::try_from(amount).map_err(|_| OrderbookError::MathOverflow)?;
        Ok(if deposited {
            let before = after
                .checked_sub(signed)
                .ok_or(OrderbookError::MathOverflow)?;
            principal_after_deposit(principal, before, amount)
        } else {
            let before = after
                .checked_add(signed)
                .ok_or(OrderbookError::MathOverflow)?;
            principal_after_withdrawal(principal, before, amount)
        })
    })
}

/// Replaces seat `seat`'s principal in the sidecar with `next` of it.
fn rewrite_principal(
    sidecar: &AccountInfo,
    ledger: &AccountInfo,
    seat: u32,
    next: impl FnOnce(u64) -> Result<u64>,
) -> Result<()> {
    drop(read_sidecar(sidecar, seats_of(ledger)?)?);
    let mut data = sidecar.try_borrow_mut_data()?;
    let rows = sidecar_rows_mut(&mut data)?;
    let principal = principal_of(rows, seat).map_err(engine)?;
    set_principal(rows, seat, next(principal)?).map_err(engine)
}

/// Once the pool is on, the sidecar a call that credits deposits to seats, or moves money
/// between a seat's balances, writes the principal to: its first account of `remaining`,
/// writable (`PrincipalUnnamed` otherwise), and the accounts after it; before, none and
/// all of them.
pub(crate) fn principal_sidecar<'a, 'info>(
    root: &Root4Data,
    remaining: &'a [AccountInfo<'info>],
) -> Result<(Option<&'a AccountInfo<'info>>, &'a [AccountInfo<'info>])> {
    if !keeps_principal(root) {
        return Ok((None, remaining));
    }
    let (sidecar, rest) = remaining
        .split_first()
        .ok_or(OrderbookError::PrincipalUnnamed)?;
    require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
    Ok((Some(sidecar), rest))
}

/// Raises the principal of each seat of `credited` by what it was paid in, `seats` read
/// once every payment of the call is made; a seat paid twice is listed once with the sum.
pub(crate) fn raise_principals(
    sidecar: &AccountInfo,
    seats: &[Seat],
    credited: &[(u32, u64)],
) -> Result<()> {
    drop(read_sidecar(sidecar, seats.len())?);
    let mut data = sidecar.try_borrow_mut_data()?;
    let rows = sidecar_rows_mut(&mut data)?;
    for &(seat, amount) in credited {
        let at = usize::try_from(seat).map_err(|_| OrderbookError::MathOverflow)?;
        let after = seats.get(at).map_or(0, |seat| seat.collateral);
        let signed = i64::try_from(amount).map_err(|_| OrderbookError::MathOverflow)?;
        let before = after
            .checked_sub(signed)
            .ok_or(OrderbookError::MathOverflow)?;
        let principal = principal_of(rows, seat).map_err(engine)?;
        set_principal(
            rows,
            seat,
            principal_after_deposit(principal, before, amount),
        )
        .map_err(engine)?;
    }
    Ok(())
}

/// Adds `amount` paid to `seat` to `credited`, one entry a seat.
pub(crate) fn add_credit(credited: &mut Vec<(u32, u64)>, seat: u32, amount: u64) -> Result<()> {
    match credited.iter_mut().find(|(at, _)| *at == seat) {
        Some((_, sum)) => {
            *sum = sum
                .checked_add(amount)
                .ok_or(OrderbookError::MathOverflow)?;
        }
        None => credited.push((seat, amount)),
    }
    Ok(())
}

impl WithdrawLoss {
    /// After a collateral withdrawal of `amount` once the pool is on: the seat's principal
    /// falls by it, in the sidecar, which the withdrawal names writable
    /// (`PrincipalUnnamed` when it does not).
    pub(crate) fn after_withdrawal(
        &self,
        sidecar: &AccountInfo,
        ledger: &AccountInfo,
        exchange: &Exchange,
        amount: u64,
    ) -> Result<()> {
        let Some(seat) = self.seat else {
            return Ok(());
        };
        require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
        write_principal(sidecar, exchange, ledger, seat, amount, false)
    }

    /// After a withdrawal of `amount` of `asset` once the pool is on (08, 4.1 and 4.4):
    /// `after_withdrawal` for collateral; for a spot balance, a withdrawal that gave the
    /// seat back sets its principal to zero, as `close_trader_v4` does, in the sidecar,
    /// which it then names writable (`PrincipalUnnamed` when it does not), and one that
    /// keeps the seat writes nothing, so it may name the sidecar read only.
    pub(crate) fn after_payout(
        &self,
        sidecar: &AccountInfo,
        ledger: &AccountInfo,
        exchange: &Exchange,
        asset: AssetKind,
        amount: u64,
    ) -> Result<()> {
        if matches!(asset, AssetKind::Collateral) {
            return self.after_withdrawal(sidecar, ledger, exchange, amount);
        }
        let Some(seat) = self.seat else {
            return Ok(());
        };
        if seat_at(exchange, ledger, seat)?.is_some_and(|stored| stored.is_open()) {
            return Ok(());
        }
        require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
        rewrite_principal(sidecar, ledger, seat, |_| Ok(0))
    }
}

fn collateral_of(exchange: &Exchange, ledger: &AccountInfo, seat: u32) -> Result<i64> {
    Ok(seat_at(exchange, ledger, seat)?.map_or(0, |stored| stored.collateral))
}

/// Seat `seat` as the ledger holds it, if the ledger holds it.
fn seat_at(exchange: &Exchange, ledger: &AccountInfo, seat: u32) -> Result<Option<Seat>> {
    let ledger = crate::loader::load_next_ledger_mut(exchange, ledger)?;
    let at = usize::try_from(seat).map_err(|_| OrderbookError::MathOverflow)?;
    Ok(ledger.seats.get(at).copied())
}

/// After a collateral deposit of `amount` once the pool is on: the principal of the seat
/// the view holds rises by it, whoever paid it in, in the sidecar, which the deposit names
/// writable as its first remaining account (`PrincipalUnnamed` when it does not).
pub(crate) fn after_deposit(
    root4: &AccountInfo,
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &AccountInfo,
    remaining: &[AccountInfo],
    amount: u64,
) -> Result<()> {
    if !keeps_principal(&*load::<Root4Data>(root4, Scope::Global)?) {
        return Ok(());
    }
    let sidecar = remaining.first().ok_or(OrderbookError::PrincipalUnnamed)?;
    require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
    let seat = seat_of_view(exchange, ledger, view)?;
    write_principal(sidecar, exchange, ledger, seat, amount, true)
}

/// While `PROFIT_WAIT` is set, a move from collateral to a spot balance is refused with
/// `ProfitWaiting` while profit waits, since a spot withdrawal is never held.
pub(crate) fn require_transfer_free(
    root: &Root4Data,
    pages: &[AccountInfo],
    to_collateral: bool,
    now: i64,
) -> Result<()> {
    if to_collateral || root.require_open(PROFIT_WAIT).is_err() {
        return Ok(());
    }
    let mut waiting = false;
    each_row(pages, root.created_mask, root.perp_mask, 0, |_, row| {
        let ends = row
            .settled_at
            .saturating_add(i64::from(profit_wait_of(root)));
        waiting |= row.is_unsettled_at(now) || now < ends;
        Ok(())
    })?;
    require!(!waiting, OrderbookError::ProfitWaiting);
    Ok(())
}

/// The accounts of `set_loss_settings_v4`.
#[derive(Accounts)]
pub struct SetLossSettingsV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
}

/// Admin only: sets how long profit waits after the last perp market settles, at most
/// `MAX_PROFIT_WAIT` seconds, and how long a mark must be stale before its market may be
/// wound down, from `MIN_DEAD_AFTER` to `MAX_DEAD_AFTER`. Refused with
/// `LossSettingsInvalid`, changing nothing, outside those bounds.
pub fn set_loss_settings_v4(
    ctx: Context<SetLossSettingsV4>,
    profit_wait: u32,
    dead_after: u32,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_loss_settings_v4")?;
    require!(
        profit_wait <= MAX_PROFIT_WAIT && (MIN_DEAD_AFTER..=MAX_DEAD_AFTER).contains(&dead_after),
        OrderbookError::LossSettingsInvalid
    );
    let mut root = load_mut::<Root4Data>(&ctx.accounts.root4, Scope::Global)?;
    root.profit_wait = profit_wait;
    root.dead_after = dead_after;
    Ok(())
}

/// The accounts of `clear_insurance_spent_v4`.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ClearInsuranceSpentV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
}

/// Admin only: zeroes market `market_id`'s insurance spend and clears its mark of a capped
/// shortfall, so its group's room is whole again and a cover may pay its record from the
/// insurance seat. For after the fund is topped up, or a decision to spend more of it.
pub fn clear_insurance_spent_v4(ctx: Context<ClearInsuranceSpentV4>, market_id: u8) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "clear_insurance_spent_v4")?;
    let now = Clock::get()?.unix_timestamp;
    refresh_row(&ctx.accounts.risk_page, market_id, now, |row| {
        Ok(RiskRow {
            insurance_spent: 0,
            loss_capped: 0,
            ..row
        })
    })
}
