//! The next layout's loss bounds (`docs/next-layout/08-loss-bounds.md`, 3 to 6): the
//! rules a liquidation, a cover, a withdrawal and a deposit read from the root record's
//! gates, what they record in the risk rows and the sidecar, and the admin's two settings.

use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    group_of, group_room, market_bit, principal_after_deposit, principal_after_withdrawal,
    principal_of, set_principal, spent_by_group, Hold, LossRules, LossTally, ProfitWait, RiskRow,
    Seat, MARKET_IDS, NO_GROUP, STATUS_PAUSED,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::v4_liquidation::with_shortfall;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, load_view_mut, Scope};
use crate::pool::{read_sidecar, seats_of, sidecar_rows, sidecar_rows_mut};
use crate::state::{Exchange, ViewData, EXCHANGE_SEED};
use crate::v4::{
    each_row, refresh_row, Root4Data, GROUP_CAPS, HOUSE_FIRST, PROFIT_WAIT, RISK_SEED, ROOT4_SEED,
};
use crate::view::seated_index;

/// The longest profit wait the admin may set: seven days.
pub const MAX_PROFIT_WAIT: u32 = 7 * 24 * 3_600;
/// The shortest profit wait that applies: a setting below it waits this long, so profit
/// never leaves the moment the last market settles.
pub const MIN_PROFIT_WAIT: u32 = 3_600;
/// The shortest dead feed limit the admin may set while one is set: one hour.
pub const MIN_DEAD_AFTER: u32 = 3_600;

/// What a liquidation did under the loss rules, which its market's row records.
#[derive(Clone, Copy, Default)]
pub struct LiquidationLoss {
    pub tally: LossTally,
    /// The call recorded a shortfall while the group cap applied.
    pub capped: bool,
}

/// The loss rules of a liquidation of `market_id`: with `GROUP_CAPS`, the room of the
/// market's group from every perp market's row in `pages` and the insurance seat's
/// collateral, the paused markets, and a settling mark may act; with `HOUSE_FIRST`, the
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
                if id == market_id {
                    group = Some(group_of(row.asset_class)?);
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
            scoped: self.scoped,
            profit_wait: self.wait,
            ..Hold::default()
        }
    }
}

/// The hold of a withdrawal: the current one while `GROUP_CAPS` is clear; else scoped by
/// the perp rows' groups in `pages`, and with `PROFIT_WAIT` the profit wait from the
/// seat's principal, which the sidecar, named writable, holds (`PrincipalUnnamed`). Once
/// the pool is on the seat's principal is read whatever the bits, for the withdrawal to
/// lower it.
pub(crate) fn withdraw_loss(
    root: &Root4Data,
    pages: &[AccountInfo],
    sidecar: &AccountInfo,
    exchange: &Exchange,
    ledger: &AccountInfo,
    view: &AccountInfo,
    owner: &Pubkey,
) -> Result<WithdrawLoss> {
    let mut loss = WithdrawLoss {
        groups: [NO_GROUP; MARKET_IDS],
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
    if root.require_open(GROUP_CAPS).is_err() {
        return Ok(loss);
    }
    loss.scoped = true;
    let mut last_unsettled = 0i64;
    let groups = &mut loss.groups;
    each_row(pages, root.created_mask, root.perp_mask, 0, |id, row| {
        if let Some(slot) = groups.get_mut(usize::from(id)) {
            *slot = u8::try_from(group_of(row.asset_class)?).unwrap_or(NO_GROUP);
        }
        last_unsettled = last_unsettled.max(row.settled_at);
        Ok(())
    })?;
    if root.require_open(PROFIT_WAIT).is_err() {
        return Ok(loss);
    }
    require!(sidecar.is_writable, OrderbookError::PrincipalUnnamed);
    loss.wait = Some(ProfitWait {
        principal,
        wait: profit_wait_of(root),
        last_unsettled,
    });
    Ok(loss)
}

/// Writes seat `seat`'s principal after a payment: `deposited` paid in or else paid out,
/// `amount` of it, with `after` the seat's collateral once it was made.
pub(crate) fn write_principal(
    sidecar: &AccountInfo,
    ledger: &AccountInfo,
    seat: u32,
    amount: u64,
    after: i64,
    deposited: bool,
) -> Result<()> {
    let seats = seats_of(ledger)?;
    drop(read_sidecar(sidecar, seats)?);
    let mut data = sidecar.try_borrow_mut_data()?;
    let rows = sidecar_rows_mut(&mut data)?;
    let principal = principal_of(rows, seat).map_err(engine)?;
    let signed = i64::try_from(amount).map_err(|_| OrderbookError::MathOverflow)?;
    let next = if deposited {
        let before = after
            .checked_sub(signed)
            .ok_or(OrderbookError::MathOverflow)?;
        principal_after_deposit(principal, before, amount)
    } else {
        let before = after
            .checked_add(signed)
            .ok_or(OrderbookError::MathOverflow)?;
        principal_after_withdrawal(principal, before, amount)
    };
    set_principal(rows, seat, next).map_err(engine)
}

/// Once the pool is on, the sidecar a call that credits deposits to seats writes their
/// principal to: its first account of `remaining`, writable (`PrincipalUnnamed`
/// otherwise), and the accounts after it; before, none and all of them.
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
        let after = collateral_of(exchange, ledger, seat)?;
        write_principal(sidecar, ledger, seat, amount, after, false)
    }
}

fn collateral_of(exchange: &Exchange, ledger: &AccountInfo, seat: u32) -> Result<i64> {
    let ledger = crate::loader::load_next_ledger_mut(exchange, ledger)?;
    let at = usize::try_from(seat).map_err(|_| OrderbookError::MathOverflow)?;
    Ok(ledger.seats.get(at).map_or(0, |seat| seat.collateral))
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
    let after = collateral_of(exchange, ledger, seat)?;
    write_principal(sidecar, ledger, seat, amount, after, true)
}

/// While `PROFIT_WAIT` is set, a move from collateral to a spot balance is refused with
/// `ProfitWaiting` while profit waits, since a spot withdrawal is never held.
pub(crate) fn require_transfer_free(
    root4: &AccountInfo,
    pages: &[AccountInfo],
    to_collateral: bool,
    now: i64,
) -> Result<()> {
    let root = *load::<Root4Data>(root4, Scope::Global)?;
    if to_collateral || root.require_open(PROFIT_WAIT).is_err() {
        return Ok(());
    }
    let mut waiting = false;
    each_row(pages, root.created_mask, root.perp_mask, 0, |_, row| {
        let ends = row
            .settled_at
            .saturating_add(i64::from(profit_wait_of(&root)));
        waiting |= row.is_unsettled() || now < ends;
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
/// wound down, zero for never or at least `MIN_DEAD_AFTER`. Refused with
/// `LossSettingsInvalid`, changing nothing, outside those bounds.
pub fn set_loss_settings_v4(
    ctx: Context<SetLossSettingsV4>,
    profit_wait: u32,
    dead_after: u32,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "set_loss_settings_v4")?;
    require!(
        profit_wait <= MAX_PROFIT_WAIT && (dead_after == 0 || dead_after >= MIN_DEAD_AFTER),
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
