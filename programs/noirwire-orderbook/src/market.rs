use anchor_lang::prelude::*;
use core::cell::{Ref, RefMut};
use noirwire_orderbook_engine::{
    Env, Incident, MarketMut, MarketRisk, RiskRow, Trading, KIND_PERP, ORDERS_PER_SIDE,
};

use crate::errors::engine;
use crate::loader::{load, load_mut, Scope};
use crate::state::{BookData, Exchange, MarketData, PriceData};

/// RULES 10: receipts are SHA-256 as the runtime computes it.
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    solana_sha256_hasher::hash(data).to_bytes()
}

/// What the engine is told besides the accounts: the clock, the exchange's
/// settings, its USDC guard and the risk of every market it may value a
/// position on.
pub(crate) fn env<'a>(exchange: &Exchange, now: i64, markets: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now,
        exchange_paused: exchange.paused,
        quote_ok: exchange.quote.passes(now),
        max_steps: u32::from(exchange.steps_per_call()),
        markets,
        hash: sha256,
    }
}

/// `env` for a next-layout instruction that only lowers risk, which the exchange's pause
/// does not stop (docs/next-layout/02-money-margin-and-liquidation.md, 10.2): the engine is told the
/// exchange is not paused, and everything else is as `env` reads it.
pub(crate) fn exit_env<'a>(exchange: &Exchange, now: i64, markets: &'a [MarketRisk]) -> Env<'a> {
    Env {
        exchange_paused: false,
        ..env(exchange, now, markets)
    }
}

/// One market's accounts, loaded and checked: its settings, its book and its
/// price feed.
pub(crate) struct MarketAccounts<'a> {
    market: RefMut<'a, MarketData>,
    book: RefMut<'a, BookData>,
    price: Ref<'a, PriceData>,
}

impl<'a> MarketAccounts<'a> {
    pub(crate) fn load(
        market: &'a AccountInfo<'_>,
        book: &'a AccountInfo<'_>,
        price: &'a AccountInfo<'_>,
        market_id: u8,
    ) -> Result<Self> {
        let scope = Scope::Market(market_id);
        Ok(MarketAccounts {
            market: load_mut::<MarketData>(market, scope)?,
            book: load_mut::<BookData>(book, scope)?,
            price: load::<PriceData>(price, scope)?,
        })
    }

    pub(crate) fn risk(&self) -> MarketRisk {
        MarketRisk::new(
            &self.market.params,
            &self.price.price,
            &self.book.book.header,
        )
    }

    /// `row` with every field a market account holds set from this market's accounts.
    pub(crate) fn mirror(&self, row: RiskRow) -> Result<RiskRow> {
        row.mirrored(
            &self.market.params,
            &self.price.price,
            &self.book.book.header,
        )
        .map_err(engine)
    }

    pub(crate) fn is_perp(&self) -> bool {
        self.market.params.kind == KIND_PERP
    }

    /// How the next layout matches on this market while the exchange matches as `exchange`
    /// says: a reduce-only market stops it as the exchange's own stop does.
    pub(crate) fn trading(&self, exchange: Trading) -> Trading {
        exchange.on_market(&self.market.params)
    }

    /// RULES 9: the market's last price incident, kept after it ends.
    pub(crate) fn incident(&self) -> Incident {
        self.price.incident
    }

    /// The market as the engine sees it, each side cut to the market's capacity.
    pub(crate) fn as_engine(&mut self) -> MarketMut<'_> {
        let capacity = usize::from(self.market.capacity).min(ORDERS_PER_SIDE);
        let book = &mut self.book.book;
        MarketMut {
            params: &mut self.market.params,
            book: &mut book.header,
            bids: &mut book.bids[..capacity],
            asks: &mut book.asks[..capacity],
            price: &self.price.price,
        }
    }
}
