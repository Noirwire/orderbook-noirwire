//! The next layout's market instructions: creating a market and keeping its risk row.

use anchor_lang::prelude::*;
use bytemuck::Zeroable;
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID, PERMISSION_PROGRAM_ID};
use noirwire_orderbook_engine::{
    has_market, market_bit, BookHeader, EngineError, MarketParams, Price, RiskRow, KIND_PERP,
    MARKET_IDS,
};

use crate::errors::{engine, OrderbookError};
use crate::instructions::setup::{
    checked_next_market, create_market_accounts, restrict, MarketBumps, MarketSettings,
    NewMarketAccounts,
};
use crate::instructions::treasury::resume;
use crate::instructions::v4_funding::{record_market_pause, settle_named};
use crate::instructions::v4_sizing::check_created;
use crate::layout::require_gate;
use crate::loader::{load, load_mut, Scope};
use crate::state::{
    Exchange, MarketData, BOOK_SEED, EXCHANGE_SEED, MARKET_SEED, PERMISSION_SEED, PRICE_SEED,
    TAPE_SEED,
};
use crate::v4::{
    mirror_market, page_of, page_stamp_of, put_row, read_rows, Root4Data, RISK_SEED, ROOT4_SEED,
};

#[cfg(feature = "test-oracle")]
use crate::instructions::oracle::require_unbound;
#[cfg(feature = "test-oracle")]
use crate::loader::{finalize, finalize_whole};
#[cfg(feature = "test-oracle")]
use crate::state::{BookData, PriceData, LAYOUT_V4, MAX_MARKETS};
#[cfg(feature = "test-oracle")]
use crate::v4::{create_account, refresh_row, RiskPageData, Stats4Data, STATS4_SEED};
#[cfg(feature = "test-oracle")]
use noirwire_orderbook_engine::{
    init_risk_page, publish_price as engine_publish, write_risk_row, RISK_PAGES,
};

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
pub struct DevActivateV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [RISK_SEED, &[0u8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [STATS4_SEED], bump)]
    pub stats4: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The risk row of every market the exchange has, from `remaining`, which names each id
/// below `MAX_MARKETS` in rising order: an id that has a market as its market, book and
/// price feed, which must be ready, and an id that has none as its market's address
/// alone, which must hold no account. A list that leaves an id out is refused, so no
/// market can stay out of the root record and later become an id no row describes.
#[cfg(feature = "test-oracle")]
pub(crate) fn rows_of_existing_markets(remaining: &[AccountInfo]) -> Result<Vec<(u8, RiskRow)>> {
    let mut rows: Vec<(u8, RiskRow)> = Vec::new();
    let mut rest = remaining;
    for market_id in 0..MAX_MARKETS as u8 {
        let (first, after_first) = rest
            .split_first()
            .ok_or(OrderbookError::MarketDataMissing)?;
        if first.data_is_empty() {
            let (expected, _) =
                Pubkey::find_program_address(&[MARKET_SEED, &[market_id]], &crate::ID);
            require_keys_eq!(*first.key, expected, OrderbookError::WrongDerivation);
            rest = after_first;
            continue;
        }
        let [market, book, price, after @ ..] = rest else {
            return Err(OrderbookError::MalformedRemainingAccounts.into());
        };
        let scope = Scope::Market(market_id);
        let market = load::<MarketData>(market, scope)?;
        let book = load::<BookData>(book, scope)?;
        let price = load::<PriceData>(price, scope)?;
        let row = RiskRow::default()
            .mirrored(&market.params, &price.price, &book.book.header)
            .map_err(engine)?;
        rows.push((market_id, row));
        rest = after;
    }
    require!(rest.is_empty(), OrderbookError::MalformedRemainingAccounts);
    Ok(rows)
}

