//! Isolated margin on the next layout
//! (docs/next-layout/02-money-margin-and-liquidation.md, section 4): a trader sets a perp
//! market's margin mode and moves money between collateral and the market's bucket. Both
//! are order-key calls on the caller's own seat and need the sidecar, whose row holds the
//! buckets; the engine judges everything (`set_margin_mode`, `move_isolated`).
//!
//! Gates: putting a market in isolated margin and adding money other than to repay a
//! bucket's debt need `isolated_margin` (bit 4) with the core switch, and stop while the
//! exchange is paused; putting a market the seat holds no slot of in isolated margin
//! takes a slot, so it needs `new_claims` (bit 1) too, as an order that claims one does.
//! Returning to cross and taking money out of a bucket need none of them, so a trader can
//! always unwind.

use anchor_lang::prelude::*;

use noirwire_orderbook_engine::{self as engine_api, isolating_may_claim, Trader};

use crate::errors::{engine, OrderbookError};
use crate::instructions::trading::{key_call_of, result};
use crate::instructions::v4_exits::{own_seat_accounts, perp_rows};
use crate::layout::require_gate;
use crate::loader::{load, load_next_ledger_mut, Scope};
use crate::market::env;
use crate::pool::PoolAccounts;
use crate::state::{Exchange, OrderResult, EXCHANGE_SEED, LEDGER_SEED};
use crate::v4::{Root4Data, ISOLATED_MARGIN, NEW_CLAIMS, ROOT4_SEED};
use crate::view::{push_result, refresh_seat, seated_index};

/// The result kind of `set_margin_mode_v4`; `filled` is 1 for isolated, 0 for cross.
pub const RESULT_MARGIN_MODE: u8 = 30;
/// The result kind of `move_isolated_v4`; `filled` holds the bits of the bucket's cash
/// after the move as a signed 64-bit number, below zero while a debt remains.
pub const RESULT_MOVE_ISOLATED: u8 = 31;

/// The accounts of `set_margin_mode_v4` and `move_isolated_v4`. The remaining accounts
/// are the risk pages of every perp market, by rising page number, then the sidecar and
/// the pool pages the seat's slots live on; without the sidecar the call is refused with
/// `ChainIncomplete`.
#[derive(Accounts)]
pub struct MarginV4<'info> {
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

/// Refuses with `FeatureGateClosed` unless `isolated_margin` and the core switch are on,
/// then with `ExchangePaused` while the exchange is paused.
fn require_isolated_admission(exchange: &Exchange, root4: &AccountInfo) -> Result<()> {
    load::<Root4Data>(root4, Scope::Global)?.require_open(ISOLATED_MARGIN)?;
    require!(!exchange.paused, OrderbookError::ExchangePaused);
    Ok(())
}

/// Refuses with `FeatureGateClosed` a change to isolated margin that `claims` an inline
/// slot while `new_claims` is clear, as `place_order_v4` refuses an order that claims one.
fn require_claim_open(root: &Root4Data, claims: bool) -> Result<()> {
    if claims {
        root.require_open(NEW_CLAIMS)?;
    }
    Ok(())
}

/// Refuses with `NotPerpMarket` unless `market_id` names a perp market the root record
/// lists.
fn require_perp(root4: &AccountInfo, market_id: u8) -> Result<()> {
    let root = load::<Root4Data>(root4, Scope::Global)?;
    let listed = 1u64
        .checked_shl(u32::from(market_id))
        .is_some_and(|bit| root.perp_mask & bit != 0);
    require!(listed, OrderbookError::NotPerpMarket);
    Ok(())
}

