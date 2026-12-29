//! Shared-budget orders on the next layout (docs/next-layout/02-money-margin-and-liquidation.md,
//! section 6): a seat the admin gave a shared budget may rest post-only quotes on many perp
//! markets that lock nothing, each margined from the seat's whole equity at the moment it
//! fills (`noirwire_orderbook_engine::place_shared_order`). The budget account is the
//! admin's mark: only the admin creates one, bound to the seat and to the owner the seat
//! had then, so a seat given back and taken by someone else never inherits it.

use anchor_lang::prelude::*;
use bytemuck::{Pod, Zeroable};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
use noirwire_orderbook_engine::{
    self as engine_api, has_market, order_may_claim, session_trading, EngineError, Fills,
    HouseSeat, Journal, JournalEntry, MinimumNotional, SharedLimits, Trader, Trading,
    PLACE_JOURNAL_EXTRA_ENTRIES,
};

use crate::ephemeral;
use crate::errors::{engine, OrderbookError};
use crate::instructions::trading::{key_call_of, publish_open_interest, record_fills, OrderInput};
use crate::instructions::v4_funding::{move_house, settle_market, HouseCount};
use crate::instructions::v4_loss::profit_wait_of;
use crate::instructions::v4_sessions::stored_session;
use crate::instructions::v4_triggers::open_places;
use crate::instructions::v4_vault::VAULT_SEED;
use crate::layout::require_gate;
use crate::loader::{finalize, load, load_mut, load_next_ledger, load_next_ledger_mut, Scope};
use crate::market::{env, MarketAccounts};
use crate::pool::{every_seat_pool, split_remaining, PoolAccounts};
use crate::risk::RiskTable;
use crate::state::{
    Exchange, RollupAccount, Statistics, TapeData, BOOK_SEED, EXCHANGE_SEED, LEDGER_SEED,
    MARKET_SEED, PRICE_SEED, TAPE_SEED,
};
use crate::v4::{
    create_account, page_of, refresh_row, Root4Data, Stats4Data, NEW_CLAIMS, ROOT4_SEED,
    SHARED_BUDGET, STATS4_SEED,
};
use crate::view::{placed, push_result, seated_index};

pub const BUDGET_SEED: &[u8] = b"budget";

/// A seat's shared budget, at `["budget", seat u32 LE]`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SharedBudgetData {
    pub seat: u32,
    pub reserved: u32,
    /// The largest notional, `price * lots`, of one shared order.
    pub show_cap: u64,
    /// The owner the seat had when the admin gave it the budget.
    pub owner: [u8; 32],
}

impl RollupAccount for SharedBudgetData {
    const TAG: [u8; 8] = *b"nwbudget";
    const SEED: &'static [u8] = BUDGET_SEED;
}

const _: () = assert!(SharedBudgetData::LEN == 64);

fn budget_scope(seat: u32) -> Scope<'static> {
    Scope::Page(seat.to_le_bytes())
}

/// The accounts of `enable_shared_budget_v4`.
#[derive(Accounts)]
#[instruction(seat: u32)]
pub struct EnableSharedBudgetV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written:
    /// the house seat.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [BUDGET_SEED, &seat.to_le_bytes()], bump)]
    pub budget: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Admin only, with the `shared_budget` gate open: gives open seat `seat` a shared budget
/// whose orders are each at most `show_cap` in notional (`InvalidSettings` for zero),
/// bound to the seat's owner now, and makes it the house seat whose position the funding
/// clocks count (`Root4Data::house`). Refused with `SeatNotOpen` for a seat that is not
/// open, `VaultSeat` for a seat the vault owns, `HouseSeatBusy` while another open seat
/// held by its owner is the house seat, and `HouseSeatNotFlat` for a seat that is not the
/// house seat already and holds a position on a market with an extension, whose clock
/// would not have counted it. A budget that exists is `AccountExists`; to change it the
/// admin closes it first.
pub fn enable_shared_budget_v4(
    ctx: Context<EnableSharedBudgetV4>,
    seat: u32,
    show_cap: u64,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "enable_shared_budget_v4")?;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.require_open(SHARED_BUDGET)?;
    require!(show_cap > 0, OrderbookError::InvalidSettings);
    let owner = {
        let ledger = load_next_ledger(&accounts.exchange, &accounts.ledger)?;
        let held = usize::try_from(seat)
            .ok()
            .and_then(|at| ledger.seats.get(at))
            .filter(|held| held.is_open())
            .ok_or(OrderbookError::SeatNotOpen)?;
        let counted = match root.house().holder(&ledger.seats) {
            Some((house, _)) => {
                require!(house == seat, OrderbookError::HouseSeatBusy);
                true
            }
            None => false,
        };
        require!(
            counted || !engine_api::holds_house_position(held, root.market_ext_mask),
            OrderbookError::HouseSeatNotFlat
        );
        held.owner
    };
    let (vault, _) = Pubkey::find_program_address(&[VAULT_SEED], &crate::ID);
    require!(owner != vault.to_bytes(), OrderbookError::VaultSeat);
    root.set_house(HouseSeat::of(seat, &owner).map_err(engine)?);
    drop(root);
    create_account::<SharedBudgetData>(
        &accounts.exchange,
        &accounts.budget,
        &accounts.rent_vault,
        budget_scope(seat),
        ctx.bumps.budget,
    )?;
    finalize::<SharedBudgetData>(&accounts.budget, budget_scope(seat), |budget| {
        budget.seat = seat;
        budget.show_cap = show_cap;
        budget.owner = owner;
        Ok(())
    })
}