/// A test seam; the migration replaces it. Admin only, on an exchange of the current
/// layout: creates the root record, risk page 0 and the next layout's statistics (every
/// column zero), writes a row for each market from that market's own accounts, every id
/// below `MAX_MARKETS` named in the remaining accounts as `rows_of_existing_markets`
/// reads them, sets the masks from them (every perp market the exchange has must be among
/// them), leaves every feature gate closed, and stamps the next layout, so a test can
/// reach it without the migration. The current layout has no id past 7, so every row is
/// on page 0; `dev_create_risk_page_v4` creates the others.
#[cfg(feature = "test-oracle")]
pub fn dev_activate_v4(mut ctx: Context<DevActivateV4>) -> Result<()> {
    let accounts = &mut ctx.accounts;
    require_gate!(accounts.exchange, "dev_activate_v4")?;
    let rows = rows_of_existing_markets(ctx.remaining_accounts)?;
    let created = rows.iter().fold(0u64, |mask, (id, _)| mask | 1u64 << id);
    let perps = rows
        .iter()
        .filter(|(_, row)| row.kind == KIND_PERP)
        .fold(0u64, |mask, (id, _)| mask | 1u64 << id);
    require!(
        perps == u64::from(accounts.exchange.perp_markets),
        OrderbookError::MarketDataMissing
    );
    create_account::<Root4Data>(
        &accounts.exchange,
        &accounts.root4,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.root4,
    )?;
    create_account::<RiskPageData>(
        &accounts.exchange,
        &accounts.risk_page,
        &accounts.vault,
        Scope::Market(0),
        ctx.bumps.risk_page,
    )?;
    create_account::<Stats4Data>(
        &accounts.exchange,
        &accounts.stats4,
        &accounts.vault,
        Scope::Global,
        ctx.bumps.stats4,
    )?;
    finalize::<Stats4Data>(&accounts.stats4, Scope::Global, |_| Ok(()))?;
    let now = Clock::get()?.unix_timestamp;
    finalize_whole::<RiskPageData>(&accounts.risk_page, Scope::Market(0), |bytes| {
        init_risk_page(bytes, 0).map_err(engine)?;
        for (id, row) in &rows {
            write_risk_row(bytes, *id, row, now).map_err(engine)?;
        }
        Ok(())
    })?;
    finalize::<Root4Data>(&accounts.root4, Scope::Global, |root| {
        root.created_mask = created;
        root.perp_mask = perps;
        Ok(())
    })?;
    accounts.exchange.layout = LAYOUT_V4;
    Ok(())
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
#[instruction(page: u8)]
pub struct DevCreateRiskPageV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [RISK_SEED, &[page]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// The test seam's second part: with `dev_activate_v4` it stands in for the migration,
/// which creates every risk page up front. Admin only, on the next layout: creates risk
/// page `page`, one of 1 to 6, with no row present, paid by the exchange like every
/// account of the layout. One transaction cannot carry six new pages beside the seam's
/// market list, so each page has its own call, sent before the first market of the page:
/// `create_market_v4` writes the market's row into a page that must exist. Page 0 is the
/// seam's own and a page past 6 holds no market id, so both are `RiskPageMismatch`; a page
/// that exists is `AccountExists`.
#[cfg(feature = "test-oracle")]
pub fn dev_create_risk_page_v4(ctx: Context<DevCreateRiskPageV4>, page: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "dev_create_risk_page_v4")?;
    require!(
        (1..RISK_PAGES).contains(&usize::from(page)),
        OrderbookError::RiskPageMismatch
    );
    create_account::<RiskPageData>(
        &accounts.exchange,
        &accounts.risk_page,
        &accounts.vault,
        Scope::Market(page),
        ctx.bumps.risk_page,
    )?;
    finalize_whole::<RiskPageData>(&accounts.risk_page, Scope::Market(page), |bytes| {
        init_risk_page(bytes, page).map_err(engine)
    })
}

/// The admin's accounts for a call that changes one market's record and sets its risk
/// row from the market's own accounts.
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct AdministerMarketV4<'info> {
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
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`.
    pub market_ext: UncheckedAccount<'info>,
}

/// `restrict_market` on the next layout: the same status change, and the status is set in
/// the market's risk row in the same instruction. A market with an extension names it
/// writable, with its book writable, and its funding clock is settled before the change;
/// a change into or out of PAUSED is recorded in it (`record_market_pause`).
pub fn restrict_market_v4(
    ctx: Context<AdministerMarketV4>,
    market_id: u8,
    status: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "restrict_market_v4")?;
    let now = settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let before = load::<MarketData>(&accounts.market, Scope::Market(market_id))?
        .params
        .status;
    restrict(&accounts.market, market_id, status)?;
    record_market_pause(
        &accounts.root4,
        &accounts.market_ext,
        market_id,
        (before, status),
        now,
    )?;
    mirror_market(
        &accounts.risk_page,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
        page_stamp_of(&accounts.root4)?,
    )
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct ResumeMarketV4<'info> {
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
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`.
    pub market_ext: UncheckedAccount<'info>,
}