/// Sets the margin mode of perp market `market_id` for the order key's seat: isolated when
/// `isolated`, else cross (engine `set_margin_mode`). Only while the seat holds no
/// position, no order and no exit on the market; isolated margin takes an inline slot,
/// and taking one the seat does not hold needs `new_claims` (`isolating_may_claim`).
/// Back to cross, the bucket's cash joins collateral.
pub fn set_margin_mode_v4(
    ctx: Context<MarginV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    isolated: bool,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "set_margin_mode_v4")?;
    if isolated {
        require_isolated_admission(&accounts.exchange, &accounts.root4)?;
    }
    require_perp(&accounts.root4, market_id)?;
    let (_, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let (_, mut pool) =
        own_seat_accounts(&accounts.root4, &accounts.ledger, ctx.remaining_accounts)?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let seat = seated_index(&view, &ledger.seats)?;
    if isolated {
        let claims = isolating_may_claim(&ledger.seats, overflow.as_ref(), seat, market_id)
            .map_err(engine)?;
        require_claim_open(&*load::<Root4Data>(&accounts.root4, Scope::Global)?, claims)?;
    }
    {
        let mut seats = ledger.engine();
        engine_api::set_margin_mode(
            &mut seats,
            overflow.as_mut(),
            Trader {
                seat,
                owner: &owner,
            },
            market_id,
            isolated,
        )
        .map_err(engine)?;
    }
    let stored = ledger
        .seats
        .get(seat as usize)
        .ok_or(OrderbookError::SeatOutOfRange)?;
    refresh_seat(&mut view, seat, stored);
    push_result(
        &mut view,
        OrderResult {
            filled: u64::from(isolated),
            ..result(client_order_id, RESULT_MARGIN_MODE)
        },
    )
}

/// Moves `amount` between the seat's collateral and the bucket of perp market
/// `market_id`: positive into the bucket, negative out of it (engine `move_isolated`).
/// Money goes in only while `isolated_margin` and the core switch are on and the exchange
/// is not paused, except to repay the bucket's debt; money comes out at any time, down to
/// the bucket's initial margin at a usable mark.
pub fn move_isolated_v4(
    ctx: Context<MarginV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    amount: i64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "move_isolated_v4")?;
    let inflow_open =
        amount <= 0 || require_isolated_admission(&accounts.exchange, &accounts.root4).is_ok();
    require_perp(&accounts.root4, market_id)?;
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let (pages, mut pool) =
        own_seat_accounts(&accounts.root4, &accounts.ledger, ctx.remaining_accounts)?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    let risk = perp_rows(&accounts.root4, pages)?;
    let mut ledger = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let seat = seated_index(&view, &ledger.seats)?;
    let cash = {
        let mut seats = ledger.engine();
        engine_api::move_isolated(
            &mut seats,
            overflow.as_mut(),
            &env(&accounts.exchange, now, &risk.markets),
            Trader {
                seat,
                owner: &owner,
            },
            market_id,
            amount,
            inflow_open,
        )
        .map_err(engine)?
    };
    let stored = ledger
        .seats
        .get(seat as usize)
        .ok_or(OrderbookError::SeatOutOfRange)?;
    refresh_seat(&mut view, seat, stored);
    push_result(
        &mut view,
        OrderResult {
            filled: u64::from_le_bytes(cash.to_le_bytes()),
            ..result(client_order_id, RESULT_MOVE_ISOLATED)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::require_claim_open;
    use crate::v4::{
        gates_allowed, with_prerequisites, Root4Data, CORE4, ISOLATED_MARGIN, NEW_CLAIMS,
    };

    fn root(gates: u32) -> Root4Data {
        Root4Data {
            gates,
            ..bytemuck::Zeroable::zeroed()
        }
    }

    fn open(gates: u32) -> bool {
        root(gates).require_open(ISOLATED_MARGIN).is_ok()
    }

    #[test]
    fn isolating_a_market_that_claims_a_slot_needs_new_claims() {
        let isolated_only = root(CORE4 | ISOLATED_MARGIN);
        assert!(require_claim_open(&isolated_only, true).is_err());
        assert!(require_claim_open(&isolated_only, false).is_ok());
        assert!(require_claim_open(&root(CORE4 | NEW_CLAIMS | ISOLATED_MARGIN), true).is_ok());
        assert!(
            require_claim_open(&root(NEW_CLAIMS | ISOLATED_MARGIN), true).is_err(),
            "the core switch closes it too"
        );
    }

    #[test]
    fn isolated_margin_is_bit_four_and_needs_only_the_core_switch() {
        assert_eq!(ISOLATED_MARGIN, 1 << 4);
        assert_eq!(with_prerequisites(ISOLATED_MARGIN), ISOLATED_MARGIN | CORE4);
        assert!(gates_allowed(CORE4, CORE4 | ISOLATED_MARGIN));
        assert!(!gates_allowed(0, ISOLATED_MARGIN));
        assert!(!gates_allowed(CORE4, CORE4 | NEW_CLAIMS | ISOLATED_MARGIN));
        assert!(open(CORE4 | ISOLATED_MARGIN));
        assert!(!open(ISOLATED_MARGIN));
        assert!(!open(CORE4));
        assert!(!open(0), "off by default");
    }
}