/// The accounts of `close_budget_v4`.
#[derive(Accounts)]
#[instruction(seat: u32)]
pub struct CloseBudgetV4<'info> {
    pub signer: Signer<'info>,
    #[account(mut, seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness. Written:
    /// the house seat, cleared when it is this seat.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [LEDGER_SEED], bump)]
    pub ledger: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [BUDGET_SEED, &seat.to_le_bytes()], bump)]
    pub budget: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub rent_vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// Removes seat `seat`'s shared budget, its rent back to the exchange. The admin may
/// always; anyone may once it is an orphan, its seat no longer open or no longer held by
/// the owner it was given to (`NotAdmin` otherwise). Shared orders already resting stay
/// and stay margined at every fill: a fill never reads the budget. A new one is refused.
/// Closing never waits on the seat's positions, so the admin can always stop new shared
/// orders at once. The seat stops being the house seat when the close finds it flat on
/// every market with an extension, or no longer held by that owner; a seat still holding a
/// position the funding clocks count stays the house seat, counted at every fill, until
/// its owner gives it back.
pub fn close_budget_v4(ctx: Context<CloseBudgetV4>, seat: u32) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "close_budget_v4")?;
    let bound = load::<SharedBudgetData>(&accounts.budget, budget_scope(seat))?.owner;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    {
        let ledger = load_next_ledger(&accounts.exchange, &accounts.ledger)?;
        let still_held = usize::try_from(seat)
            .ok()
            .and_then(|at| ledger.seats.get(at))
            .is_some_and(|held| held.is_open() && held.owner == bound);
        if accounts.signer.key() != accounts.exchange.admin {
            require!(!still_held, OrderbookError::NotAdmin);
        }
        let house = root.house();
        let counted = house.holder(&ledger.seats).is_some_and(|(index, held)| {
            index == seat && engine_api::holds_house_position(held, root.market_ext_mask)
        });
        if house.seat() == Some(seat) && !counted {
            root.set_house(HouseSeat::default());
        }
    }
    drop(root);
    ephemeral::close(&accounts.exchange, &accounts.budget, &accounts.rent_vault)
}