/// The parameters of every perp market the root record names, as far as `resume_market`
/// and `collect_fees` read them: each one's kind, recorded shortfall and source health,
/// from its risk row in a page of `pages`, which are exactly the pages of those markets
/// and of the markets in `written`, whose rows the caller rewrites.
pub(crate) fn perp_markets_of(
    root: &AccountInfo,
    pages: &[AccountInfo],
    written: u64,
) -> Result<Vec<MarketParams>> {
    let root = load::<Root4Data>(root, Scope::Global)?;
    let rows = read_rows(pages, root.created_mask, root.perp_mask, written)?;
    let mut markets = Vec::new();
    for market_id in 0..MARKET_IDS as u8 {
        if has_market(root.perp_mask, market_id) {
            let row = rows.get(market_id).map_err(engine)?;
            markets.push(MarketParams {
                kind: row.kind,
                uncovered_shortfall: row.uncovered_shortfall,
                oracle_health: row.oracle_health,
                ..MarketParams::zeroed()
            });
        }
    }
    Ok(markets)
}

/// `resume_market` on the next layout: the same refusals, with the recorded shortfalls
/// read from the risk rows of every perp market the root record names, in the pages
/// passed as the remaining accounts: exactly the pages of those markets and of the market
/// resumed, by rising page number; the page the market's own row is in is writable. The
/// market's status and health are set in its risk row in the same instruction. A market
/// with an extension names it writable, with its book writable, and its funding clock is
/// settled before the resume, so the paused span charges nothing; the resume of a paused
/// market is recorded in it (`record_market_pause`).
pub fn resume_market_v4(ctx: Context<ResumeMarketV4>, market_id: u8) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "resume_market_v4")?;
    let resumed = market_bit(market_id).ok_or(engine(EngineError::RiskRowMissing))?;
    let markets = perp_markets_of(&accounts.root4, ctx.remaining_accounts, resumed)?;
    let now = settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let status = {
        let mut market = load_mut::<MarketData>(&accounts.market, Scope::Market(market_id))?;
        let before = market.params.status;
        resume(&mut market, &markets)?;
        (before, market.params.status)
    };
    record_market_pause(
        &accounts.root4,
        &accounts.market_ext,
        market_id,
        status,
        now,
    )?;
    mirror_market(
        page_of(ctx.remaining_accounts, market_id)?,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
        now,
        page_stamp_of(&accounts.root4)?,
    )
}

#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct CreateMarketV4<'info> {
    pub admin: Signer<'info>,
    #[account(
        mut,
        seeds = [EXCHANGE_SEED],
        bump = exchange.bump,
        has_one = admin @ OrderbookError::NotAdmin
    )]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(mut, seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [TAPE_SEED, &[market_id]], bump)]
    pub tape: UncheckedAccount<'info>,
    /// CHECK: Created here, inside the rollup.
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the
    /// page the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The book's permission, at the one address the permission program derives for it.
    #[account(
        mut,
        seeds = [PERMISSION_SEED, book.key().as_ref()],
        bump,
        seeds::program = PERMISSION_PROGRAM_ID
    )]
    pub book_permission: UncheckedAccount<'info>,
    /// CHECK: The permission program, by its fixed address.
    #[account(address = PERMISSION_PROGRAM_ID)]
    pub permission_program: UncheckedAccount<'info>,
    /// CHECK: The rollup's rent vault, by its fixed address.
    #[account(mut, address = EPHEMERAL_VAULT_ID)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: The magic program, by its fixed address.
    #[account(address = MAGIC_PROGRAM_ID)]
    pub magic_program: UncheckedAccount<'info>,
}

/// `create_market_v2` on the next layout, for a price the oracle stores with `decimals`
/// decimals (8, 5 or 3; any other count is `DecimalsInvalid`). It opens new risk, so it
/// is refused with `FeatureGateClosed` while the core switch is off. Any id below 56 may
/// be created, once (`InvalidSettings` past it, `AccountExists` for an id already
/// created), with no limit on the count of perps; its risk page must exist. It also marks
/// the market created, and a perp a perp, in the root record, and writes the market's risk
/// row. While the sizing check is on, a perp market's margins must pass its margin rule
/// (`SizingMarginUnfit`) and its open interest cap is one lot at most
/// (`SizingCapUnplaced`), since it has no mark yet
/// (`docs/next-layout/08-loss-bounds.md`, 2.4).
pub fn create_market_v4(
    ctx: Context<CreateMarketV4>,
    market_id: u8,
    settings: MarketSettings,
    decimals: u8,
) -> Result<()> {
    let accounts = &ctx.accounts;
    require_gate!(accounts.exchange, "create_market_v4")?;
    let mut root = load_mut::<Root4Data>(&accounts.root4, Scope::Global)?;
    root.require_core()?;
    let (params, binding) = checked_next_market(
        &accounts.exchange,
        market_id,
        &settings,
        i32::from(decimals),
    )?;
    let bit = market_bit(market_id).ok_or(OrderbookError::InvalidSettings)?;
    require!(root.created_mask & bit == 0, OrderbookError::AccountExists);
    check_created(&root, &params)?;
    let row = RiskRow::default()
        .mirrored(&params, &Price::zeroed(), &BookHeader::zeroed())
        .map_err(engine)?;
    create_market_accounts(
        &NewMarketAccounts {
            exchange: &accounts.exchange,
            market: &accounts.market,
            book: &accounts.book,
            tape: &accounts.tape,
            price_feed: &accounts.price_feed,
            book_permission: &accounts.book_permission,
            permission_program: &accounts.permission_program,
            vault: &accounts.vault,
            magic_program: &accounts.magic_program,
            bumps: MarketBumps {
                market: ctx.bumps.market,
                price_feed: ctx.bumps.price_feed,
                tape: ctx.bumps.tape,
                book: ctx.bumps.book,
            },
        },
        market_id,
        &settings,
        params,
        binding,
    )?;
    put_row(
        &accounts.risk_page,
        market_id,
        &row,
        Clock::get()?.unix_timestamp,
        root.page_stamp(),
    )?;
    root.created_mask |= bit;
    if settings.kind == KIND_PERP {
        root.perp_mask |= bit;
    }
    Ok(())
}

#[cfg(feature = "test-oracle")]
#[derive(Accounts)]
#[instruction(market_id: u8)]
pub struct PublishPriceV4<'info> {
    #[account(address = exchange.oracle @ OrderbookError::NotOracle)]
    pub oracle: Signer<'info>,
    #[account(seeds = [EXCHANGE_SEED], bump = exchange.bump)]
    pub exchange: Account<'info, Exchange>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness.
    #[account(seeds = [ROOT4_SEED], bump)]
    pub root4: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [MARKET_SEED, &[market_id]], bump)]
    pub market: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(seeds = [BOOK_SEED, &[market_id]], bump)]
    pub book: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size, readiness and market id.
    #[account(mut, seeds = [PRICE_SEED, &[market_id]], bump)]
    pub price_feed: UncheckedAccount<'info>,
    /// CHECK: Checked by the loader against its seeds, tag, size and readiness; the page
    /// the market's row is in.
    #[account(mut, seeds = [RISK_SEED, &[market_id / 8]], bump)]
    pub risk_page: UncheckedAccount<'info>,
    /// CHECK: The market's extension, read only while the root record lists one for the
    /// market, and then checked and settled by `v4_funding::settle_market`.
    pub market_ext: UncheckedAccount<'info>,
}

/// `publish_price` on the next layout: the same price rules, and the new mark is written
/// to the market's risk row in the same instruction. A market with an extension names it
/// writable, with its book writable, and its funding clock is settled before the mark
/// moves.
#[cfg(feature = "test-oracle")]
pub fn publish_price_v4(
    ctx: Context<PublishPriceV4>,
    market_id: u8,
    price: u64,
    publish_time: i64,
) -> Result<()> {
    require_gate!(ctx.accounts.exchange, "publish_price_v4")?;
    let accounts = &ctx.accounts;
    let now = settle_named(
        &accounts.root4,
        &accounts.market_ext,
        &accounts.exchange,
        &accounts.market,
        &accounts.book,
        &accounts.price_feed,
        market_id,
    )?;
    let scope = Scope::Market(market_id);
    let root = load::<Root4Data>(&accounts.root4, Scope::Global)?;
    require!(
        has_market(root.created_mask, market_id),
        OrderbookError::MarketDataMissing
    );
    let market = load::<MarketData>(&accounts.market, scope)?;
    let book = load::<BookData>(&accounts.book, scope)?;
    let mut feed = load_mut::<PriceData>(&accounts.price_feed, scope)?;
    require_unbound(&feed)?;
    engine_publish(&mut feed.price, &market.params, price, publish_time, now).map_err(engine)?;
    refresh_row(
        &accounts.risk_page,
        market_id,
        now,
        root.page_stamp(),
        |row| {
            row.mirrored(&market.params, &feed.price, &book.book.header)
                .map_err(engine)
        },
    )
}