/// The accounts of `place_shared_order_v4`: those of `place_order_v4`, then the budget of
/// the trader's seat. The remaining accounts are as `place_order_v4` names them.
#[derive(Accounts)]
#[instruction(expires_at: i64, replacement: Pubkey, client_order_id: u64, market_id: u8)]
pub struct PlaceSharedOrderV4<'info> {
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
    /// CHECK: Checked by the loader against the trader's seat, its tag, size and readiness.
    pub budget: UncheckedAccount<'info>,
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`.
    pub market_ext: UncheckedAccount<'info>,
}

/// A shared-budget order: `place_order_v4` for a post-only quote on a perp market that
/// locks nothing, from a seat with a budget the admin gave its owner, with the
/// `shared_budget` gate open (`FeatureGateClosed`) and the exchange not paused
/// (`ExchangePaused`). The budget is at the trader's seat and bound to its owner, or the
/// call is refused (`WrongDerivation`, `SharedOrderInvalid`). The order is refused unless
/// it is post-only, not reduce-only and at most the budget's `show_cap` in notional
/// (`SharedOrderInvalid`), on a market the seat holds in isolated margin
/// (`SharedBudgetIsolated`), without a usable mark, without equity for a fill of the
/// market's smallest size, while the market's session is closed (`SessionClosed`), and when
/// it would claim a position slot while gate bit 1, `new_claims`, is off. Each fill of it is
/// clipped to what the seat's whole equity margins at initial margin, at marks that may act
/// then, the rest of it cancelled, and released with no fill when nothing passes.
pub fn place_shared_order_v4(
    ctx: Context<PlaceSharedOrderV4>,
    expires_at: i64,
    replacement: Pubkey,
    client_order_id: u64,
    market_id: u8,
    order: OrderInput,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "place_shared_order_v4")?;
    let (created_mask, perp_mask, home_pages, stamp, wait) = {
        let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
        root.require_open(SHARED_BUDGET)?;
        (
            root.created_mask,
            root.perp_mask,
            root.home_pages,
            root.page_stamp(),
            profit_wait_of(&root),
        )
    };
    require!(!accounts.exchange.paused, OrderbookError::ExchangePaused);
    let (now, mut view, owner) = key_call_of(
        &accounts.view,
        accounts.order_key.key,
        expires_at,
        &replacement,
    )?;
    let new_order = order.to_engine()?;

    let mut ledger_account = load_next_ledger_mut(&accounts.exchange, &accounts.ledger)?;
    let trader = Trader {
        seat: seated_index(&view, &ledger_account.seats)?,
        owner: &owner,
    };
    let show_cap = {
        let budget = load::<SharedBudgetData>(&accounts.budget, budget_scope(trader.seat))?;
        require!(budget.owner == owner, OrderbookError::SharedOrderInvalid);
        budget.show_cap
    };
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
    let mut tape = load_mut::<TapeData>(&accounts.tape, Scope::Market(market_id))?;
    let mut stats = load_mut::<Stats4Data>(&accounts.stats4, Scope::Global)?;

    let mut risk = RiskTable::next_layout();
    risk.set(market_id, loaded.risk())?;
    if !has_market(created_mask, market_id) {
        return Err(engine(EngineError::RiskRowMissing));
    }
    let (pages, pool_accounts) = split_remaining(ctx.remaining_accounts, home_pages);
    risk.add_pages(pages, created_mask, perp_mask, Some(market_id))?;
    let mut pool = every_seat_pool(home_pages, pool_accounts, ledger_account.seats.len())?;
    let mut overflow = pool.as_mut().map(PoolAccounts::store).transpose()?;
    if let Some(store) = overflow.as_mut() {
        store.set_group_waits(risk.group_waits(perp_mask, now, wait)?);
    }
    open_places(&accounts.root4, market_id, overflow.as_mut())?;
    if order_may_claim(
        &ledger_account.seats,
        overflow.as_ref(),
        trader.seat,
        loaded.as_engine().params,
        new_order.reduce_only,
    )
    .map_err(engine)?
    {
        load::<Root4Data>(&accounts.root4, Scope::Global)?.require_open(NEW_CLAIMS)?;
    }
    {
        let env = env(&accounts.exchange, now, &risk.markets);
        let trading = session_trading(
            stored_session(pages, market_id)?,
            new_order.reduce_only,
            loaded.trading(Trading::Open),
        )
        .map_err(engine)?;
        let mut entries = vec![
            JournalEntry::zeroed();
            usize::try_from(env.max_steps)
                .map_err(|_| OrderbookError::MathOverflow)?
                + PLACE_JOURNAL_EXTRA_ENTRIES
        ];
        let mut journal = Journal::new(&mut entries);
        let mut fills = Fills::new();
        let house = HouseCount::before(
            &accounts.root4,
            &ledger_account.seats,
            overflow.as_ref(),
            market_id,
        )?;
        let mut market = loaded.as_engine();
        let outcome = engine_api::place_shared_order(
            &mut ledger_account.engine(),
            &mut market,
            &mut journal,
            overflow.as_mut(),
            &env,
            trader,
            &new_order,
            SharedLimits { show_cap },
            MinimumNotional::ClosingExempt,
            trading,
            &mut fills,
        )
        .map_err(engine)?;
        record_fills(&mut tape, &mut *stats, market_id, fills.as_slice(), now)?;
        publish_open_interest(&mut *stats, market_id, market.book.open_interest)?;
        stats.count_order();
        engine_api::snapshot_seat(
            &ledger_account.seats,
            &market,
            overflow.as_ref(),
            trader,
            &mut view.snapshot,
        )
        .map_err(engine)?;
        push_result(&mut view, placed(client_order_id, &outcome))?;
        let house_lots = house.moved(&ledger_account.seats, overflow.as_ref())?;
        move_house(
            &accounts.root4,
            &accounts.market_ext,
            &accounts.exchange,
            market_id,
            &mut loaded,
            now,
            house_lots,
        )?;
    }
    refresh_row(page_of(pages, market_id)?, market_id, now, stamp, |row| {
        loaded.mirror(row)
    })
}

#[cfg(test)]
mod tests {
    fn body_of<'a>(source: &'a str, name: &str) -> &'a str {
        let start = source.find(name).unwrap();
        let rest = &source[start..];
        &rest[..rest.find("\n}\n").unwrap()]
    }

    #[test]
    fn a_shared_order_and_a_vault_order_pass_every_admission_of_an_ordinary_order() {
        for (file, name) in [
            (
                include_str!("v4_shared.rs"),
                "pub fn place_shared_order_v4(",
            ),
            (include_str!("v4_vault.rs"), "pub fn vault_place_v4("),
            (include_str!("v4_trading.rs"), "pub fn place_order_v4("),
        ] {
            let body = body_of(file, name);
            for step in [
                "require_gate!",
                "open_places(&accounts.root4, market_id, overflow.as_mut())?;",
                "order_may_claim(",
                "require_open(NEW_CLAIMS)",
                "session_trading(",
                "stored_session(pages, market_id)?",
                "refresh_row(",
            ] {
                assert!(body.contains(step), "{name} never calls {step}");
            }
        }
    }
}
