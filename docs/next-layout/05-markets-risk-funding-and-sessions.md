# 05 Markets, risk pages, funding and sessions

Purpose, in three lines.

1. Define what a market is when there are up to 56 of them: its id, its extension record, its price decimals, lot and tick, and the eleven launch markets.
2. Define the risk pages: the rows every margin check reads for the other markets, who writes them, and how a reader proves it has all of them.
3. Define funding (the proven hourly rule applied through the existing index) and market sessions (open, closed, reopening) for stocks and metals, with what each purpose may do while a market is closed.

Every number is marked: (code) with file and line, (derived) with the arithmetic, (measured) with how, or (proposed) for a setting or default the owner may change. Offsets are bytes from the start of the account data. All records are `repr(C)` Pod. Every u64 and i64 sits at an offset that is a multiple of 8, and there is no implicit padding: each gap is a named `_pad` field.

## 1. Depends on

Assumptions about the other files of this layout. Each names the exact field or rule I rely on.

| From | What I rely on |
| --- | --- |
| Root record (`Root4`) | A `created_mask` of u64 and a `perp_mask` of u64, each at an offset that is a multiple of 8 (proposed 16 and 24, with the gates word at 32). Bit `m` is market id `m`. A `gates` u32 at offset 32 whose bits file 06 3.2 assigns: this file needs `core4` (bit 0, set and cleared by `set_features_v4` only, file 06 3.2) for everything and `stock_markets` (bit 7) **only to create or attach a stock, index or metal market**, never to change its session, sync, resume or unwind (a cleared bit 7 must never block the sole reopening call), and has no bit of its own. As built, bit 7 is `shared_budget` and no bit is read per asset class (section 8). `exit_limit_max` (u8, 63) and `exit_limit_default` (u8, 8). The session authority key (`session_authority`, Root4 offset 96; see 7.1, open point 3). |
| Seat sidecar | A per-seat flag bit 0 "house seat". Fills and liquidations know it for both counterparties. The house seat registry is that bit; this file adds no list of its own. |
| Orders and fills | They call `ExtAccrue::house_delta` (5.4) in the same instruction before any fill or liquidation that moves a house seat's base position. They read `effective_session` and `funding_stale` (6.3, 7.4) from the market's extension and risk rows. They own the meaning of `exit_limit` (I only store it and bound it). |
| Margin, vault, withdraw | They read risk rows through the single reader of 4.4 and apply the purpose table of 7.6. The vault equity, `debit_check` and `require_fresh_positions` change only by using the valuation mark of 7.5. |
| Errors | Numbered by the errors file. Names used here are listed in 10. |
| Slot pool and heap | The extension and the risk pages are fixed-size accounts, not pool slots. **Market creation does use the pool**: seat 1's pinned position slot (an inline tag for the first four markets, an overflow body on seat 1's home page after that, file 01 11.1) is claimed by `create_market_v4`, which therefore lists the ledger, the sidecar and that page writable (8). A market takes no order, stop or exit until its heap exists and is ready (file 01 12.8); `resume_market_v4` requires it. |

Existing code I extend and do not replace: `crates/engine/src/funding_rate.rs` and `lean/NoirWire/FundingRate.lean` (the rate rule, unchanged), `crates/engine/src/funding.rs` (the index and its carry), `crates/engine/src/price.rs` (`sync_source`, `advance`), `crates/engine/src/margin.rs` (`MarketRisk`, `usable_mark`, `is_fresh`), `programs/noirwire-orderbook/src/risk.rs` (`RiskTable`).

## 2. Provides

| Constant or rule | Value | Used by |
| --- | --- | --- |
| `MARKET_IDS` | 56 (proposed). Ids 0..=55. | Root record masks, stats arrays, seat slot tags |
| `RISK_PAGES` | 7 pages of 8 rows (derived: 56 / 8) | every margin reader |
| `RISK_ROW_LEN` | 96 | readers |
| `RISK_PAGE_LEN` | 800 (derived: 32 + 8 * 96) | readers |
| `MARKET_EXT_LEN` | 256 | create, readers |
| `FUNDING_STEP` | 3,600 seconds (proposed) | funding, `MarketParams` check |
| `FUNDING_GRACE` | 900 seconds (proposed) | order admission (7.4) |
| `CLOSED_VALUATION_MAX` | 604,800 seconds, 7 days (proposed) | valuation (7.5) |
| `SESSION_OPEN`, `SESSION_CLOSED`, `SESSION_REOPENING` | 0, 1, 2 | rows, ext |
| `effective_session(row, now)` | 7.3 | all readers |
| `valuation_mark(row, now)` and the purpose table | 7.5, 7.6 | margin, vault, orders, liquidation, triggers |
| `mark_age(row, now)` = `now - row.publish_time` | seconds, from the row alone | the vault's publish-time age bound, the money part's freshness |
| Row names read by the money and vault parts | `mark`, `publish_time`, `uncovered_shortfall` (read as `shortfall`), `funding_index`, `max_price_age` (read as `max_age`), `im_bps`, `mm_bps`, `close_guard_bps`, `status`, `oracle_health`, `kind`, `incident_open` (the incident hold, derived from the health: 1 exactly when `oracle_health` is not HEALTHY, as code `crates/engine/src/margin.rs:72-74` derives `has_incident`; the historical `incident.reason` stays in the price account for the funding discard only), and `effective_session(...)`, computed by the reader from `session`, `reopen_until`, `session_changed_at` and `publish_time` (7.3), never stored | money, vault |
| Margin that must hold across a close | `im_bps + close_guard_bps` while the effective session is closed or reopening; maintenance is never raised | money part section 4.6 |
| `ExtAccrue::house_delta` | 5.4 | orders, liquidation |
| Lot, tick, decimals and feed for the eleven launch markets | 3.3 | operator setup |

## 3. Market id space, decimals, lot and tick

### 3.1 The id space

A market id is a u8 in `0..56` (proposed). It is permanent: it is a seat slot tag (id plus one, `crates/engine/src/state.rs:204-213` today, valid for ids below `MARKETS` = 8 at `state.rs:10`), a risk page row, a bit in every mask, and a stats array index. Today `MARKETS` is 8 and the assertion at `state.rs:55-56` ties it to the width of u8 masks; `listed_on` (`state.rs:61-64`) is a u8 shift. Raising the id space therefore needs:

1. every per-market mask becomes u64. The order wrapper `risk.rs` `require_all(perp_markets: u8)` (`programs/noirwire-orderbook/src/risk.rs:44`) becomes a u64 argument. The byte `perp_markets: u8` at `programs/noirwire-orderbook/src/state.rs:471-492` belongs to the **Exchange** account (not to a `Header`) and the Exchange is unchanged: that byte is **frozen as legacy** and is never widened in place; every active read of the masks goes through Root4's `created_mask` and `perp_mask`. `listed_on` takes a u64 and still reports "not listed" for an id past the list. The kind constants are the existing ones everywhere (`KIND_SPOT` = 1, `KIND_PERP` = 2, code `crates/engine/src/state.rs:25-26`), and a row's kind must agree with the `perp_mask` bit of its market (a reader that filters on kind 1 while a row holds 2 would skip the global shortfall hold).
2. a u64 mask is stored at an offset that is a multiple of 8. A mask that cannot sit at such an offset is stored as `[u8; 8]` little endian instead.
3. `MAX_MARKETS` and `StatsData` arrays (`state.rs:251-253`, assertion `state.rs:402`) grow to 56; that file belongs to the record owner, and I only require that `volume[m]` and `open_interest[m]` exist for `m < 56`.

As built, the two layouts keep their own bounds. The engine has `MARKETS` 8 for the current layout and `MARKET_IDS` 56 for the next (`crates/engine/src/state.rs`); `MarketParams::check` keeps the bound of 8 and `check_next_layout` takes 56, and every next-layout path reads the second. `MAX_MARKETS` and `StatsData` keep 8 columns: the next layout counts in its own statistics, Stats4 (file 06 4.4: `orders`, `fills`, `volume[56]`, `open_interest[56]`), created beside risk page 0. The legacy `Exchange.perp_markets` byte is written only for ids below 8 (`finalize_market`); on the next layout `finalize_market` checks no count of perps, as `create_market_v4` admits any (the current layout's six, `MAX_PERP_MARKETS`, holds only there), so a seventh perp below id 8 finalizes. It finalizes only a perp `create_market_v4` made: on the next layout the call names, after its own accounts, Root4 and the risk page of the market's row (both read-only; `InstructionsV4.finalizeMarket` in `sdk/src/v4/instructions.ts`), and a perp whose id is not in `created_mask` with its row present is `RiskRowMissing` (193), a page that disagrees with the mask `RiskPageMismatch`, and leaving the two accounts out `MalformedRemainingAccounts` (`require_created_perp`, `programs/noirwire-orderbook/src/instructions/setup.rs`). So a perp the current layout created before activation and never finalized cannot become a ready market with no row, which no next-layout call could trade and whose bit in the exchange's byte of perps no root record mirrors. A spot market is not checked, and the current layout reads neither account. The seat's maker and taker lists stay u8 until the sidecar holds the taker mask (file 07 10.5): `listed_on` reports an id from 8 up as not listed, so with a market's list switched on no seat passes it.

Room: 11 markets launch, 45 ids stay free (derived: 56 - 11).

### 3.2 Decimals, lot and tick convention

Price decimals are not a field of the extension. A market's price decimals are `-binding.expo`, where `binding` is the market's `SourceBinding` (`crates/engine/src/state.rs:767-775`, `expo` i32 at offset 64 of the 72-byte binding). The binding is set by `set_price_source_v2` and is fixed while the market lives, which is why a second copy would only be able to disagree.

The mark is quote atoms per lot (`state.rs:78-80`):

```
mark = floor(price_int * base_lot * 10^e)        e = expo + quote_decimals - base_decimals     (code: price.rs observed_mark, price.rs:164)
```

with `expo = -decimals`, `quote_decimals = 6` (USDC), `|e| <= 30`. With `lot_units = base_lot / 10^base_decimals` this is `mark = price_usd * lot_units * 10^6` atoms before rounding down. Tick is in mark atoms.

Programs read the feed with `expo` 3, 5 or 8. **The parser already accepts all three**: `ALLOWED_DECIMALS = [8, 5, 3]` matched to the stored exponent (code `programs/noirwire-orderbook/src/magicblock_oracle.rs:53-56`, `115-127`, `340-357`), and the binding already distinguishes the fixed quote guard, the default binding and `binding_at(decimals)` (code `programs/noirwire-orderbook/src/instructions/price_source.rs:83-84`, `113-141`), while a rebind keeps the existing unit decimals through `kept_decimals`. The one remaining default is at market creation (`programs/noirwire-orderbook/src/instructions/setup.rs:311` binds with the default 8). So the only change is to **wire the selected decimals through creation once**:

- `create_market_v4` carries `decimals` (3, 5 or 8, `DecimalsInvalid` otherwise) and binds with `binding_at(decimals)`; no second parser path and no duplicate validation is added. A 5-decimal observation (NVDA) uses the existing `-5` path.
- The quote guard stays at 8: the USDC feed is read with `-STORED_DECIMALS` in `apply_quote` and is never given another value. A feed with decimals 3 or 5 is refused as a quote. `quote_decimals` is bound to 6 at creation and rebind.
- **Decimals are fixed for the life of the market** (8, `set_price_source_v4`). Changing them changes the economic scale of every stored price tenfold per digit, so a rebind never changes them; the asset class is never inferred from what the parser is able to read.

### 3.3 The eleven launch markets

Feed, class and decimals (measured: read from the oracle accounts on 2026-12-21; the account is 144 bytes, price i64 at 73, expo at 89, publish time at 93 for every one of them).

| id (proposed) | symbol | class | decimals | session kind | feed account |
| --- | --- | --- | --- | --- | --- |
| see 3.4 | SOL | crypto | 8 | always open | `ENYwebBThHzmzwPLAQvCucUTsjyfBSZdD9ViXksS4jPu` |
| see 3.4 | BTC | crypto | 8 | always open | `71wtTRDY8Gxgw56bXFt2oc6qeAbTxzStdNiC425Z51sr` |
| see 3.4 | ETH | crypto | 8 | always open | `5vaYr1hpv8yrSpu8w3K95x22byYxUJCCNCSYJtqVWPvG` |
| see 3.4 | HYPE | crypto | 8 | always open | `CxEkVoCUwSAprvAhdWRPH63JeioQVNDtyZYEMRXuLu6x` |
| see 3.4 | NVDA | stock | 5 | us equity | `3AD13yFytFWiLQbcGsnEXDeWZ9GZezSx6Y3NqZRoJMaC` |
| see 3.4 | TSLA | stock | 5 | us equity | `8L7ccCxTBZaLsMMdhAod5fFnpdEWGSDPW4y1td7y3y8N` |
| see 3.4 | AAPL | stock | 5 | us equity | `B3P5AnSryJKeMk3FZcXsmpKVqoNmGYQE1rfE5KaoZNt1` |
| see 3.4 | GME | stock | 5 | us equity | `BjxWySYsKPbDfsNxLRPocTEB55RRPbAuWqMqUJHVgqpE` |
| see 3.4 | S&P token (SPYx) | index | 8 | always open | `CWMAJWFKWt3ftkmvFNdmEDsaQeSc2TTKtkVAUgMHNdTo` |
| see 3.4 | gold (XAU) | metal | 3 | metals | `9Eko45pM9kMQpz9N5d6Rcki8FMKUeyFb1tWhvixhBHBn` |
| see 3.4 | silver (XAG) | metal | 5 | metals | `EB7efVhxL25Jthxf6jJyzFdbJnRvsvJ2CurdRxyGucmS` |

Asset class bytes: 0 crypto, 1 stock, 2 index, 3 metal. The S&P token is a token that trades all day on chain, so it behaves like crypto unless a keeper closes it (7.1). `asset_class` selects the default settings of 5.2 and decides whether `set_session_v4` is accepted: a class 0 market refuses every session change.

Lot and tick, sized so that one lot is worth about 0.5 to 1 USDC at the planning price (the minimum resting order is 1 USDC, so an order is a small whole number of lots) and a tick is about 1 to 2 basis points of the lot value. The planning prices are (measured) from the oracle on 2026-12-21 for SOL, BTC, ETH, HYPE, SPYx, XAU, XAG and NVDA, **rounded to the digits printed** (the raw integers are given in the arithmetic below for the rows that are recomputed), and (proposed) round figures for TSLA, AAPL and GME. All lots, ticks and base decimals below are (proposed) and are confirmed at creation from the live mark: the creating admin reads the mark, recomputes the last two columns, and refuses a result outside the bounds of 3.5.

`base_decimals` is a convention: 9 for crypto, 6 for everything else (proposed). Only `lot_units` matters to the mark.

| symbol | planning price (USD) | lot (whole units) | base_decimals | base_lot | e = -dec + 6 - bd | mark atoms at planning price | tick atoms | tick as bps of mark |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| SOL | 57.56 | 0.001 | 9 | 1,000,000 | -11 | 57,561 | 10 | 1.74 |
| BTC | 44,996 | 0.00001 | 9 | 10,000 | -11 | 449,959 | 100 | 2.22 |
| ETH | 1,478.3 | 0.0005 | 9 | 500,000 | -11 | 739,150 | 100 | 1.35 |
| HYPE | 66.67 | 0.01 | 9 | 10,000,000 | -11 | 666,700 | 100 | 1.50 |
| NVDA | 143.3 | 0.005 | 6 | 5,000 | -5 | 716,500 | 100 | 1.40 |
| TSLA | 397.2 | 0.002 | 6 | 2,000 | -5 | 794,400 | 100 | 1.26 |
| AAPL | 344.0 | 0.002 | 6 | 2,000 | -5 | 688,000 | 100 | 1.45 |
| GME | 20.54 | 0.05 | 6 | 50,000 | -5 | 1,027,000 | 100 | 0.97 |
| SPYx | 731.01 | 0.001 | 6 | 1,000 | -8 | 731,010 | 100 | 1.37 |
| XAU | 3,596.05 | 0.0002 | 6 | 200 | -3 | 719,210 | 100 | 1.39 |
| XAG | 41.43 | 0.02 | 6 | 20,000 | -5 | 828,600 | 100 | 1.21 |

Arithmetic (derived):
- SOL: price_int = 5,756,132,437 (57.56132437 * 10^8); `5,756,132,437 * 1,000,000 * 10^-11 = 57,561.32`, rounded down 57,561. Tick 10 / 57,561 = 1.74 bps.
- BTC: price_int = 4,499,598,750,000; `4,499,598,750,000 * 10,000 * 10^-11 = 449,959.875`, rounded down 449,959. Tick 100 / 449,959 = 2.22 bps (derived).
- NVDA: price_int = 14,330,000 (143.3 * 10^5); `14,330,000 * 5,000 * 10^-5 = 716,500`.
- XAU: price_int = 3,596,050 (3,596.05 * 10^3); `3,596,050 * 200 * 10^-3 = 719,210`.
- SPYx: decimals 8, bd 6: e = -8 + 6 - 6 = -8; price_int = 73,101,000,000; `73,101,000,000 * 1,000 * 10^-8 = 731,010`.
- ETH: price_int = 147,830,000,000 (1,478.3 * 10^8); `147,830,000,000 * 500,000 * 10^-11 = 739,150`. HYPE: price_int = 6,667,000,000; `6,667,000,000 * 10,000,000 * 10^-11 = 666,700`. (The earlier 739,167 and 666,677 came from unrounded prices that this table does not print.)
- The other rows follow the same line.

`MAX_PRICE` is 2^35 (about 34.36 billion atoms per lot, `state.rs:80`); the highest planning mark above is 1,027,000, so every lot has about four orders of magnitude of room above it (derived: 34,359,738,368 / 1,027,000 = 33,456.4).

### 3.4 The existing market, and the id mapping

The live exchange has one perp market, SOL-PERP, id 0 (file 06 1, point 2); six is only the code maximum `MAX_PERP_MARKETS` and the old id space is 8 wide. Every market is crypto at decimals 8 today, because the parser accepts only decimals 8. A market's lot, tick, kind, tokens and capacity are fixed for life (`programs/noirwire-orderbook/src/instructions/setup.rs`, `update_market_v2` doc), so a migrated market keeps its stored lot and tick; the SOL profile is a lot of 1,000,000 base atoms at 9 decimals (0.001 SOL) and tick 10 atoms (`sdk/src/operator/profiles.ts:234-235`). The table in 3.3 gives SOL exactly that.

The ids of the markets created later (stocks, metals, S&P) must not collide with it. Rule: a new market takes the lowest id not set in `created_mask` unless the admin names a free id. See open point 1.

As built, the launch configuration is data in `sdk/src/v4/migration.ts`, written after the switch (file 06 9.6): `LAUNCH_MARKETS` gives the ids in the order of 3.3 (SOL 0, the migrated market; BTC 1, ETH 2, HYPE 3, NVDA 4, TSLA 5, AAPL 6, GME 7, SPYx 8, XAU 9, XAG 10), each with the feed account of 3.3, its feed number (derived from that address), decimals, base decimals, lot, tick and planning mark; `LAUNCH_RISK` is `im_bps` 2,000, `mm_bps` 1,000, `liq_penalty_bps` 100, `taker_fee_bps` 5 and a minimum order of 1 USDC (1,000,000 atoms); `launchLimits`, `launchMarketSettings` and `launchExtSettings` build each market's settings from them with the defaults of 5.2 by class and a funding interval of 3,600. The launch `mm_bps` is 1,000, as 3.5 and 5.2 say. `create_market_v4` needs `core4` (file 06 15, step 1, set while paused). Each new market is created, grown, finalised, restricted to paused or reduce-only and given its heap and extension before any resume, every feature bit still off; SOL's stored `mm_bps` 500 reaches 1,000 in five restrictions of one 100 bp rise each (5.3), and its liquidation penalty falls from 200 to 100 in any one of them. How the insurance-backed open interest cap is shared between the eleven markets is an owner choice: `launchLimits` takes the cap as an argument.

The program creates a market active (`create_market_v4`, `finalize_market_v4`), so that the stories create and trade markets in one breath; the admin command keeps a created market from ever standing active by accident. `make mainnet-next-admin ACTION=create-market` sends the finalisation and the restriction to paused in one transaction (`finishingInstructions`, `ops/next-admin-steps.ts`): a run that stops after the create is run again and finishes both, and no market is active between them. It is resumed only by `ACTION=market-status STATUS=active`, which fetches the market's own public sources (`referenceSources`, `sdk/src/operator/prices.ts`, which drops a price its source stamps more than 120 s old) and refuses when fewer than two of them answer with a fresh price, the price then typed as an override, `REFERENCE=<the price of one whole base token on a public exchange, now> REFERENCE_OVERRIDE=yes`; either way it refuses unless the market's feed is healthy, fresh within its `max_price_age`, and its mark within 100 bp of that reference (`resumeCheckRefusal`, `ops/next-admin-request.ts`; `RESUME_GAP_BPS` of `sdk/src/operator`). A stock or metal market is resumed only after a week of the recorder's prices for its feed is read (open point 20 of the README) and, for metals, its hours are checked against the exchange's notices.

### 3.5 Bounds a created market must satisfy

`MarketParams::check` (`state.rs:665-714`) stays and gains, for every market that has an extension:

| Rule | Bound |
| --- | --- |
| `market_id` | `< 56` |
| `funding_interval` | `== FUNDING_STEP` (3,600). It is otherwise unused by the new rule. |
| `funding_cap_bps` | `<= MAX_FUNDING_CAP_BPS` (100, `programs/noirwire-orderbook/src/state.rs:66`) and `<= im_bps - mm_bps` |
| `taker_fee_bps` | `> 0` whenever `funding_cap_bps > 0` (kept as is, `state.rs:717`; it no longer carries funding economics, see 6.7) |
| `im_bps`, `mm_bps` | leverage is a setting: `im_bps` 2,000 (5x), `mm_bps` 1,000 at launch for every market (`LAUNCH_RISK`, 3.4; SOL's stored 500 reaches it in five rises of 100, 5.3). Existing checks of `check` apply (`mm_bps < im_bps`). |
| `funding_fits` | evaluated with `funding_interval = 3,600`, so one step at the cap moves at most `ceil(mark * cap_bps / 80,000)` atoms per lot (6.1: the carry can add the fraction left from the previous step, so one step is bounded by the **ceiling** of the exact figure, never by the exact figure); the existing inequality `f * (10000 + m) + m * period * (10000 + penalty) < (mm - penalty) * period * 10000` (`state.rs:716-738`) is retested with that ceiling at the smallest planned marks (SOL 57,561 at 50 bps: exact 35.98, ceiling 36; NVDA 716,500 at 25 bps: exact 223.9, ceiling 224) and strictly. |
| `exit_limit` | `2..=Root4.exit_limit_max` (63): the minimum 2 is what lets a holder attach one take profit and one stop loss (file 01 6.4); a value lowered over live lists applies to later attaches only. |
| `jump_band_bps` | `>= max_move_bps` of the price source (7.2); otherwise the two reopening branches overlap. |

## 4. Risk pages

### 4.1 What a risk page is for

Withdrawals and fee collection refuse while any market has a recorded shortfall or any perp market is not healthy (`crates/engine/src/seats.rs` `withdraw`, `collect_fees`); a position check needs the mark of every market a seat holds a position in (`margin.rs` `Risk::priced`, `require_fresh_positions` at `margin.rs:364`). A transaction that checks margin therefore needs, for every market, the rows listed below, and it must be able to prove it has every market and not only the ones it chose to pass in. The existing `RiskTable` (`programs/noirwire-orderbook/src/risk.rs`) does that with a u8 mask and 3-account groups; it is replaced by 7 pages.

### 4.2 Page layout

Account `["risk", page u8]`, page `0..7`, length 800 (derived: 32 + 8 * 96), writable only by this program, in the rollup. Row `r` of page `p` is market id `8 * p + r`.

| offset | size | type | field | meaning |
| --- | --- | --- | --- | --- |
| 0 | 16 | header | common rollup header | tag and version, as every rollup account |
| 16 | 1 | u8 | page | 0..=6 |
| 17 | 1 | u8 | present | bit `r` set when row `r` holds a created market |
| 18 | 6 | [u8; 6] | _pad | zero |
| 24 | 8 | i64 | written_at | rollup time of the last write to any row |
| 32 | 768 | 8 x row | rows | row `r` at `32 + 96 * r` |

Each row (96 bytes, offsets relative to the row; 96 is a multiple of 8, so every u64 and i64 of every row is aligned):

| offset | size | type | field | meaning |
| --- | --- | --- | --- | --- |
| 0 | 8 | u64 | mark | `Price.price`, quote atoms per lot; 0 when no mark yet |
| 8 | 8 | i64 | publish_time | `Price.publish_time` |
| 16 | 8 | u64 | uncovered_shortfall | mirror of `MarketParams.uncovered_shortfall` |
| 24 | 8 | i64 | funding_index | mirror of `BookHeader.funding_index` |
| 32 | 8 | i64 | reopen_until | `MarketExt.reopen_until` |
| 40 | 8 | i64 | session_changed_at | `MarketExt.session_changed_at` |
| 48 | 4 | u32 | max_price_age | `MarketParams.max_price_age` (an i64 there, below `MAX_PRICE_AGE` = 86,400, `programs/noirwire-orderbook/src/state.rs:69`, so it fits u32) |
| 52 | 2 | u16 | im_bps | `MarketParams.im_bps` |
| 54 | 2 | u16 | mm_bps | `MarketParams.mm_bps` |
| 56 | 2 | u16 | close_guard_bps | `MarketExt.close_guard_bps` |
| 58 | 1 | u8 | kind | 1 spot, 2 perp (`KIND_SPOT`, `KIND_PERP`, code `crates/engine/src/state.rs:25-26`); the byte agrees with the `perp_mask` bit of the market |
| 59 | 1 | u8 | status | `MarketParams.status` |
| 60 | 1 | u8 | oracle_health | `MarketParams.oracle_health` |
| 61 | 1 | u8 | session | stored session, 0, 1 or 2 |
| 62 | 1 | u8 | incident_open | 1 when `oracle_health != HEALTHY` (derived from the health, as code `crates/engine/src/margin.rs:72-74`; the historical `PriceFeed.incident.reason` is not mirrored) |
| 63 | 1 | u8 | asset_class | `MarketExt.asset_class` |
| 64 | 32 | [u8; 32] | _reserved | zero; room for later fields. As built: `open_interest_cap` u64 at 64 and `liq_penalty_bps` u16 at 72, mirrored from the market's settings at every write of the row for the sizing check (file 08 2.5); 74 to 95 the loss fields of file 08 2.5 (`debt_waits` at 75 and `owing` at 77, file 08 4.5) |

Totals: 16 + 1 + 1 + 6 + 8 = 32 header bytes; 8 * 96 = 768 row bytes; 800 in all (derived). Padding: bytes 18..24 of the header and bytes 64..96 of each row are named and zero; there is no implicit padding.

What is deliberately not in a row: price decimals (the row's consumers use the mark, which is already atoms per lot), a stored effective session (computed at read, 7.3), and any funding timing (the funding step is enforced from the order's own market extension, 7.4).

### 4.3 Who writes a row, and when

A row is written in the same instruction that changes any field it mirrors, from the values after the change. The writers:

| Instruction | Fields it can change |
| --- | --- |
| `create_market_v4`, `attach_market_ext_v4` | the whole row, and the `present` bit |
| `update_market_v4` | max_price_age, im_bps, mm_bps, close_guard_bps, status (as built: max_price_age, im_bps and mm_bps; the status moves only through the restriction and the resume, and `close_guard_bps` waits for the extension) |
| `resume_market_v4`, `restrict_market_v4` | status, oracle_health |
| `set_price_source_v4`, `reset_price_v4`, `publish_price_v4` | mark, publish_time, status, oracle_health, incident_open, funding_index (not changed, but the funding window resets) |
| `sync_price_v4` | mark, publish_time, **status**, oracle_health, incident_open (every branch of the sync mirrors status as well as health: the first mark and a settling gap turn the market reduce-only) |
| `set_session_v4` | session, reopen_until, session_changed_at, and, on reopening, mark, publish_time, status, oracle_health, incident_open |
| `update_funding_v4` | funding_index |
| any instruction that records or clears a shortfall (liquidation, backstop takeover, `cover_shortfall_v4`, `reconcile_apply_v4`, `treasury.rs`) | uncovered_shortfall, **status** (a partial backstop takeover or a recorded loss turns the market reduce-only) |

The serialization rule is the ledger's: trading is a single writer, so a row cannot be half written when a reader runs. A writer that touches market `m` includes page `m / 8` as a writable account; a writer that changes several markets includes each page once.

### 4.4 The single reader, and the proof of completeness

A transaction that needs risk rows of other markets passes all 7 pages, read only, in order `["risk", 0]` to `["risk", 6]`. The reader:

1. checks each account's address against the PDA of its page (one derivation per page, 7 in all) and its tag;
2. checks `present` of each page equals the slice of `Root4.created_mask` for that page: `(created_mask >> (8 * p)) & 0xFF`. A mismatch is `RiskPageMismatch`;
3. builds one table of up to 56 rows, indexed by market id. A row whose present bit is clear does not exist; asking for it is `RiskRowMissing`.

Completeness: a reader that has passed steps 1 and 2 holds a row for every created market, since the 7 addresses are fixed and the present masks must equal the created mask. A reader needing only perps additionally intersects with `Root4.perp_mask`. A transaction that passes fewer than 7 pages is refused with `RiskPageMismatch`; there is no partial form. Instructions that do not read other markets (cancel, a deposit that touches no position) pass none.

Loaded bytes for a full read: 7 * 800 = 5,600 (derived). Work: one pass over at most 56 rows, each field copy constant; a bound of 56 row reads plus 7 address derivations.

As built (`named_pages` and `read_rows`, `programs/noirwire-orderbook/src/v4.rs`), a call passes not all seven pages but exactly the pages that hold the rows it reads or writes, by rising page number: for a margin reader, the page of every perp market `Root4.perp_mask` names and the page of the market it writes. Each page is checked at its own address, with its tag and readiness, and step 2 runs on the pages passed. A page left out, a page that holds none of those rows, a page past 6 and pages out of order are `RiskPageMismatch`; a page named twice is `DuplicateMarket` (129). So the pages a call names follow from the root record alone, and no page can stand in for another. Until the migration exists, a test network creates pages 1 to 6 one at a time (file 06 4.4).

## 5. The market extension (`MarketExt`)

### 5.1 Layout

Account `["market-ext", market_id u8]`, tag `nwmktext`, length 256 (rent 10,112 lamports, as the existing rollup rent rule gives for 256 bytes; rollup rent is refundable and cheap), in the rollup, one per market that uses this file. A market without one keeps the old premium funding (`funding.rs` unchanged) and is never closed by session. The record is created by `create_market_v4` or `attach_market_ext_v4`.

| offset | size | type | field | meaning |
| --- | --- | --- | --- | --- |
| 0 | 16 | header | common rollup header | |
| 16 | 1 | u8 | asset_class | 0 crypto, 1 stock, 2 index, 3 metal |
| 17 | 1 | u8 | session | 0 open, 1 closed, 2 reopening |
| 18 | 1 | u8 | exit_limit | the most conditional exit records one position may carry (a stop entry is counted apart), `2..=Root4.exit_limit_max` (63), default `Root4.exit_limit_default` (8); the rule is file 01 6.4 |
| 19 | 1 | u8 | _pad0 | zero |
| 20 | 4 | u32 | interest_micro_bp | `I` of the rate rule, micro basis points per funding period |
| 24 | 4 | u32 | skew_max_micro_bp | `S_max` |
| 28 | 4 | u32 | mult_ppm | `m` in parts per million |
| 32 | 8 | u64 | scale_atoms | skew scale, quote atoms |
| 40 | 4 | u32 | reopen_window | seconds of reopening |
| 44 | 4 | u32 | close_age_max | the oldest mark, in seconds, a close may freeze |
| 48 | 2 | u16 | jump_band_bps | the reopening gap accepted without an incident |
| 50 | 2 | u16 | close_guard_bps | margin guard on a closed market's positions |
| 52 | 4 | u32 | _pad1 | zero |
| 56 | 8 | i64 | funding_due | first second at which the next step may run |
| 64 | 8 | i64 | funding_window_start | start of the window the integral covers |
| 72 | 8 | i64 | funding_touch | time of the last integral update |
| 80 | 8 | i64 | house_net_lots | sum of the base positions of all house seats in this market, lots |
| 88 | 8 | i64 | session_changed_at | rollup time of the last session change |
| 96 | 8 | i64 | reopen_until | end of the reopening window; 0 when not reopening |
| 104 | 16 | [u8; 16] | funding_integral | i128 little endian: sum of `users_net_lots * seconds` since `funding_touch`'s window started |
| 120 | 16 | WindDown | wind_down | `wind_down_price` u64 then `wind_down_shorts` u64 (7.9); zero while the market is not wound down |
| 136 | 8 | i64 | margin_rise_at | rollup time of the announced rise of `mm_bps` (5.3); 0 when none is announced |
| 144 | 8 | i64 | pause_changed_at | rollup time the market's status last entered or left PAUSED (5.3); 0 before the first |
| 152 | 2 | u16 | margin_rise_bps | the `mm_bps` announced (5.3); 0 when none is announced |
| 154 | 102 | [u8; 102] | _reserved | zero |

Total 256 (derived: 120 + 16 + 8 + 8 + 2 + 102). The 16-byte integral is a byte array at offset 104, which is a multiple of 8; it is read with `i128::from_le_bytes`, so no alignment of 16 is needed.

Not stored: `price_decimals` (it is `-binding.expo`, 3.2), a close mark (the stored mark is frozen while closed, 7.2), a closed funding rule (funding is suspended while closed, 6.6), the cap (it is `MarketParams.funding_cap_bps`).

### 5.2 Settings and defaults

All of these are changed only by `update_market_v4` (admin). Each stock threshold is a setting with a conservative default because the trading hours of the feeds are not yet confirmed: the calendar lives off chain and a recorder is collecting a week of oracle prices (open point 4).

| Setting | Crypto (class 0) | Stock (1), metal (3) | S&P token (2) |
| --- | --- | --- | --- |
| `interest_micro_bp` | 1,000,000 | 1,000,000 | 1,000,000 |
| `skew_max_micro_bp` | 10,000,000 | 10,000,000 | 10,000,000 |
| `scale_atoms` | 10,000,000,000 | 10,000,000,000 | 10,000,000,000 |
| `mult_ppm` | 1,000,000 | 500,000 | 500,000 |
| `funding_cap_bps` | 50 | 25 | 25 |
| `jump_band_bps` | n/a | 500 | 500 |
| `close_guard_bps` | n/a | 300 | 300 |
| `reopen_window` | n/a | 300 | 300 |
| `close_age_max` | n/a | 900 | 900 |
| `im_bps` / `mm_bps` | 2,000 / 1,000 | 2,000 / 1,000 | 2,000 / 1,000 |

All (proposed). 1,000,000 micro basis points is 1 basis point per 8 hours (derived: `FUNDING_MICRO` = 10^6 and the 10^4 basis point divisor are the two factors in the denominator of `hourly_index_step`, `funding_rate.rs:99`; the cap in micro-bp is `cap_bps * 10^6`). The rate rule and its unit follow `crates/engine/src/funding_rate.rs` exactly.

Bounds (error `FundingParamsInvalid`): `scale_atoms > 0`; `mult_ppm` in `1..=1,000,000`; `interest_micro_bp <= cap_micro` and `skew_max_micro_bp <= cap_micro` where `cap_micro = funding_cap_bps * 10^6`; `funding_cap_bps` as 3.5. Session bounds (`SessionParamsInvalid`): `jump_band_bps` in 1..=`MAX_BAND_BPS` (5,000, `programs/noirwire-orderbook/src/state.rs:67`); `close_guard_bps` at most 5,000; `reopen_window` in 1..=3,600; `close_age_max` in 1..=`max_price_age`.

### 5.3 Leverage as a setting

Leverage is `im_bps` and `mm_bps` of the market's `MarketParams`; 5x is `im_bps` 2,000 (derived: 10,000 / 2,000). The leverage a seat actually uses is whatever initial margin the check lets through, so changing the setting needs revalidation:

0. Existing positions and resting orders are **grandfathered**: a change never closes, reprices or rejects them; only the next order that opens or grows is judged at the new setting.
1. `update_market_v4` refuses a change of `im_bps` or `mm_bps` unless the market's status is REDUCE_ONLY or PAUSED (`LeverageChangeUnsafe`).
2. A rise of `mm_bps` is limited to 100 bps per update (proposed) so the set of seats that become liquidatable at once is bounded; a fall is not limited.
3. The result must pass `MarketParams::check` and `funding_fits` (3.5); `funding_cap_bps` must remain `<= im_bps - mm_bps`.
4. The row of 4.2 is rewritten in the same instruction, so every margin check on any market reads the new `im_bps` / `mm_bps` of this one immediately.
5. Existing positions are not touched. A seat below the new maintenance is liquidatable by the ordinary path. Resting orders and attached exits are rechecked by the admission rule of the orders file when they next fill or fire (open point 7).

As built (`MarketParams::check_leverage_change` and `MAX_MM_RISE_BPS`, `crates/engine/src/state.rs`): items 1 and 2 are one check with one error, `LeverageChangeUnsafe` 196 (file 06 12.3), and the rise limit is 100 bps. It runs before `MarketLimits::apply_to`, so a call that changes neither margin passes it at any status. A change that raises the maximum leverage (a lower `im_bps`) is refused with the same error if it raises `mm_bps` in the same update: a liquidation reads `mm_bps` alone, so raising the maximum leverage never makes a position liquidatable that was not (test `crates/engine/tests/isolated.rs`). There is no leverage a trader chooses below the market's.

Item 2 alone has no time in it: one transaction of `restrict_market_v4`, any number of `update_market_v4` each raising `mm_bps` by 100, and `resume_market_v4` would raise maintenance by any amount at once. The market records no time of its last status change, so the rule is counted instead of timed: **a restriction takes one rise of `mm_bps`** (from leaving active to the next `resume_market_v4`, whatever status changes it holds between). A second rise in the same restriction, including rising back after a fall, is `LeverageChangeUnsafe`; a fall and a change of `im_bps` alone stay unlimited. The flag is `MarketParams.margin_risen` (byte 119 of the parameters, the one byte after `access` that was padding), set by `MarketParams::change_leverage` in `update_market_v4` and cleared only by the engine's `resume_market`. So maintenance rises by at most 100 bps between two resumes.

**A rise is announced a day ahead, and lands only after a full day nothing was paused.** A rise of `mm_bps` puts seats under maintenance the moment it lands, and a seat can add margin or reduce only while the exchange and the market take deposits and orders. So `update_market_v4` takes a rise in two calls, and the program, not the runbook, holds the day (`margin_rise` and `update_market`, `instructions/v4_settings.rs`):

- **The announcement.** A call whose `mm_bps` is above the market's, with no rise announced or another figure announced, records that figure (`margin_rise_bps`) and the time (`margin_rise_at`) in the market's extension (5.1, 6.9) and changes nothing else: no limit of the call is applied and the row stays as it was. It runs every check the change would run then (`LeverageChangeUnsafe`, the bounds of `MarketLimits::apply_to`, the sizing check of file 08), so a rise the market could not take now is refused when announced, and, by rule 1, it is announced while the market is reduce-only. A later announcement of another figure replaces it, with its own time. Anyone reads the announcement in the public extension (`decodeMarketExt`).
- **The application is the same call sent again.** A call whose `mm_bps` is the announced figure applies the whole call, the rise and every other limit in it, once `MARGIN_RISE_NOTICE` = 86,400 seconds (24 hours) have passed since the latest of the announcement, the exchange's last pause change (`Exchange.pause_changed_at`, 6.9 Pause) and the market's last entry into or exit from PAUSED (`pause_changed_at` of the extension, written by `restrict_market_v4` and `resume_market_v4`). So a rise lands only after a full day in which the announcement stood and neither the exchange nor the market was paused: a pause, even one taken and lifted inside the day, starts the day again at its end. Before then the call is `MarginRiseNotDue` 327 and the announcement stays. The checks run again at the application, on the market as it then is. Applying clears the announcement (both fields back to 0), so a figure once applied needs a fresh announcement to be applied again.
- **Refusals of a rise**, announcement or application, checked after `LeverageChangeUnsafe`: while `Exchange.paused` is set, `MarginRiseWhilePaused` 326, since a paused exchange refuses `deposit_v4` and every order (`require_admission`) while `liquidate_v4` and `liquidate_range_v4` run, so a seat a rise put under maintenance could neither add margin nor reduce before the keeper took it over; while the market is PAUSED, `MarketPaused` 31, for the same reason on that market; and on a market with no extension, `MarginRiseNeedsExt` 328, since it has nowhere to record the announcement (every perp the launch lists has one, SOL-PERP from the migration).
- **The take-back.** A call that raises no maintenance (a fall of `mm_bps`, a change of `im_bps` alone, or a call that leaves `mm_bps` as it is, whatever other limit it changes) applies at once, paused or not, and takes back a standing announcement: both fields return to 0 (`Rise::record`), so the figure sent again later is a new announcement with a new day. The admin takes a rise back by sending the market's limits with `mm_bps` as it stands, which needs no restriction; a limit changed while a rise waits for its day takes the rise back the same way. A refused call records nothing, a call naming `mm_bps` 0 among them (`InvalidMarketParams`, from the bounds of `MarketLimits::apply_to`): there is no announcement of 0. An announcement nobody takes back stands until it is applied or replaced, however long that is, and the same figure sent again then lands by the rule above with no new notice.

Why a day: it is the runbook's promise made the program's rule. A day covers every trader's waking hours wherever they are, and many runs of the crank and the keepers, and still fits the operator's daily rounds (`docs/LAUNCH.md`, "After the switch": the exchange is unpaused with SOL-PERP alone as soon as the bots run, and each rise lands one a day). Why the pause stamps restart it: a day that held a pause is not a day in which a trader could act, so no transaction can raise maintenance with less warning than a full day of open trading, whatever it does to the pause in between, a rise and a pause in one transaction among them.

### 5.4 The house skew bookkeeping

`house_net_lots` is the signed sum of the base positions of all house seats in the market, in lots. Users' net position is `users_net_lots = -house_net_lots` (derived: in a perp every long has a short, so the sum of all seats is zero and the users are the rest). The house seats are those with the sidecar bit 0 set; the funding skew is computed from users only, so the house maker's positions never count as skew.

The accumulator is in lots, not atoms, so a mark change needs no integration: the atom skew is `avg_lots * mark_at_step`.

```
accrue(ext, now):                                  (no write if now == touch)
  integral += (-house_net_lots) * (now - funding_touch)      checked i128; refusal FundingOverflow
  funding_touch = now

house_delta(ext, now, d):                          d = signed change of all house seats' base in lots
  accrue(ext, now)                                 first, with the old house_net_lots
  house_net_lots += d                              checked i64; refusal FundingOverflow
```

Rules: orders and liquidation call `house_delta` once per fill or liquidation, with the sum of the changes of the house seats among the two counterparties (zero when neither is a house seat, in which case nothing is written). It runs before the fill changes any base position and in the same transaction, so a failed fill leaves it untouched. **The change is staged**: the match computes `d` for the whole call in the plan object and the extension is written once at the commit, together with the book, the sidecar counts and the seats (file 02 5.2); a call that fails or is rolled back leaves `house_net_lots` and the integral exactly as they were. The integral is also accrued at a funding step (6.3) and at a window reset (6.4).

Bounds (derived): `|house_net_lots| <= 2^17 * 2` (`OI_CAP_CEILING` = 2^17 lots, file 02 H2; the code's own `MAX_OPEN_INTEREST_CAP` is 2^24 lots, `state.rs:85`, and the 2^17 ceiling is the tighter one the program enforces); a window lasts at most the time since the last step, which a pause or a dead crank can stretch to days, say under 2^25 seconds (a year); `|integral| <= 2^25 * 2^25 = 2^50`, far below i128 (derived).

## 6. Funding

### 6.1 What is reused unchanged

`funding_rate_micro_bp(params, skew, interest_only)` and `hourly_index_step(rate, mark, carry)` of `crates/engine/src/funding_rate.rs:46` and `:99`, proven in `lean/NoirWire/FundingRate.lean`; the index `BookHeader.funding_index` and its carry `funding_carry` (i32, below 65,536 in magnitude, `state.rs:559-567`) and the scale `FUNDING_CARRY_SCALE` = 65,536 (`state.rs:94`). The program always passes `interest_only = false`; the argument stays in the function, unused (6.6).

```
rate     = clamp( m * ( I + S_max * clamp(skew / scale, -1, 1) ), -cap, +cap )       micro-bp per 8 hours; one division, toward zero
units    = trunc( mark * rate * 65536 / (10^6 * 10^4 * 8) ) + carry                  (hourly_index_step)
delta    = units / 65536  toward zero;   carry' = units - delta * 65536
```

The index is signed quote atoms per lot. `mark` is already quote atoms per lot (`state.rs:78-80`); there is no lot value to multiply by, and no `lot_value` function exists.

### 6.2 The skew the rule sees

`skew` is in quote atoms: `skew = avg_lots * mark_at_step`, where

```
avg_lots = trunc( funding_integral / (now - funding_window_start) )          toward zero, i128 to i64
```

and `mark_at_step` is the market's mark at the step. The denominator is the length of the window the integral actually covers (`funding_window_start` to `now`), not a calendar hour, so an early or late step weighs the skew exactly over the time it was held (6.3, vector 6.8.2).

### 6.3 The step, `update_funding_v4`

Permissionless, once per call, exactly one full hourly step; there is no catch-up. A step runs only when all of these hold, otherwise `FundingNotDue` or the named refusal:

1. gate `core4` is set; the exchange is not paused (`ExchangePaused`); status is not PAUSED (`MarketPaused`);
2. `now >= funding_due`;
3. `oracle_health` is HEALTHY and the mark is fresh (`is_fresh`, `margin.rs:55`);
4. the effective session is open (7.3). While closed or reopening no step runs.

Order of work, in one instruction:

```
accrue(ext, now)
if incident_recorded_since(window_start)  (price.incident.reason != 0 && incident.since >= funding_window_start)
    index unchanged                                  (the discard rule of funding.rs, ported; code: crates/engine/src/funding.rs)
else
    avg_lots = trunc(integral / (now - window_start))
    skew     = avg_lots * mark
    R        = funding_rate_micro_bp(params, skew, false)
    (delta, carry') = hourly_index_step(R, mark, carry)
    funding_index += delta ; funding_carry = carry'  (checked; the index is bounded by the cap and the number of steps)
funding_window_start = now ; funding_touch = now ; funding_integral = 0
funding_due = now + 3600
write risk row funding_index
```

Before the index moves, `|funding_index + delta| <= INDEX_LIMIT` (2^40, file 02 8.1 H7) or the step is refused with `IndexLimitReached`; the window does not reset in that case. A step is bounded by the **ceiling** of the exact figure `mark * cap_bps / 80,000` (the carry can add up to one unit of the previous remainder: 223.90625 gives `delta` 223 with carry 59,392 on the first step, and 224 on the second, so a single step may be 224 although the exact figure is 223.9).

A step that is late by minutes or by days applies one step, with the skew integrated through the time it was late, then sets `funding_due = now + 3600`: the next window is always a full hour, so a step at 3,900 is followed by a window of exactly 3,600 s (an hour boundary would have produced a 3,300 s window and a skew weighted over less time than the rate is charged for). Missed hours are lost by design: funding is a rate on the present, a bounded charge (`cap / 8` of the mark per step, 3.5), and the unbounded alternative, catching up days of steps, would charge a seat for hours a refused crank left unapplied. Applying a missed step later is not possible; the cost to users is that a skipped hour costs them nothing and pays them nothing.

### 6.4 Window resets

Events that start a new window without moving the index: `create_market_v4`, `attach_market_ext_v4`, `resume_market_v4`, `set_price_source_v4`, `reset_price_v4`, `publish_price_v4`, and the change from closed to reopening. Each does:

```
funding_window_start = now ; funding_touch = now ; funding_integral = 0 ;
funding_due = now + 3600                      -- always a full hour away, the same rule as after a step
```

`resume_market_v4` does this **only on an actual transition from restricted to active** (a market that was not restricted keeps its window, so a no-op resume cannot be used to postpone a due step); an exchange unpause is not a market resume and resets nothing (6.5). A rebind zeroes the funding totals as `set_price_source_v2` does today; the index is kept (the carried atoms are the seats' accrued funding).

### 6.5 Pause

No write happens at pause: `set_paused` and `restrict_market_v4` do not touch the extension (an exchange pause would otherwise have to write 56 extensions). After an exchange unpause (which is not a market resume and resets no window), `funding_due` is long past and the stale rule of 7.4 blocks new exposure in the market until a permissionless crank applies one step. No reset is needed: the users' net lots are constant during a pause (no fill can run), and the accrual in 6.3 integrates them through the paused time as well, which is the correct time-weight. As built (6.9, Pause) no extension is written at a pause either, but no paused second is charged: on the next layout `set_paused` records each change of the flag with its time in the exchange account, and the next settle of each clock leaves the paused span out.

### 6.6 Closed markets

While the effective session is closed or reopening, funding is suspended: no step runs and the index does not move (6.3, item 4). The Lean model's `interest_only` path is not used by the program (reserved room in 5.1 for a later closed rule, open point 5). When a market goes from closed to reopening the window restarts (6.4), so the skew held through the closure is not averaged into the first hour after it.

### 6.7 What replaces the old funding rules

For a market that has an extension, the following text of `docs/RULES.md` section 7 stops applying: the recording of `P` and `V` per fill, the premium step formula, and "what moving funding costs". They remain in force for a market that has no extension. The settings the old rule used are restated:

- `funding_interval` is no longer a free setting. It must equal `FUNDING_STEP` = 3,600, so that `funding_fits` (3.5) keeps its meaning: the most one step can move the index is `funding_cap_bps / 8` of the mark.
- The bound `funding_interval <= MAX_FUNDING_INTERVAL` (7 days) does not apply; the interval is a constant.
- `taker_fee_bps > 0` when `funding_cap_bps > 0` is kept as a configuration check (`state.rs:717`). Under the old rule the fee paid for the cost of moving funding; under this rule it carries no funding economics and the clause only keeps the existing combination of settings refused or accepted exactly as before.
- `traded_premium` and `traded_size` stay in `BookHeader` and are zeroed at attach; they are not read.

### 6.8 Test vectors

Every vector is derived from the formulas above.

**6.8.1 The rate and the step.** Users net 1,000 lots held the whole window, mark 100,000 atoms; I = 1,000,000, S_max = 10,000,000, scale = 10,000,000,000, m = 1,000,000 ppm, cap 50 bps (50,000,000 micro-bp: `cap_bps * 10^6`, so not binding).
- `integral = 1,000 * 3,600 = 3,600,000`; `avg_lots = 3,600,000 / 3,600 = 1,000`. `skew = 1,000 * 100,000 = 100,000,000`. `skew / scale = 0.01`. `R = 1 * (1,000,000 + 10,000,000 * 0.01) = 1,100,000` micro-bp (1.1 bp per 8 hours).
- `units = 100,000 * 1,100,000 * 65,536 / (10^6 * 10^4 * 8) = 90,112` (derived: `1.1e11 * 65,536 = 7.208960e15`; `/ 8e10 = 90,112`). From carry 0: `delta = 1`, `carry' = 90,112 - 65,536 = 24,576`.

**6.8.2 A late step, then the next one.** A step runs at 3,900 (the crank was 300 s late). The window 0..3,900 is closed; `funding_due = 3,900 + 3,600 = 7,500`; the new window starts at 3,900. The next step at 7,500 covers exactly 3,600 s, so its denominator is 3,600 and the rate is charged on a skew averaged over the same hour (an hour-boundary due time of 7,200 would have given a 3,300 s window against a full-hour rate, and at 7,200 an old denominator of `now - floor(now/3600)*3600` is zero).
- House net constant -1,000 (users +1,000): integral over 3,600 s = 3,600,000; `avg_lots = 3,600,000 / 3,600 = 1,000`.
- Changing: at 5,000 a fill makes house net -400. `house_delta` accrues `1,000 * (5,000 - 3,900) = 1,100,000`, `touch = 5,000`. At 7,500 the step accrues `400 * (7,500 - 5,000) = 1,000,000`; integral 2,100,000; `avg_lots = trunc(2,100,000 / 3,600) = 583`.
- Stale-funding vector (7.4): the crank runs at 8,000 (500 s after due 7,500); `funding_due = 11,600`. An exposure-increasing order at 8,000 was still allowed (grace to 8,400) and is allowed after the crank until `11,600 + 900 = 12,500`.

**6.8.3 Carry.** Mark 1,000,000, R = 1,000,000: `units = 1,000,000 * 1,000,000 * 65,536 / 8e10 = 819,200`; `delta = 12`, `carry' = 819,200 - 786,432 = 32,768`. Next step: `819,200 + 32,768 = 851,968`; `delta = 13`, `carry' = 0`. Negative R = -1,000,000: `units = -819,200`; `delta = -12`, `carry' = -32,768`; next `-851,968`: `delta = -13`, `carry' = 0`. Two steps charge 25 atoms against an ideal 2 * 12.5 = 25 (exact).

**6.8.4 Quantization.** The whole rate expression is one fraction divided once, rounded toward zero, then clamped (`funding_rate.rs:32-45`, doc comment), so the rate is never larger in magnitude than the exact value and no truncated term can push it the other way. Vector: `skew = -33,333,333`, scale 10^10, I = 1,000,000, S_max = 10,000,000, m = 1,000,000 ppm: numerator over the divisor is `1,000,000 - 33,333.333 = 966,666.667` exactly, and the single division gives 966,666 (below the ideal by 0.667 micro-bp). With `skew = -2,000,000,000` (ratio -0.2) the exact rate is `1,000,000 - 2,000,000 = -1,000,000` and the result is -1,000,000: a net rate of either sign is only ever shortened toward zero. The step truncates toward zero as well and the remainder moves to the carry, so the cumulative index equals the exact sum of the units of its steps to within one atom (`hourly_index_step`, `funding_rate.rs:99`; `FundingRate.lean` `stepCarry`), and one step never moves the index farther than the exact rate.

**6.8.5 Cap.** Stock, `funding_cap_bps` 25, mark 716,500: the exact figure is `716,500 * 25 / 80,000 = 223.90625` atoms per lot per hour. With the carry the first step has `units = 223.90625 * 65,536 = 14,673,920`, so `delta = 223`, `carry' = 59,392` (0.90625 * 65,536); the second has `units = 14,673,920 + 59,392 = 14,733,312`, so `delta = 224`, `carry' = 14,733,312 - 224 * 65,536 = 53,248`. So a single step can reach **224**, the ceiling, and `funding_fits` is checked with 224 (derived). A step that would take `abs(funding_index)` above `INDEX_LIMIT` is refused: with index `2^40 - 100` and a step of +224 the refusal is `IndexLimitReached`.

### 6.9 As built

Code: `crates/engine/src/funding_clock.rs` (the clock) and `programs/noirwire-orderbook/src/instructions/v4_funding.rs` (the extension and its calls). Where it differs from 5.1 to 6.8, this is the contract.

- **The extension**, `MarketExtData`, `["market-ext", id]`, tag `nwmktext`, 256 bytes: 16 `asset_class` u8; 17 to 19 reserved; 20 `base_micro_bp` u32 (`I`); 24 `skew_max_micro_bp` u32; 28 `mult_ppm` u32; 32 `scale_atoms` u64; 40 `funding_index` i64 (the book's index after the last call that settled the clock); 48 the clock, 72 bytes: 48 `due` i64 (end of the step in progress, 0 while idle), 56 `touch` i64, 64 `stepped_at` i64 (end of the last step written: the market's last funding time), 72 `rate` i64 (micro-bp per 8 hours the last step charged, positive when longs pay, 0 when it charged nothing), 80 `house_net_lots` i64, 88 `integral` i128 little endian (the users' lot-seconds of the step in progress), 104 `open_seconds` u32 (the seconds of the step in progress that count: the session open and neither the market nor the exchange paused), 108 `state` u8 (0 idle, 1 running), 109 `session` u8, 110 `exchange_paused` u8 (1 when the exchange was paused at the last settle, see Pause below), 111 reserved, 112 `pauses_seen` u32 (the exchange's `pause_changes` at the last settle, see Pause below), 116 to 119 reserved; 120 `wind_down_price` u64 and 128 `wind_down_shorts` u64 (7.9); 136 `margin_rise_at` i64, 144 `pause_changed_at` i64 and 152 `margin_rise_bps` u16, the announced rise of maintenance and the market's last pause change (5.3); 154 to 255 reserved. Anyone reads it: `decodeMarketExt`, `sdk/src/v4/funding.ts`. The cap is the market's `funding_cap_bps`. The reopening, close and guard fields of 5.1 are not built (7.8).
- **Created by `attach_market_ext_v4`** (admin, with `new_funding` or `sessions` open, file 06 3.2), or on a migrated exchange by `migrate_market_ext_v4` (file 06), which writes the same fields with the clock idle; `create_market_v4` creates none. The market must be a created perp (`MarketExtRefused`); a second attach is `AccountExists`. The attach runs at any status, with open interest or without. The root record lists the market in `market_ext_mask` (Root4 offset 64, file 06) and the row takes `asset_class`. Accounts: admin (s), exchange (w, sponsor), root4 (w), market, book, ext (w, init), risk_page (w), ledger (read, for the house position below), rent vault (w), magic program, then the sidecar and all eight pool pages (w) only while the house seat keeps a position in the pool (W 6 with the fee payer, keys 11, or W 15 and keys 20 with the pool); arguments `market_id u8`, `asset_class u8`, `base_micro_bp u32`, `skew_max_micro_bp u32`, `scale_atoms u64`, `mult_ppm u32`.
- **Settings bounds** (`check_ext_settings`, `FundingSettingsInvalid`), at the attach, at the migration and at every change: `asset_class <= 3`, `scale_atoms > 0`, `1 <= mult_ppm <= 1,000,000` (`MULT_PPM_MAX`: the multiplier never raises the rate), and `base_micro_bp` and `skew_max_micro_bp` each at most `funding_cap_bps * 10^6`, the market's cap in micro-bp. A later `update_market_v4` that lowers `funding_cap_bps` does not recheck them: the rate is clamped to the new cap.
- **`update_market_ext_v4(market_id, settings)`**: admin only (`NotAdmin`), with `new_funding` or `sessions` open (`FeatureGateClosed`), gate `NextOnly` (file 06 3.1). It replaces the five settings under the bounds above. The clock settles first, with the old settings, so each step that ended keeps the settings it ended under and the new ones count from this call. While the market's session is closed the class may change only to one that may close, stock or metal (`SessionNotAllowed`), so a closed market never becomes one that cannot close. A class that moves a perp market to another market group is refused with `GroupChangeUnsettled` (430) while the market's row is unsettled, holds an `owing` mark or is inside its profit wait, here and in `attach_market_ext_v4` (file 08 2.4). The row takes the class. It runs while the exchange is paused. Accounts: admin (s), exchange, root4, market, book (w), price feed, ext (w), risk_page (w) (W 4 with the fee payer, keys 9); arguments `market_id u8` and the settings in the order of the attach (30 bytes with the discriminator). Builder: `updateMarketExt`, `sdk/src/v4/instructions.ts`.
- **Steps.** A step is the market's own `funding_interval`, not a fixed 3,600 (rule 22 is not built): steps end at each multiple of it, the first at the first multiple after the clock starts. A step charges `funding_rate_micro_bp` of the users' average net lots over its open seconds (`open_seconds` above), times the mark, for its open seconds alone: `units = trunc(mark * R * 65,536 * open_seconds / 288,000,000,000,000) + carry` (`STEP_DENOMINATOR`; for 3,600 open seconds exactly `hourly_index_step`). It is charged only if at its end the market is healthy, its mark positive and `0 <= end - publish_time <= max_price_age`; otherwise it ends charging nothing, with `rate` 0. A step whose move would overflow the index moves neither the index nor the carry. The mark at a step's end is the last one synced before it, so a step is charged only when a sync landed within `max_price_age` before its end; whoever syncs last before the end picks among the prints since the crank's last sync, which moves the step by at most the price change over one crank interval, or voids it when that sync dislocates the market.
- **Catch-up, and why no caller can move the outcome.** Every input of a step (the house position, the positions it is charged to, the session, the market's pause, the mark, the health, the publish time, the settings, the switch below) changes only in a call that settles the clock first: `update_funding_v4`, `sync_price_v4`, `set_session_v4`, `place_order_v4`, `place_shared_order_v4`, `vault_place_v4`, `fire_triggers_v4`, `liquidate_v4`, `liquidate_range_v4`, `set_price_source_v4`, `reset_price_v4`, `publish_price_v4`, `restrict_market_v4`, `resume_market_v4`, `update_market_v4` and `update_market_ext_v4`. The exchange's pause is the one input changed by a call that settles nothing; the exchange records each change with its time, and the next settle places it (Pause, below). Settling writes every step that has ended, in closed form, with the inputs in force since the last settle. So what each step charges is a function of time and of the input changes alone, never of when, how often or whether anyone called: a missed call is written by the next one (this replaces "missed hours are lost" of 6.3), a repeated call writes nothing, and a call before a step ends succeeds and writes nothing (`FundingNotDue` is not built). Whoever holds a position when a step ends pays that step, even when the step is written later by the call that changes the position. The property tests of `crates/engine/tests/funding_clock.rs` check it: any schedule of extra calls gives the same index, carry, rate and last step as none, and as a second-by-second model; `whoever_holds_when_a_step_ends_pays_it_when_the_clock_settles_before_the_fill` checks the seats' equity. `place_shared_order_v4` names the extension after the budget (writable for a market with one) and settles the clock before it writes any risk.
- **The house position.** The house is one seat: the seat the admin last gave a shared budget, which the root record keeps (`Root4.house_seat` at offset 40, the seat index plus one, 0 for none, and `house_owner` at offset 44, the first 20 bytes of the owner the budget was given to; `HouseSeat`, `crates/engine/src/funding_clock.rs`). The record counts the seat only while it is open and held by that owner, so a seat given back, and taken by anyone, is never the house's. `house_net_lots` is the house seat's base on the market, whatever moved it: every call whose engine work can move a base (`place_order_v4`, `vault_place_v4`, `place_shared_order_v4`, `fire_triggers_v4`, `liquidate_v4` and `liquidate_range_v4`) reads the house seat's base on the market before the engine and after it (`house_lots`, inline or in the pool) and moves `house_net_lots` by the difference through `house_moved`, after the clock settled at the start of the call (`HouseCount`, `v4_funding.rs`). So its shared quotes' fills, its own orders, a fired exit of it, its liquidation and a takeover it makes all count, and the imbalance part counts the change from that call on. Backfill: `attach_market_ext_v4` starts `house_net_lots` at the base the house seat holds on the market then, reading the ledger (read) and, while the house seat keeps a position in the pool, the sidecar and all eight pool pages after its fixed accounts (`ChainIncomplete` without them). `enable_shared_budget_v4` writes the record and is refused `HouseSeatBusy` while another open seat held by its recorded owner is the house seat, and `HouseSeatNotFlat` for a seat that is not the house seat already and holds a position on a market with an extension, which no clock counted; `close_budget_v4` clears the record when the seat is flat on every market with an extension or no longer held by that owner, and keeps it otherwise, so the close itself never waits and the admin can always stop new shared orders at once, while the seat's remaining position is counted at every fill until it is flat (`HouseSeatBusy` 304, `HouseSeatNotFlat` 305). Neither the record nor the owner prefix tells anything the budget account, readable at `["budget", seat]`, does not already tell. Property test: over random shared quotes, own orders, user orders, liquidations and mark moves on four markets, `house_net_lots` moved this way equals the house seat's position on every market after every call (`house_net_lots_equals_the_house_seat_position_after_every_call`, `crates/engine/tests/shared_orders.rs`); the program test `every_call_that_can_move_a_position_counts_the_house_seat_around_its_engine_work` (`funding_tests.rs`) pins the call points, and the funding story checks the clock against the seat on the local network. The insurance seat's backstop positions are not counted as the house's (the registry of section 9 of file 02, with seat 1 always house, is not built).
- **The switch.** With `new_funding` clear, a market with an extension runs the current rule as before; the first call after the bit is cleared stops a running clock and drops every step it had not written, ended or not. To keep the steps that ended, send `update_funding_v4` for every market with an extension before `set_features_v4` in the transaction that clears the bit (`clearing_the_rule_drops_the_steps_not_yet_written_and_a_settle_sent_first_keeps_them`). With it set, each market's clock starts at the first call that touches it and charges nothing before (send `update_funding_v4` for every such market in the transaction that sets the bit).
- **Pause.** No second counts while the market is paused (status PAUSED) or while the exchange is paused: neither part of the rate is charged for such a span, and nothing of it is charged after the resume, whatever the schedule of settles. The market's pause is settled on both sides, since `restrict_market_v4` and `resume_market_v4` settle the clock first. `set_paused` names no market and settles nothing, so on the next layout it records each change of the flag in the exchange account instead (`Exchange::set_paused_at`, `state.rs`): `pause_changes` u32 counts the changes, `pause_changed_at` i64 is the rollup time of the last one and `pause_gap` u32 the seconds from the one before it (at most `u32::MAX`), in what were the exchange's last 16 reserved bytes; a call that does not change the flag records nothing, and the current layout records nothing (the bytes stay zero there). The clock keeps the count it last saw (`pauses_seen`) and, at each settle, splits the span since the last one at the recorded changes (`pause_spans`, `crates/engine/src/funding_clock.rs`): with one or two changes since the last settle, each part is counted exactly, so the clock stops at the pause and starts at the unpause. **A resume waits for every clock to see its pause.** With three or more changes between two settles the record no longer places the earlier ones, and no rule over a bounded record can charge them independently of the schedule: the same record can follow a pause inside a step that a settle at the step's end saw, or a pause after it that no settle saw. So on the next layout `set_paused` resumes only while every running clock has settled since the last change, which is the pause (`saw_last_pause_change`, `crates/engine/src/funding_clock.rs`, read by `clocks_saw_pause`, `instructions/v4_funding.rs`): the resume names, read only after its two accounts, the root record and then the extension of every market the record lists with one, in market order (`MarketExtMissing` when one is left out), and is refused with `PauseNotSettled` (306) while a running clock has not settled since the pause; an idle clock never holds it, and a pause is never refused. Any settle in the pause will do, the crank's `update_funding_v4` each minute or one the admin sends with the resume. A clock therefore finds at most two changes since its last settle, a resume and the pause after it, each part is counted exactly, and what every step charges, its index, carry and rate, depends on the pause changes alone, never on who settled when; no paused second is ever charged. The branch for three or more changes stays as a guard, unreachable on the next layout: it takes the part before the last two as paused, as does a part where the flags at the two settles disagree with the count. As built a resume names 2 + 1 + the markets with an extension: 14 keys at the launch's eleven markets; a legacy transaction holds about 35 keys, so past about 30 markets with an extension the resume needs an address lookup table (open point). A running clock settles while either is paused (the current rule still refuses), and a step is charged only with a fresh, healthy mark at its end. There are no window resets (6.4): every change settles first instead. Tests: `crates/engine/tests/funding_clock.rs` (`a_paused_market_is_charged_nothing_and_its_resume_charges_nothing_back`, `a_recorded_pause_no_call_settled_charges_exactly_the_unpaused_seconds`, `more_than_two_recorded_changes_between_settles_charge_none_before_the_last_two` (the guard), `a_resume_needs_a_settle_in_its_pause_and_then_no_schedule_changes_the_step` (a pause at 90, a resume at 91 and a pause at 92 of a 100 s step: settled only at 95, or at 89 and 95, the resume is refused; settled once in the pause, every schedule charges the same 91 s), `an_idle_clock_never_holds_a_resume_and_a_running_one_until_it_settles_in_the_pause`, and the properties `a_recorded_pause_is_never_charged_whatever_the_settles`, `a_recorded_pause_with_two_changes_at_most_between_settles_charges_exactly_the_unpaused_seconds` and `with_a_settle_in_every_pause_no_schedule_of_calls_changes_the_index_the_carry_or_the_rate`, over random pause changes, a settle anywhere in each pause and random extra settles, against a second-by-second model), `programs/noirwire-orderbook/src/funding_tests.rs` (`an_exchange_pause_no_settle_lands_in_is_charged_nothing_on_the_next_layout`, `the_current_layout_records_no_pause_change`, `the_next_layout_resumes_only_once_every_running_clock_has_settled_since_the_pause`), and on chain `tests/v4/funding.ts` ("resumes the exchange only once every running clock has settled since the pause, and charges no second of the pause").
- **The calls.** `update_funding_v4` (anyone): exchange, market (w), book (w), price feed, risk page (w), root4, and then the extension (w) when `market_ext_mask` lists the market, or `MarketExtMissing`; it writes the extension's `funding_index` and the row's. `schedule_funding_v4` adds root4 after the magic program and the extension after it; a task scheduled before the attach is refused `MarketExtMissing` from then on and is scheduled again. `sync_price_v4` adds root4 after its accounts and, for a market with an extension, the extension (w) with the book writable; it settles the clock at the mark before the sync. The crank sends `update_funding_v4` for every finished perp every 60 s (`ops/crank-funding.ts`).
- **The extension in the other calls.** Every other call that settles the clock names the extension at a fixed place: for a market `market_ext_mask` lists, writable and with the book writable (`MarketExtMissing` when the extension is read only, `ConstraintMut` when the book is; another account at that place is refused by the loader), and for any other market read only at its address, which need not exist. Writable accounts with the extension, without the fee payer and the pages: `place_order_v4`, `liquidate_v4` and `liquidate_range_v4` 7 (was 6; the extension after stats4); `fire_triggers_v4` 7 (was 6; after the instructions sysvar); `set_price_source_v4` 5 (was 4; root4 then the extension at the end); `reset_price_v4` 5 (was 3: the book and the extension; root4 then the extension at the end); `publish_price_v4` 4 (was 2: the book and the extension; at the end); `restrict_market_v4` and `update_market_v4` 4 (was 2: the book and the extension; root4 then the extension at the end); `resume_market_v4` 3 and its own page (was 1: the book and the extension; after the price feed, before the pages). The SDK builders take `withExt` (`sdk/src/v4/instructions.ts`); the keeper and the crank pass it from root4's `marketsWithExt` (`ops/keeper-layout.ts`, `ops/crank.ts`). The extension's Anchor declarations do not mark it `mut`, so the IDL shows it read only in every one of these calls: a client built from the IDL must mark it writable for a market with an extension, as file 07 3 says for `place_order_v4` (`v4_funding::named_ext`).

## 7. Sessions

**As built, 7.8 is the rule.** Sections 7.1 to 7.7 are the design: the reopening state, the frozen and valuation marks, the close guard, `FundingStale` and the table of 7.6 are not built, and where they differ from 7.8, 7.8 is what the program does.

### 7.1 States and who changes them

States: 0 open, 1 closed, 2 reopening. A market of class 1 (stock), 2 (index) or 3 (metal) can change session; class 0 refuses (`SessionNotAllowed`). The stored session is changed only by `set_session_v4`, signed by the admin or by the session authority (open point 3); the program has no calendar and derives nothing from the date.

| from | to | allowed when |
| --- | --- | --- |
| open | closed | always recorded, whatever the mark (`set_session_v4` reads no price). A close at a mark that is zero, older than `max_price_age` or not HEALTHY leaves the market no frozen mark until a print published no more than `max_price_age` before the close, or after it, reaches its row (7.5). The unbuilt design's conditions (health, pause, `close_age_max`) are not built |
| closed | reopening | 7.2 |
| reopening | closed | same as open to closed |
| open | reopening | not allowed (`SessionTransitionInvalid`) |
| any | open | not an instruction; reopening becomes open by the clock (7.3) |

Safety by default. A forgotten close leaves the session open with a feed that goes stale: the existing stale rules apply and nothing new is accepted. A dead keeper after a close leaves the market closed: no new exposure can be taken. Both fail safe. A late close is recorded: the market closes when its calendar says, so it never trades, and never reads as silent to a wind-down (7.9), outside its hours. Its legs count at their edge (7.5), its holders' withdrawals wait for a print after the close, as they would on an open market with a stale feed, and the session bot says so once.

### 7.2 Reopening

`set_session_v4(to = REOPENING)` reads the oracle inside the instruction and syncs it before it changes the session. Steps:

1. status must not be PAUSED and `oracle_health` must not be DISLOCATED (`ReopenRefused`);
2. read the source observation and run **every validator `sync_source` runs** on it (not in the future, newer than the previous source time, positive, `now - publish_time <= max_price_age`, and the gap clocks), plus: its `publish_time` must be newer than the frozen mark's `publish_time` (`ReopenNeedsFreshPrice`);
3. gap `g` from the frozen mark to the observed target, compared **by exact cross-product against the bands, never as a floored basis-point number**: `|target - frozen| * 10,000 > band_bps * frozen` (the floored `gap_bps` of `price.rs:185` turns a gap of 100.9 bp into 100 and so lets it past a 100 bp band). `jump_band_bps >= max_move_bps` is a setting rule (5.2), so the three cases are ordered and disjoint:
   - `g <= max_move_bps`: ordinary `sync_source`; the mark follows.
   - `max_move_bps < g <= jump_band_bps`: the target is accepted as the new mark in one step (a new branch `sync_reopen` of `price.rs`, only reachable from this instruction), **through the same validators and the same persistence**: it stores the accepted source observation and its mark and time together, so a later sync sees one consistent previous source. `Price.accepted_at = now`. Afterwards the resulting health is read: the reopening below happens **only if the health is HEALTHY**; otherwise the call succeeds with the market still closed.
   - `g > jump_band_bps`: ordinary `sync_source` runs, which opens an `ORACLE_DISLOCATED` incident (`price.rs:215`). The instruction succeeds; the session stays closed. A second confirming print on the same side at least `min_publish_gap` later settles it (mark jumps, `ORACLE_SETTLING` for `settle_window`, status REDUCE_ONLY); the admin's `resume_market_v4` is needed as today. Then `set_session_v4(REOPENING)` is called again. The confirming prints are applied by `sync_price_v4`, which is **allowed while CLOSED when the health is not HEALTHY** (and only to confirm: it may not move a healthy frozen mark), so the recovery is reachable from the closed state; there is no state in which the market is stuck, and the band is never a refusal.
4. when the health is HEALTHY after step 3: session = REOPENING, `session_changed_at = now`, `reopen_until = now + reopen_window`, and the funding window restarts (6.4). The risk row is rewritten (mark, publish_time, status, session, reopen_until, session_changed_at, health, incident_open).

Vector (exact gap): `max_move_bps = 100`, frozen mark 100,000, target 101,009: the exact gap is `1,009 * 10,000 = 10,090,000 > 100 * 100,000 = 10,000,000` (100.9 bp), so it is **not** the ordinary case (the floored 100 passed it). With `jump_band_bps = 500` it takes the one-step branch; with `jump_band_bps = 50` the setting is refused (`SessionParamsInvalid`, below `max_move_bps`).

Close (open to closed): `session = CLOSED`, `session_changed_at = now`, `reopen_until = 0`; the mark is not changed, so the stored mark is the frozen close mark and no second copy exists. While closed and healthy, `sync_price_v4` is refused (`SessionClosed`), so the frozen mark cannot be moved by anyone. While closed and **not healthy** it is allowed as the confirming path above. **While the health is not HEALTHY the valuation mark is disabled** (7.5), through the whole recovery until the market is healthy again.

### 7.3 The effective session, read at the time of use

The stored session is not the session in force. Every reader computes, from the row or the extension:

```
effective_session(session, reopen_until, session_changed_at, publish_time, now):
  if session == REOPENING and now >= reopen_until and publish_time > session_changed_at:  OPEN
  else session
```

Two conditions end a reopening: the window has passed, and the mark has been refreshed since the reopening, i.e. its `publish_time` is later than `session_changed_at` (a second, independent oracle print, newer than the one that reopened the market). If the oracle does not advance, the market stays in REOPENING, which is reduce-only; no write and no permissionless transaction is needed to end it, and none can end it early.

### 7.4 Stale funding at read time

An order that adds exposure in market `m` is refused (`FundingStale`) when `now >= funding_due + FUNDING_GRACE`, read from the order's own market extension. So is a stop that would fire as an entry. A reduce-only order and a cancel are never refused for it. The rule is not stored in risk rows: it concerns only the market the order trades. The same test applies **to a resting maker on each fill**: a maker whose fill would grow its exposure in a market whose funding is stale is released like a failing maker (a verdict, the match continues), so a stale market cannot be grown through its resting book. Vector: `funding_due` 7,500, grace 900: an exposure-increasing order is refused from `now = 8,400`; a crank at 8,000 sets `funding_due` to 11,600, and the order is accepted again until 12,500.

### 7.5 Which mark each purpose reads

A live mark is `usable_mark` (`margin.rs:63`): healthy, fresh, and the effective session open. A valuation mark is the price of a position held in a market that may be closed:

```
valuation_mark(row, now):
  if live mark exists -> mark
  else if effective_session == CLOSED
          and row.mark > 0
          and now - session_changed_at <= CLOSED_VALUATION_MAX
          and row.oracle_health == HEALTHY and row.incident_open == 0     -> row.mark   (frozen)
  else if effective_session == REOPENING
          and row.mark > 0
          and row.oracle_health == HEALTHY and row.incident_open == 0
          and row.publish_time > row.session_changed_at - 1                -> row.mark   (the reopening mark: the fresh healthy synced print that reopened the market)
  else none -> existing stale/dislocated refusal
```

A zero mark is never a valuation price (a market that never had a mark has nothing to freeze, and a zero would value a long at nothing and so free its collateral). The reopening branch exists because a reopening market has a mark that is neither "live" (its session is not open) nor frozen (the session is not closed); without it a seat holding a leg there would be unvaluable for the whole window. The valuation mark is disabled whenever the health is not HEALTHY, through the whole recovery (7.2).

A frozen mark is a valuation price only: it is never an action price. The mark of a closed market is therefore treated as fresh for valuation, equity and margin, for at most 7 days (`CLOSED_VALUATION_MAX`, proposed); past that, the existing stale rules apply and block withdrawals as they do today (`require_fresh_positions`, `margin.rs:364`).

Guard: a position in a closed or reopening market adds `close_guard_bps` of its notional to the seat's initial margin requirement (not to maintenance). **The guard is applied wherever the initial requirement is computed**: the order and withdrawal checks, the valuation cache of file 02 5.5 (which reads one `im_eff_bps` per leg, so a closed leg carries `im_bps + close_guard_bps`), and the isolated move-out of file 02 4.4. Vector, long 1,000 lots, mark 716,500: notional 716,500,000 atoms; initial margin at 2,000 bps = 143,300,000; guard at 300 bps = 21,495,000; required initial margin 164,795,000 (derived).

**Withdrawals, as built** (`withdraw_v4` and `withdraw_by_key_v4` while bit 9 `sessions` is set; `withdrawal_price` and `meets_initial_margin_to_withdraw` of `crates/engine/src/margin.rs`). Each cross position is valued at one price. On a wound-down market (7.9) that price is the settlement price, which its risk row holds as its mark (`wound_down` 1, file 08 2.5); nothing more is named. Otherwise a fresh mark counts as it always did. A position whose mark is not fresh is valued at the frozen mark of its closed market, by the test a liquidation uses (file 08 6.1: the row closed and HEALTHY, the mark not zero, fresh at the close or published since, and the close at most `CLOSED_VALUATION_MAX`, seven days, ago). At a settlement price the position is valued at that price. At a frozen mark `M` it is valued at the edge of its group's planned gap that hurts it, `g` the root record's `gap_bps` of the group its risk row's asset class gives (file 08 2.1 and 2), read while bit 9 is set whatever bits 10 and 11 say: a long at `floor(M * (10,000 - g) / 10,000)`, a short at `ceil(M * (10,000 + g) / 10,000)`. Either way the position's loss at that price counts in full and its profit counts as zero, so a gain no live price has confirmed is never paid out and a seat takes out only what survives the gap its group is planned to take at the next open; a group whose gap was never set (zero) gives a closed leg no price. Its initial margin is `im_bps` of its worst-case lots at the frozen mark or the settlement price, with no close guard: the guard above is not built, and a liquidation widens nothing either. Everything else stands. The seat must meet initial margin after the debit. The holds of file 08 3.2 and 4 come first, and a wound-down market settles while it holds a position, so then collateral is held for every seat, or under bit 12 above the principal only. A position with no such price is refused `StalePrice` as before: an open market whose feed is silent, a close more than seven days ago or already stale, a health that is not HEALTHY, a closed market whose group has no planned gap. Isolated positions are not part of the cross account and are not read. When every position's mark is fresh, and whenever bit 9 is clear, a withdrawal is exactly what it was. A withdrawal that names an extension is refused by the risk page loader, as it is while bit 9 is clear: the settlement price is read from the row, never from a named account (test `a_withdrawal_naming_an_extension_is_refused`). A transfer between the seat's balances (`transfer_between_balances_v4`) and a vault's cash moves keep the rule before this one: every position needs a fresh mark, so a seat with a closed leg whose feed is silent moves nothing out of collateral by either until the mark is fresh, and neither is ever softer than a withdrawal (test `the_debit_a_move_or_a_vault_cash_move_makes_values_no_frozen_mark`). Vector (`crates/engine/tests/frozen_withdrawals.rs`): `im_bps` 2,000, `mm_bps` 1,000; the group's planned gap 2,500 bps; collateral 10,000 atoms, long 10 lots bought at 1,000 (`quote` -10,000); the market closes at a mark of 1,100 and its feed goes silent. The long is valued at the gap's lower edge, `floor(1,100 * 7,500 / 10,000) = 825`, where it loses `10 * (1,000 - 825) = 1,750`, counted in full, so the counted equity is 8,250, and the initial margin is `10 * 1,100 * 2,000 / 10,000 = 2,200`: 6,050 may be withdrawn (`2,200 * 10,000 = 22,000,000 >= 22,000,000`) and 6,051 is refused `InsufficientMargin`, where a fresh mark of 1,100 would let 8,800 out. Frozen at 900 instead, the edge is 675, the loss there 3,250 and the margin 1,800: 4,950 passes and 4,951 is refused. With no gap set for the group, either is refused `StalePrice`. Why the edge and not the frozen mark: valued at a frozen 1,000, a seat of 50,000 long 100 lots bought at 1,000 could take out 30,000, everything above the initial margin of 20,000, and owe 10,000 when the market reopened at 700; with the planned gap of 2,500 it is valued at 750, takes out at most 5,000, and still holds 15,000 at 700 (test `a_withdrawal_at_a_frozen_mark_leaves_the_seat_solvent_at_its_groups_planned_gap`).

**Liquidations, as built.** A liquidation counts each cross leg of its target by the kind of its market, read from the risk row in this order: wound down (its settlement price, loss in full, profit as zero); a mark that may act (`liquidation_mark`: full value); anything else, frozen or not (loss in full and profit as zero at the edge of `max(gap of its group, MIN_GAP_BPS)` that hurts it, from the stored mark; for a dislocated feed the last accepted mark, never the dislocating print). `MIN_GAP_BPS` is 500, so a group whose sizing was never set still gives an unpriced leg an edge. A slot with no base has no price exposure and counts in full. Maintenance is at the stored mark, so an unpriced leg never lowers the requirement. Only the market liquidated is taken over, at its live mark less the penalty, and the penalty per lot is capped by counted equity, so no penalty is ever charged out of unconfirmed profit. A leg that cannot be priced is never an error and never a shield: it counts for no more than its loss, so no leg makes a seat harder to liquidate. Vector (`a_frozen_winner_never_props_up_a_losing_crypto_leg`, `crates/engine/tests/closed_valuation.rs`): `im_bps` 2,000, `mm_bps` 1,000; group 1's planned gap 2,500 bps; collateral 1,000. On market 0 the seat is long 10 bought at 1,000 and the mark is 900 (value -1,000). On market 1, a closed stock market with a frozen mark of 1,300, it is long 10 bought at 1,000. At the frozen mark the equity would be `1,000 - 1,000 + 3,000 = 3,000` against a maintenance of `900 + 1,300 = 2,200`, so the frozen winner would carry the loser. Counted, the stock leg's edge is `floor(1,300 * 7,500 / 10,000) = 975`, its value -250, and the counted equity `1,000 - 1,000 - 250 = -250`, under 2,200: the seat is liquidated on market 0 at exactly 900, with no penalty (counted equity is not positive), and the stock leg is untouched.

Bound, for that rule. Let `g` be the planned gap of a frozen leg's group. After a withdrawal that passed at a frozen mark `M`, the seat's counted equity covers `im_bps` of each position at `M` with the leg already valued at the edge of its gap, and the leg's equity only rises from that edge toward `M` and past it. So wherever the leg reopens within `g` of `M`, its other positions unchanged, the seat holds at least that initial margin: it is solvent whatever it withdrew. A long is also at or above maintenance at every reopening at or above its edge: there its equity is at least `im_bps` of its notional at `M`, maintenance at the edge is at most `mm_bps` of that notional, and above the edge equity rises by the position's size a price step while maintenance rises by `mm_bps` of it. A short's maintenance at its edge is `mm_bps` of a notional up to `g` larger than at `M`, so the gap promises it solvency, not maintenance. The band bound holds too: when `(im_bps - mm_bps) * 10,000 >= b * (10,000 + mm_bps)`, the seat is at or above maintenance at every reopening price `P` with `|P - M| * 10,000 <= b * M`, long or short, since its counted equity is at most its equity at `M` and covers `im_bps` of each position at `M`, a move of `b` takes at most `b` of the position's notional, and maintenance at `P` is at most `mm_bps * (10,000 + b) / 10,000` of it. The band is what a market accepts first after a silent close: a larger move dislocates it (section 8, the settling window), which holds every collateral withdrawal until it settles. At the launch settings of 2,000 and 1,000 and a planned gap of 2,500, the seat of the vector that took 6,050 is at or above maintenance down to a reopening at 673, 38.8% below its frozen mark, and solvent down to 605, 45%, the gap and the initial margin together. Gap risk is not the same with or without the withdrawal: a seat that takes out all it may keeps only the initial margin past its gap's edge, so a reopening more than `g` and `im_bps` beyond `M` leaves it in debt where a seat that withdrew nothing may stay solvent. That residue is the planned gap's own, which the group rule of file 08 2.3 sizes insurance for; within the planned gap a withdrawal leaves no debt. Tests: `a_withdrawal_at_a_frozen_mark_leaves_the_seat_solvent_at_its_groups_planned_gap`, and the properties `a_withdrawal_at_a_frozen_mark_leaves_the_seat_solvent_anywhere_inside_its_groups_planned_gap`, `a_withdrawal_at_a_frozen_mark_leaves_the_seat_at_maintenance_at_any_reopening_inside_the_band` and `with_every_held_market_fresh_the_valuation_marks_change_nothing`.

### 7.6 What each purpose may do

**As built, 7.8 is the whole rule and this table is not built.** There is no reopening state, no frozen or valuation mark beyond the liquidation row and the withdrawals 7.8 names, no close guard and no `FundingStale`, so the REOPENING and Incident columns and every row that depends on them do not apply. What runs: while closed, an order that is not reduce-only is refused `SessionClosed`, and a reduce-only order or a fired exit fills only where each fill shrinks its maker; the other purposes do not read the session (7.8 names them), the mark keeps following its feed, and funding counts no closed second.

**One total table.** Every purpose has an answer in every row; "incident" means `oracle_health != HEALTHY` (DISLOCATED or SETTLING, or a stale feed); a transition is the moment a state changes, and the rule of the new state applies from that transaction on.

| Purpose | CLOSED | REOPENING | OPEN | Incident (any session) |
| --- | --- | --- | --- | --- |
| Place, resting limit that adds exposure | refused (`SessionClosed`) | refused | allowed (funding not stale, health, status) | refused (existing rules) |
| Place, reduce-only (including a standalone exit) | allowed with the unwind rule below; rests; does not fill at a stale price except as the rule allows | allowed, same rule | allowed | allowed (status gate of the existing rules) |
| Cancel (any order, any record) | allowed | allowed | allowed | allowed |
| Fill as taker | only a reduction under the unwind rule | same | allowed with margin | reductions only |
| Fill as maker (resting) | only a reduction; a maker whose fill grows its exposure is released | same | allowed; stale funding releases a growing maker (7.4) | reductions only |
| Liquidate a position in this market | refused (the frozen mark is not an action price) | refused | allowed | refused for this market |
| Liquidate a seat in another market with a leg here | allowed, this leg counted at the edge of its frozen mark (7.5) | allowed, this leg at the reopening mark | allowed | allowed, this leg counted at the edge of its last accepted mark (7.5); the unconditional liquidation guarantee holds (file 02 10.2) |
| Withdraw collateral | allowed when the existing checks pass, each leg here at `valuation_mark` and the guard in the initial margin | same | allowed | refused when a leg has no `valuation_mark` or the existing stale rules hold it |
| Fund, deposit | allowed (adds cash only) | allowed | allowed | allowed |
| Vault equity, vault deposit and withdrawal | refused while the vault holds a position here: it reads only a live mark | refused until the effective session is open | allowed | refused |
| Trigger fire, entry | refused | refused | allowed | refused |
| Trigger fire, exit (stop-loss, take-profit; reduce-only) | refused (the frozen mark is not an action price) | allowed only with a fresh healthy synced mark (`publish_time > session_changed_at`) and the order's own price bound | allowed | refused |
| `move_isolated_v4` into a bucket here | refused | refused | allowed | refused |
| `move_isolated_v4` out of a bucket here | allowed with the cross requirement using the guard (file 02 4.4) | same | allowed | allowed only if valuation exists |
| Funding step | suspended | suspended | runs | refused while not healthy |
| `sync_price_v4` | refused when healthy; **allowed when not healthy** (confirming only) | allowed | allowed | allowed |

Transitions. Open to closed: the instruction refuses unless healthy, no incident and a fresh mark (7.1), so no seat is left in a half-valued state. Closed to reopening: only when 7.2 leaves the health HEALTHY; the funding window restarts; the valuation mark switches from frozen to the reopening mark in the same transaction. Reopening to open: by the clock (7.3), nothing is written, and the same rows now read `usable_mark`. Any state to incident: the valuation mark is disabled for the market and the "Incident" column applies at once; recovery is the settling path of 7.2.

The unwind rule for a reduce-only order or fill in a market that is closed or reopening: a fill is allowed only if it does not increase the absolute base position of either counterparty and does not flip either's sign; a maker whose fill would grow its exposure is released like a failing maker (a failing maker fill is a verdict that releases the maker and the match continues). This matters because the price of a closed market's book is stale: a reduction at a stale price is not allowed to build exposure on the other side.

Vector: the unwind rule. Seat A long 100, seat B short 100, a reduce-only sell of A for 60 against B's reduce-only buy for 60: both absolute positions fall to 40, the fill is allowed. A reduce-only sell of A for 60 against a maker C that is flat and **buying** 60 (the only way to meet a sell): C would go from 0 to long 60, absolute position grows; C is released, the order does not fill.

### 7.7 Setting numbers for the stock safety thresholds

`jump_band_bps` 500 (5 percent, proposed) is the most a gap may be, at reopening, for the market to open on one print. It is a setting because the real calendar behaviour is not yet measured. Planning figures (measured by the owner across four weekends: NVDA and TSLA typically 0 to 2.5 percent, AAPL and GME typically 0 to 1 percent, up to about 4 to 12 percent on event days) put 5 percent above a normal gap and below an event gap. An event gap above the band takes the slower, confirmed path of 7.2, step 3. The 100 bp rise limit of `mm_bps` (5.3) is only a **rate limit per update**, not a bound on risk.

Insurance sizing for the open interest cap of a stock market is the rule of `docs/RULES.md` lines 1093-1118: `open_interest_cap <= insurance / (mark * (g - penalty))` with `g` the **largest unliquidated move the admin plans for**, which for a stock market is the event gap (about 12 percent, the top of the measured range), not the jump band of 5 percent and not the 5 percent fast-path band: the jump band only decides which reopening path is taken, and an event gap above it is exactly the loss the insurance must hold. Example (derived, hypothetical figures): insurance 50,000 USDC = 50,000,000,000 atoms, mark 716,500, g 12 percent, penalty 2 percent: `50,000,000,000 / (716,500 * 0.10) = 697,836` lots (rounded down) (with g at 5 percent the same figure would be 2,326,122 lots, 3.3 times too many). Stress is **aggregated across markets**: stock gaps on a weekend are correlated, so the sum over markets of `open_interest_cap * mark * (g - penalty)` for the markets that can gap together is kept below the **free** insurance balance (file 02 10.4 item 4), and the cap of every one of them is set no higher than 131,072 lots (2^17) at launch. This is an owner rule when setting the caps, not a check in the program (the program's own ceiling is `MAX_OPEN_INTEREST_CAP` = 2^24 lots). As built, file 08 2 makes it a check in the program while gate bit 10 is set, with the planned gap and a share of insurance per group of markets that gap together, and file 08 2.6 shows that the 131,072-lot ceiling fails every group at 500 USDC of insurance. A leverage change grandfathers existing positions and resting orders: they are never closed by it, and only the next opening is judged at the new setting (5.3).

### 7.8 As built

Code: `programs/noirwire-orderbook/src/instructions/v4_sessions.rs` and `change_session`, `session_trading` of `crates/engine/src/funding_clock.rs`. Where it differs from 7.1 to 7.7, this is the contract.

- Two states, open (0) and closed (1). Reopening, the guard of 7.5, `FundingStale` (7.4) and the refusal of `sync_price_v4` while closed are not built: a closed market's mark keeps following its feed. The close conditions of the unbuilt design are not built: a close reads no price (7.1). The frozen mark of 7.5 is built for withdrawals (7.5, "Withdrawals, as built"), and only for the closed state; a liquidation counts every leg as 7.5, "Liquidations, as built", says (file 08 6.1). The market liquidated, the liquidator's markets and fills still need a live mark.
- `set_session_v4(market_id, session)`: signed by the admin or by `Root4.session_authority` when it is not the default key (`SessionSignerInvalid`); the market must have an extension. Closing needs `sessions` (bit 9, file 06 3.2) open (`FeatureGateClosed`); opening is never gated, so no market is left closed by a cleared bit. Only a stock (1) or metal (3) market closes; crypto (0) and index (2) are always open (`SessionNotAllowed`; the index class differs from 7.1). A value other than 0 or 1, or the session the market already has, is `SessionTransitionInvalid`. A close reads no price: a late one is recorded (7.1). The clock settles first; the row takes `session` and `session_changed_at`. It runs while the exchange is paused. Accounts: signer (s), exchange, root4, market, book (w), price feed, ext (w), risk_page (w); arguments `market_id u8`, `session u8`.
- `set_session_authority_v4(authority)`: admin only; writes `Root4.session_authority` and nothing else (the default key for none). Accounts: admin (s), exchange, root4 (w).
- While closed, `place_order_v4` reads the row's session (`stored_session`): an order that is not reduce-only is refused `SessionClosed`; a reduce-only order matches as under the exchange's stop, so each fill only shrinks its maker and a maker that would grow is released. Cancels, withdrawals of free collateral (which read it only to value a leg whose feed is silent, 7.5), `move_isolated_v4` in either direction (no close guard on a move out, unlike the two `move_isolated_v4` rows of 7.6; file 02 4.9 item 4), exits set and cancelled, liquidations (at the mark, which keeps following its feed: unlike 7.6, a liquidation in a closed market lands) and funding calls do not read the session. `fire_triggers_v4` reads it too, with `session_trading(stored_session(pages, market_id)?, true, trading)` before it fires: a fired exit is reduce-only, so while the market is closed it may fire, and each of its fills may only shrink its maker. `place_shared_order_v4` does not read it yet; it takes `session_trading(stored_session(pages, market_id)?, false, trading)` before it matches.
- Funding stops entirely while closed, and while the market or the exchange is paused (6.9, Pause): the clock counts no open second, so neither the base rate nor the imbalance part is charged, and nothing of the closed or paused span is charged after the market opens or resumes again, with no jump at the reopening. Tests: `crates/engine/tests/closed_sessions.rs` and `crates/engine/tests/funding_clock.rs`.
- A held stock or metal position whose feed goes silent while its market is closed does not block the seat's withdrawals while bit 9 is set: for up to seven days after the close a withdrawal values the leg at the edge of its group's planned gap that hurts it, read from its frozen mark, its loss there in full and its profit as zero (7.5, "Withdrawals, as built"). The leg itself still cannot be closed until the feed publishes again (a fill needs a live mark), and the seat can withdraw nothing while the leg has no such price: the market is open with a silent feed, the close is more than seven days old or its mark was already stale (a late close, 7.1), the health is not HEALTHY, or the group's planned gap was never set. Users are told before the stock and metal markets open (`docs/LAUNCH.md`, "What users are told").
- The session bot (`ops/sessions.ts`) treats a scheduled close as due `CLOSE_LEAD_MS` (30,000 ms, `ops/session-plan.ts`) before its scheduled time, two rounds of 15 s, so that one failed round still lands inside the feed's last 10 s; the open time is unchanged. The program records every close it is sent; a close it refuses with `SessionTransitionInvalid` was closed already. A close that landed with no frozen mark (its mark older than `max_price_age`, zero or not HEALTHY at the close) is an ALERT once, naming why. Any other refusal (bit 9 closed, the key, a wound-down market) is said and sent again every round. It reads the calendar from its image and, with `SESSIONS_OVERRIDE_FILE`, an override file it reads at its start and whenever the file changes (`ops/session-override.ts`): unscheduled closures added to a schedule, in the schedule's local time, and markets the admin closed by hand, which it keeps closed until they are taken out of the file. So an unscheduled closure needs no new image, and the bot never reopens a market the admin closed. An edit it cannot read is an ALERT and the last good file stands.
- The asset class is the one rule of `may_close` in `crates/engine/src/funding_clock.rs`; `SessionFields::can_change_session` of `crates/engine/src/session.rs` reads it, so both agree that crypto and index never close.
- Error numbers (file 06 12.3): 220 `SessionClosed`, 221 `SessionNotAllowed`, 222 `SessionTransitionInvalid`, 223 `FundingSettingsInvalid`, 224 `SessionSignerInvalid`, 225 `MarketExtMissing`, 226 `MarketExtRefused`; 227 to 234 spare. The numbers 10 gives these names are not used.
- **The calendar and the session bot** (`ops/session-calendar.ts`, `ops/session-calendar-data.json`, `ops/sessions.ts`, `make rehearsal-sessions` and `make mainnet-sessions`). The calendar is data: for each schedule (`usEquity` for class 1, `metals` for class 3; classes 0 and 2 have none and are never named), open spans a weekday in New York time, whole days closed, early closes and spans closed by hand, with the dates it covers; past them its answer is unknown and nothing acts on it, and each bot says so 60 days before. US equities open 09:30 to 16:00 on trading days, 13:00 on an early close; metals Sunday 18:00 to Friday 17:00 with the daily break 17:00 to 18:00, closed on Good Friday, Christmas and New Year's Day, halted from 13:30 on the other US holidays. The metals dates are a schedule of the market's usual hours, not read from the oracle: confirm them against the recorder (open point 2) before metals launch. Every round (15 s) the bot reads the root record and each market's risk row and sends `set_session_v4` only for a market whose stored session differs from its schedule, signed by the key the root record names as session authority (it sends nothing, and says so, while the root record names another); so it is idempotent and safe to restart at any moment. A close waits while `sessions` is clear; an open never waits. A session that differs from its schedule for longer than `SESSIONS_ALERT_AFTER` (120 s) is an ALERT line, again every three minutes, and a line when it ends. Both ways fail safe as 7.1 says: a close the bot misses leaves the market open on a feed that may go stale; an open it misses leaves the market closed.
- **The crank and the keeper on a closed market.** Since the mark follows the feed while closed, the crank keeps syncing a closed market. A silent feed there is said once, not alerted every three minutes, and a price incident there, or within `CRANK_REOPEN_GRACE` (1,800 s) after the market opens, is alerted and not counted toward the crank's give-up, so a gap at an open never restarts the crank and stops every other market's sync. The keeper does not count a closed market's "stale price" toward `KEEPER_STALE_GIVE_UP`. A stale row, on a closed or an open market, never shields its holders' seats on other markets from liquidation: the leg counts at its edge (7.5, "Liquidations, as built"; file 08 6.1), so the seat is judged more strictly, never less. The keeper's own choice of targets (`ops/`) must count such a seat as liquidatable for this to act.

### 7.9 A dead-feed wind-down (gate bit 14, `wind_down`)

A perp market whose price feed has stopped for good is closed at one settlement price, which the program bounds, and every position on it is then settled at that price by anyone. The money rule is in the engine (`crates/engine/src/wind_down.rs`), and three instructions carry it, all built (`programs/noirwire-orderbook/src/instructions/v4_wind_down.rs`): `start_wind_down_v4`, `settle_wound_down_v4` for one seat and `settle_wound_down_range_v4` for a range of seats. With bit 14 clear, file 08 7 says what happens instead.

**The record.** A wound-down market keeps 16 bytes in its extension (6.9), at offset 120, in what were reserved bytes: `wind_down_price` u64, the settlement price, then `wind_down_shorts` u64, the short lots not yet settled (`WindDown`, 16 bytes). Both are zero on a market that is not wound down, so a market is wound down exactly when `wind_down_price` is not zero. A market with no extension cannot be wound down (`MarketExtMissing`).

**The start.** `start_wind_down_v4(market_id, price u64)`, signed by the starter, bit 14 open (`FeatureGateClosed`), next layout only. The starter is the admin when its key is the exchange's admin, and anyone otherwise:

| Starter | Waits | Price | While the exchange is paused |
| --- | --- | --- | --- |
| admin | `dead_after` of silence | any inside the band below | allowed |
| anyone else | twice `dead_after` of silence | the last accepted mark, exactly (`WindDownPrice` otherwise) | refused, `ExchangePaused` (30) |

So a dead market does not stay open because the admin cannot act, and a stranger picks no price. Accounts: starter (s), exchange, root4, market (w), book (w), price feed, the oracle price account, extension (w), the market's risk page (w). After the gate, the program refuses a signer other than the admin while the exchange is paused (`ExchangePaused`), a market with no extension (`MarketExtMissing`), and an oracle price account other than the one the market's feed is bound to (`WrongPriceAccount` 141: the start must name `PriceFeed.binding.account`, so no other account can hide an observation the feed still publishes). It reads that account's observation with the checks every price sync makes (RULES 9, checks 1 to 7), and a read that fails refuses the start with the read's own code (142 to 147, or a size the account cannot hold): a start proves silence from a publish time the program itself read from the bound account, never from the absence of one. It then settles the market's funding clock (6.9), and the engine admits the start (`start_wind_down`). The engine's refusals, checked in this order, change nothing:

| Code | Name | When |
| --- | --- | --- |
| 315 | `WindDownState` | the market is not a perp, or it is wound down already |
| 314 | `WindDownEarly` | the market is bound to a source whose record has a publish time of zero, its session is closed, the feed has not been silent for `dead_after` seconds (twice that for anyone but the admin), or its mark is no older than `max_price_age` |
| 316 | `WindDownPrice` | the price is zero or above `MAX_PRICE`, the market has no mark, the price is outside the band below, or anyone but the admin gives a price other than the mark |

- **Silence.** `newest` is the latest of four times: the mark's publish time, the source record's (the newest observation the source gave, whether the mark took it or not), that of the observation the bound oracle account holds now, read in the same instruction, and `PriceFeed.incident.since`, when the market's last incident opened. The feed is silent once `now - newest >= dead_after`, or `now - newest >= 2 * dead_after` for anyone but the admin. A time after `now` is never silent. On a market bound to a source, a source record whose publish time is zero is a source the market has taken no observation from since it was bound, and refuses the start (`WindDownEarly`) whatever the other times say. The mark must also be older than the market's `max_price_age` (`WindDownEarly`), so the settlement price the row takes as its mark can never read fresh. `dead_after` is set by `set_loss_settings_v4` together with `profit_wait` (file 08 3.3); a change of `profit_wait` applies at once to waits already running, since each read adds the stored figure to the last settling time (file 08 4.2).
- **A changed source.** A change of price source (`set_price_source_v4`, RULES 9 `rebind`) on a market that holds a position or an order keeps the mark, zeroes the source record and opens an incident at the time of the change, so silence is never counted from before the source last changed; on an empty market it clears the mark, and a market with no mark is refused (`WindDownPrice`). So a feed that still publishes, even one no crank syncs, is never wound down, and neither is a market whose source changed less than `dead_after` seconds ago, nor one bound to an account that holds no observation that can be read. The cost is that a feed whose oracle account is gone, or no longer reads, cannot be wound down at all. A market bound to no source (feed 0, which a test network's build alone creates and whose mark the oracle key publishes) has no account to read and no source record, so its mark and its incident are its only clock; any other build refuses its start with the read's code.
- **A closed session.** A market whose stored session (its risk row's `session`, 7.1) is closed is refused (`WindDownEarly`): its feed is silent by design while closed, so a weekend or a holiday proves nothing. While it is open, the time the session last changed (the row's `session_changed_at`) is a fifth time in `newest`, so silence counts only from the last opening, never across a closed span. A crypto or index market, never closed, has a `session_changed_at` of zero, which changes nothing. Every close is recorded (7.1), so a stock or metal market's silence restarts at each open, and its feed can be found dead only between `dead_after` after an open and the close. `dead_after` is capped for that (`docs/LAUNCH.md`, loss settings): the program cannot check it, having no calendar. Anyone but the admin waits twice as long inside the same session, so under that cap the anyone path reaches a crypto or index market after `2 * dead_after` of silence, a metal market while `2 * dead_after <= 79,200`, and a stock market only while `dead_after <= 9,900`; above that a stock market is wound down by the admin alone (test `anyone_starts_a_scheduled_market_only_inside_one_session`, `crates/engine/tests/wind_down.rs`).
- **The band.** The settlement price `P` must lie within the market's own `max_move_bps` of the last accepted mark, compared exactly, never as a floored basis-point figure: refused when `|P - mark| * 10,000 > max_move_bps * mark`. That band is the move `funding_fits` (3.5, RULES 12) sizes maintenance for: a seat at maintenance survives one move of `max_move_bps` with more than its penalty left. So a price inside the band leaves every seat that was at or above maintenance at the last mark at or above zero, and only a seat that was liquidatable already can end in debt. The admin picks `P` inside the band from where the asset trades elsewhere, and anyone else takes the last mark; the program checks no more than that.

On success the status becomes PAUSED, the health SETTLING while the market holds a position (HEALTHY at once when its open interest is zero), and the record takes `P` and, as `wind_down_shorts`, the open interest, since total long equals total short. The source record, the funding index and every seat stay as they are. The start writes the settlement price into its market's risk row as the mark, with `wound_down` 1 (file 08 2.5), and every later write of the row keeps both; the row's `publish_time` stays the dead feed's, which the start required older than `max_price_age` and which no call can change on a wound-down market, so that mark is never fresh; and a wound-down row reads stale to every freshness check whatever its times (`MarketRisk::is_fresh`), so no live branch can read it. The maker's fill check, which by RULES 6 reads every leg at its stored mark fresh or not, counts the leg at the settlement price until the seat is settled: what its settlement pays. The price feed account stays read only. The risk row is rewritten without a debt mark or an owing mark: a `debt_waits` or `owing` a takeover left on the row (file 08 4.5) is cleared, since the market's legs are settled at `P` from then on, never at a mark, and the market is SETTLING while any lot on it is held, which holds profit by itself (test `the_start_clears_the_mark_of_its_market_and_its_settling_holds_profit`).

**From then on** nothing trades the market or takes the wind-down back. PAUSED already refuses every order on it, whatever sends it (an own, shared or vault order, a fired exit or trigger), and every liquidation on it (`MarketPaused`). `sync_price_v4`, `set_price_source_v4`, `reset_price_v4`, `publish_price_v4`, `resume_market_v4`, `restrict_market_v4`, `update_market_v4`, `update_market_ext_v4` and `set_session_v4` refuse a wound-down market with `WindDownState`. Cancels run as always, and so does a move of money out of an emptied isolated bucket. A seat that still holds a position on the market is valued everywhere with that leg at the settlement price, its loss in full and its profit as zero (7.5), may be liquidated on any other market, and withdraws naming nothing more while bit 9 is set (7.5, "Withdrawals, as built").

**Funding.** A step charges nothing once the mark is older than `max_price_age` (6.9), so the dead feed stopped funding well before the start. The start settles the clock, and the market is PAUSED from then on, so the clock counts no second after the start and the funding index never moves again: funding stops at the start, and every position is settled against that frozen index.

**Settlement.** `settle_wound_down_v4(market_id, seat u32)`: anyone, on a wound-down market only (`WindDownState`), next layout only. The market's own record admits it, never bit 14: the bit gates the start alone, so clearing it once a wind-down has started stops further starts and nothing else, and the market's settlements go on to the last seat rather than leave it half settled with every collateral withdrawal held. It runs while the exchange is paused, as a liquidation does: it admits no money and no risk, only closes positions at `P` and pays debts, and what keeps a winner's gain in custody until the last debt is recorded is the settling health (Withdrawals, below), which holds while paused or not. A settlement reads bit 11 as it stands at the call, so a change of bit 11 mid-run changes the cap only for the seats settled after it. `settle_wound_down_range_v4(market_id, start u32, count u16)` settles each seat of `start..start + count` the ledger holds, in order, in one call, so a keeper settles a table of thousands in calls that fit the compute limit; one group room is shared by every seat of the call. Both name exchange, root4, ledger (w), market (w), book (w), price feed, extension (w) and Stats4 (w, where the call publishes the market's open interest as every call that moves it does, tests `a_settlement_publishes_the_markets_open_interest` and `every_instruction_that_moves_open_interest_names_stats4`), then the risk pages by rising page number, the market's own writable (that page alone while bit 11 is clear, every perp market's while it is set, and every page writable while bit 12 is set), then, once the pool is on, the sidecar and all eight pool pages, writable. Each rewrites the market's risk row, and with bit 12 set marks the markets whose mark may not act that a settlement leaves a debt on (step 6; `DebtMarkUnnamed` when such a market's page is named read only, and the call changes nothing). For the named seat the engine (`settle_wound_down`):

1. releases every resting order of the seat on the market, both sides, shared quotes included;
2. settles the position's funding at the frozen index;
3. closes the position at `P` with the trade every fill uses (`apply_trade`): the quote and `base * P` land in the money the position lives in, collateral for a cross position and the bucket's cash for an isolated one, so a profit is realized in full and so is a loss, and the position's generation moves on as at every close;
4. pays a debt the close leaves exactly as a liquidation pays one (`settle_shortfall`, file 02 10.4): a cross account left flat below zero, or an isolated bucket left flat below zero, is paid by the insurance seat, then by the fee seat, each from its collateral above zero; what neither pays stays the seat's or the bucket's debt, is added to the market's `uncovered_shortfall` and moves `debt_epoch`. Unlike a liquidation, the status stays PAUSED;
5. lowers the open interest by a long position's lots, or `wind_down_shorts` by a short position's;
6. and then, with bit 12 set and a position closed, the call marks the debt the seat's account is left with, as a takeover does (the engine's `settlement_debt_marks`, file 08 4.5): when the account then holds no leg that may act (a mark that may act, on a market not paused), wound-down legs aside, and its equity as a withdrawal values it is below zero or cannot be computed, the market of each of its legs that may not act, wound-down legs aside, takes `debt_waits` on its row, so profit waits until that mark may act again; when it still holds a leg that may act and is below zero as a liquidation counts it, the market of each such leg takes `owing`. A seat's state never fails the call: a dislocated, stale or paused leg elsewhere reads as a leg whose mark may not act. With bit 12 clear nothing is marked.

There is no fee, no penalty and no reward: the caller gets nothing and pays only its transaction. Nothing is divided, so nothing is rounded and no rounding can favour anyone: each seat moves by exactly its position's value at `P`.

A seat that holds nothing on the market, was settled already or is not open is a success that changes nothing, so a settlement may be sent any number of times, in any order. An isolated bucket the close empties returns its cash above zero to collateral, as at every close (file 02 4.5). A cross account that still holds positions on other markets is not judged here: its collateral, below zero or not, waits for its other legs, as after a liquidation (file 02 10.4). Once settled, the slot is empty and the exits it listed protect nothing, so `reap_exits_v4` releases them for anyone (file 01 12.6); a cross slot is then free for another market, and an isolated one once its owner returns it to cross (file 02 4). When the last position is settled, the open interest and `wind_down_shorts` are both zero and the health returns to HEALTHY. The market stays PAUSED and wound down for good.

**No seat holds the others.** A settlement names no account of its own: the accounts are the market's, the risk pages and the pool's, the same for every seat, so no seat makes a call too large, and a range a keeper halves down to one seat does less than a liquidation of that seat would (it releases the seat's orders, at most `MAX_OPEN_ORDERS` = 32, from a book of at most 1,024 a side, as a liquidation does, and matches nothing; derived, not measured). Seat by seat, from the code (`crates/engine/src/wind_down.rs`): a seat that is not open, holds no slot on the market or holds a slot with neither a position nor an order is a success that changes nothing; a pool position is read and written through the pool pages every settlement names once the pool is on, and none exists before; an isolated position closes into its bucket, which returns its cash to collateral or has its debt paid; the insurance and fee seats hold no position to settle, since no order and no liquidation acts for them (`ReservedSeat`), and as payers they pay only from their collateral above zero, never an error; a house seat's lots are counted around the engine as in a liquidation; a group room spent to zero makes the insurance seat pay nothing, never an error. What is left is arithmetic: a close whose money lands beyond the balance cap of RULES 12 (2^62 atoms, `BalanceCapExceeded`) or beyond 64 bits on the way (`MathOverflow`). A position on the market is worth at most `MAX_OPEN_INTEREST_CAP * MAX_PRICE` = 2^59 at `P`, so only funding owed beyond 2^62 atoms, which no seat could carry unliquidated, reaches it. The range does not wait on such a seat: the engine leaves a seat whose settlement it refuses for its own numbers exactly as it was, so `settle_wound_down_range_v4` passes over it and settles the rest. It logs `seat <n> not settled: <error>`, the engine's name for the refusal, for each seat it passed over and returns them in its return data, each a u32 little endian, the first 256 of them (1,024 bytes, the most return data holds); a call that passed over none returns no data. Any other refusal is no seat's own (a broken invariant, a pool page that does not read) and fails the call: a settlement that finds the invariant of its market broken fails the whole range and leaves the call's seats as they were, never passing the seat over (test `a_broken_invariant_fails_the_range`). `settle_wound_down_v4` returns the refusal of its seat. A seat passed over keeps its position, so the health stays SETTLING and withdrawals stay held until it settles: the log names it.

**Group caps (bit 11).** With bit 11 set the insurance seat pays at most the room of the market's group (file 08 3.1), shared by every settlement of one call, and of a cross account's debt only what this close lost, the fall of its collateral in the call; the fee seat pays the rest and what it cannot is recorded. The call adds what the insurance seat paid to the row's `insurance_spent`, and a call that records a shortfall under the cap sets `loss_capped`, as a liquidation does.

**Withdrawals while it runs.** The health stays SETTLING until the last position is settled, so every collateral withdrawal is held as during a settling gap (file 08 3.2), or with bit 12 profit waits (file 08 4.2; with bit 15 the open incident holds every seat, and the wait after the last settlement holds the seats that traded during it, the settled ones among them), and the fee seat's collateral cannot be collected. Without that hold a winner settled first could take its gain out before a loser's debt is recorded. A spot withdrawal is never held.

**Money.** While a wind-down runs, longs need not equal shorts on the market (M9 of file 02 12 holds there again only at the end), so I1' of file 02 2.2 needs one more term. What holds after every call is I1' with each position on the wound-down market valued at `P`:

`I1' left side + P * (sum of base still held on the wound-down market) = booked`

A settlement leaves the left side unchanged: the close moves the position's value at `P`, `quote - base * (F - checkpoint) + base * P`, into cash, and a debt payment only moves money between seats. Once every position is settled the added term is zero and I1' holds as before. The engine computes the part a wind-down can move, every seat's collateral and bucket cash and every position with the wound-down market's at `P`, over a seat table (`wound_down_value`).

**Order.** Settlements may come in any order. What a close puts into each seat's cash is the same in every order, and so are the totals: what the insurance seat paid, what the fee seat paid and what was recorded. When the insurance and fee seats cover every debt, every seat ends the same in every order. When they cannot, debts are paid as they are settled, first settled first paid, as liquidations pay them, so which debtor keeps more of its debt depends on the order; the debtors together end the same, no debtor ever ends above zero for it, and every other seat ends the same.

**What users are told**, before the start and in the app once it has run: which market, the settlement price, how it was chosen and when; that trading on it has ended; that every position on it is closed at that price, with funding as it stood when the feed went stale and no fee, and that anyone, a keeper included, may send the settlement for any seat; that resting orders and exits on it are cancelled; that collateral withdrawals are held for every seat until the last position is settled, and why; and that a loss beyond a seat's money is paid by the insurance fund and then the fee seat as far as they reach, the rest recorded as a shortfall that holds withdrawals until it is covered.

**Tests.** `crates/engine/tests/wind_down.rs`: each refusal, worked cases of cross and isolated seats with and without a debt and a room, and properties over random books of cross and isolated seats: the identity above after every settlement, a second settlement of a seat changing nothing, and every settlement order giving the same seats, totals and final state as described under Order; a seat its own numbers refuse left exactly as it was while the next seat settles. `programs/noirwire-orderbook/src/wind_down_tests.rs`: the program's refusals in their order (the start's oracle account included), each changing nothing; an observation the bound oracle account holds keeping the feed alive; a read that fails, a source with no observation taken, a change of source and a closed session each refusing the start; anyone starting after twice the wait at the last mark, refused while the exchange is paused, and the admin starting while it is (`anyone_starts_after_twice_dead_after_at_the_last_mark`, `anyone_is_refused_while_the_exchange_is_paused`, `the_admin_starts_while_the_exchange_is_paused`); a range being the single calls in order, with one group room across it; a range passing over a seat near the balance cap and naming it, while the single call returns its refusal; every call that would move a wound-down market refusing it; settlements running while the exchange is paused; and with bit 14 clear no start running while a wind-down already started still settles. The story `tests/v4/wind-down.ts` (`tests/v4-wind-down.test.ts`) winds a market down on the local network and settles its seats over the ledger in ranges.

## 8. Instructions

All instructions are `Gate::ActiveOnly` (file 06 3.1; as built `Gate::NextOnly`) and `core4` (bit 0) of `Root4.gates` must be set (as built, only `create_market_v4` reads `core4`: the price calls, the resume and the restriction read no feature bit, so a closed switch never stops a price from following its feed); no bit is read per asset class (bit 7 is `shared_budget`, file 06 3.2; there is no stock market bit): `attach_market_ext_v4` and `update_market_ext_v4` need `new_funding` (bit 3) or `sessions` (bit 9), and `set_session_v4` needs `sessions` to close a market (7.8), never `sync_price_v4` or a resume. With a bit clear an instruction refuses `FeatureGateClosed` (194). File 06 owns the bits and the gate table; this file names no gate of its own. Each handler reads its own row with `require_gate!`; the new names are added to `INSTRUCTION_GATES` (`programs/noirwire-orderbook/src/layout.rs`). The exchange paused flag refuses all of them except `restrict_market_v4`, `resume_market_v4` and cancels; as built, `sync_price_v4`, `set_session_v4`, `attach_market_ext_v4`, `update_market_ext_v4`, `update_market_v4` and the clock's `update_funding_v4` run while the exchange is paused too, and no paused second is charged (6.9). "w" is writable; W counts writable accounts including the fee payer, and Keys counts every account key including the program. Sizes are as of the layouts above; the book and the market account sizes are those of the existing `create_market_v2`.

Common accounts: `exchange` (r unless said), `root4` (r unless said), `market` (the existing `Market` account of the id), `book`, `price` (the existing `PriceData`, 16 + 24 + 40 + 72 + 24 = 176 bytes, `state.rs:401`), `ext` (this file), `risk_page` (page `id / 8`). **Rent sponsor** (README convention): an instruction that creates or grows an account lists `exchange (w, sponsor)`, `rent vault (w)` and `magic program`, as the live `create_market_v2` and `extend_ledger` do (code `programs/noirwire-orderbook/src/instructions/setup.rs:246-290`); a sealed account also lists its permission account and the permission program.

| Instruction | Signer | Accounts in order | W | Keys | Arguments (bytes) |
| --- | --- | --- | --- | --- | --- |
| `create_market_v4` | admin | admin (w), exchange (w, sponsor), root4 (w), market (w, init), book (w, init), tape (w, init), price (w, init), ext (w, init), risk_page (w), rent vault (w), book permission (w), permission program, magic program, system program, ledger (w), sidecar (w), seat 1 home page 2 (w) | 14 | 18 | `MarketSettings` (existing, as `create_market_v2`), `decimals u8` (3, 5 or 8), `asset_class u8`, `exit_limit u8`, the funding and session settings of 5.2 (u32 x5, u64, u16 x2, as the table in 5.1) |
| `attach_market_ext_v4` | admin | admin (w), exchange (w, sponsor), root4 (w), market, book, ext (w, init), risk_page (w), rent vault (w), magic program | 6 | 10 | `market_id u8`, `asset_class u8`, the four rate settings (6.9) |
| `update_market_ext_v4` | admin | admin (w), exchange, root4, market, book (w), price, ext (w), risk_page (w) | 4 | 9 | `market_id u8`, `asset_class u8`, the four rate settings (6.9) |
| `update_market_v4` | admin | admin (w), exchange, root4, market (w), ext (w), risk_page (w) | 4 | 7 | the settings it may change: `MarketLimits` fields, `im_bps`, `mm_bps`, `close_guard_bps`, the funding settings, the session settings, `exit_limit` |
| `resume_market_v4` | admin | admin (w), exchange, root4, market (w), book (w), price, ext (w), risk_page (w), heap (r), the other six risk pages (r) | 5 | 16 | none |
| `restrict_market_v4` | admin or guardian | signer (w), exchange, root4, market (w), price, ext, risk_page (w) | 3 | 8 | `status u8` (REDUCE_ONLY or PAUSED) |
| `set_price_source_v4` | admin | admin (w), exchange, root4, market (w), book (w), price (w), ext (w), risk_page (w) | 6 | 9 | feed account (32), `decimals u8`, `base_decimals u8`, `quote_decimals u8` |
| `reset_price_v4` | admin | admin (w), exchange, root4, market (w), book (w), price (w), ext (w), risk_page (w) | 6 | 9 | none |
| `publish_price_v4` | oracle (the exchange's oracle key, as `publish_price`) | oracle, exchange, root4, market, book, price (w), risk_page (w) (ext (w) once the extension exists) | 4 | 9 | `market_id u8`, `price u64`, `publish_time i64` |
| `set_session_v4` | admin or session authority | signer (w), exchange, root4, market (w), book (w), price (w), ext (w), risk_page (w), oracle account (r) | 6 | 10 | `to u8` (1 or 2) |
| `sync_price_v4` | anyone | payer (w), exchange, root4, market (w), book, price (w), ext, risk_page (w), oracle account (r) | 4 | 10 | none |
| `update_funding_v4` | anyone | payer (w), exchange, root4, market, book (w), price, ext (w), risk_page (w) | 4 | 9 | none |
| `grow_book_v4` | admin | admin (w), exchange (w, sponsor), root4, market (w), book (w), rent vault (w), magic program, system program | 5 | 9 | new capacity `u16`; the market capacity is fixed for life in everything but this one growth, owned by the record file; no risk row or extension field changes |

Per-instruction rules.

- `create_market_v4`: id must be the lowest clear bit of `created_mask` unless the admin names a free id; id `< 56` (`MarketIdOutOfRange`); bit clear (`MarketAlreadyCreated`); `decimals` in 3, 5, 8 (`DecimalsInvalid`); `MarketSettings` pass `check` (3.5); extension settings pass 5.2; sets `created_mask` bit (and `perp_mask` for a perp); status starts REDUCE_ONLY and the first mark leaves it reduce-only until `resume_market_v4` (existing rule); window start per 6.4; writes the row with `present` bit set. As built (`instructions/v4_markets.rs`), the admin names the id, with no limit on the count of perps; an id past 55 is `InvalidSettings` and an id already created `AccountExists` (`MarketIdOutOfRange` and `MarketAlreadyCreated` are not built), and the market's risk page must exist.
- `attach_market_ext_v4`: the market exists, has no extension, status REDUCE_ONLY or PAUSED, and no recorded shortfall; zeroes `traded_premium` and `traded_size`; keeps `funding_index` and `funding_carry`; window start per 6.4.
- `update_market_v4`: leverage rule of 5.3; no change to kind, tokens, tick, lot or capacity (`MarketLimits::apply_to` bounds list, `setup.rs`); rewrites the row. As built (`instructions/v4_settings.rs`): admin (s), exchange, market (w), book, price feed, risk_page (w), root4, ext, so W 3 and keys 9, and W 5 with the extension and the book writable for a market with an extension, whose clock settles first (6.9); arguments `market_id u8` and the `MarketLimits` of `update_market_v2` (89 bytes with the discriminator), under the same bounds and refusals; like `update_market_v2` it reads no feature bit and runs while the exchange is paused. A rise of `mm_bps` is announced by one call and applied by the same call sent a full unpaused day later (5.3).
- `resume_market_v4`: as `resume_market` (`treasury.rs`); requires health not DISLOCATED, **the market heap ready** (file 01 12.8) and **all seven risk pages** (no recorded shortfall anywhere, file 02 10.7); resets the funding window (6.4) only on an actual transition from restricted to active; the session is untouched; rewrites status and health in the row. As built (`instructions/v4_markets.rs`), the pages are those of every perp market and of the market resumed, by rising page number (4.4).
- `restrict_market_v4`: a guardian may only restrict (REDUCE_ONLY or PAUSED), never loosen; rewrites the row; writes nothing in the extension (6.5). As built it settles the clock of a market with an extension first (6.9), with the accounts of `update_market_v4`, and when the status enters or leaves PAUSED it writes the time in the extension's `pause_changed_at` (5.3); `resume_market_v4` does the same when it resumes a paused market.
- `set_price_source_v4`: market PAUSED (as `set_price_source_v2`); lists the **actual bound oracle account** and verifies its exponent equals `-decimals`; **decimals are those the market was created with and never change** (3.2): a rebind keeps unit decimals (code `price_source.rs:186-208` `kept_decimals`) and **keeps a populated market's mark** (re-bound: the next sync follows the ordinary move rules, and the market enters `ORACLE_SETTLING` and REDUCE_ONLY), so no text says the mark resets to 0; a rebind of a closed market is refused except in recovery (health not HEALTHY); `quote_decimals` is 6; window start per 6.4; row rewritten with status, health and incident.
- `reset_price_v4`, `publish_price_v4`: as the existing instructions; they additionally restart the funding window and rewrite the row. They are refused while the effective session is closed. As built they restart no window and read no session: they settle the clock of a market with an extension first (6.9).
- `set_session_v4`: 7.1 and 7.2.
- `sync_price_v4`: ordinary `sync_source`; refused while the stored session is closed **and the health is HEALTHY** (when the health is not HEALTHY it is allowed, 7.2, to confirm a settling print); rewrites the row including status. As built, a perp `create_market_v4` made and `finalize_market` has not yet finished is refused `NotReady`, so the crank and the keeper read the finished perps alone (`finishedPerps`, `ops/keeper-reads.ts`) and never sync it; the crank reads each price account at its binding's exponent, three, five or eight decimals as the program does (`observationIn`); and on the next layout the crank starts no `fire_triggers` pass, which has no next-layout form yet, so no refused pass holds its heartbeat back.
- The settling window under the crank's cadence (`ops/crank.ts` sends the source's newest observation each interval), as on the current layout, since both layouts run the same `sync_source`: a move beyond `max_move_bps` between two syncs holds the mark and dislocates the market; the next sync on the same side at least `min_publish_gap` later moves the mark to the source, sets `ORACLE_SETTLING` until `now + settle_window` and the market reduce-only; syncs inside the window follow the source and stay settling; **the first sync at or after the window's end turns the market healthy**, and from that transaction a liquidation on the market lands again (before it, its status is `StalePrice`, and nothing changes). Health changes only in a sync, so the window ends only when the crank next syncs after it. Proven in `crates/engine/tests/settling_cadence.rs` (a 60 s window, a 10 s crank, a 12% gap: refused at every sync inside the window, liquidated right after the first sync at its end). Not on chain: the local network's price accounts are written once at genesis and owned by an oracle program it does not run, so one account gives one observation, and a market rebound to another account restarts its source record instead of following it.
- **Ending a settling window early.** The operator has one way on either layout: rebind the price source while the market is paused (`set_price_source_v4` here, `set_price_source_v2` on the current layout); on a market with no open interest and no resting order the rebind clears the mark and the incident and leaves it healthy, to take a first mark from the new source. A rebind of a market that holds positions keeps the later window end (`max(settle_until, now)`, `rebind`, `instructions/price_source.rs`), so it never shortens a window. Neither layout has another: `update_market` and `resume_market` refuse while the health is not healthy, and the test networks' price reset leaves the health as it is. So the next layout lacks none the current one has.
- `update_funding_v4`: 6.3. As built (`instructions/v4_funding.rs`) a market with an extension and `new_funding` set is charged by its clock (6.9). Otherwise it lists exchange, market (w), book (w), price feed, risk page (w), root4, applies the live rule (`update_funding`, `instructions/funding.rs`: refused while the exchange is paused, `ExchangePaused`, and reading no feature gate, as file 06 3.1 classes it) and rewrites the row's `funding_index`; `schedule_funding_v4` (file 06 3.4) schedules it.

Worst case per instruction (derived):

- Accounts: `create_market_v4` has 18 keys, 14 writable (the most, with the ledger, the sidecar and seat 1's page); `resume_market_v4` 16 keys, 5 writable; `set_session_v4` and `sync_price_v4` 10 keys, 6 and 4 writable; the others 7 to 12 keys. The most any instruction here writes is 14 accounts against the measured limit of 37 writable accounts per transaction including the fee payer (measured locally). The heap for a new market is created by file 01's `add_heap_v4` in its own transaction.
- Loaded bytes: ext 256 + risk page 800 + price 176 + market account (existing, 160 data + 16 header) + book (existing capacity, `create_market_v2`): the book is the largest and is unchanged by this file; for a margin reader add 7 * 800 = 5,600 for the pages. Far below the measured 64 MiB loaded account data cap.
- Work: constant for every instruction here; the reader of 4.4 does at most 56 row copies and 7 address derivations. Within the assumed 1.4 million compute units and the default 32 KiB heap (the 7 pages are read by reference, not copied into the heap).

## 9. Rules, numbered and testable

1. A market id is below 56 and, once created, never reused.
2. Every per-market mask is a u64; `listed_on(list, id)` is false for an id above 63.
3. A price feed with decimals other than 3, 5 or 8 is refused; the quote feed accepts only 8.
4. `mark = floor(price_int * base_lot * 10^(-decimals + 6 - base_decimals))`; `|e| <= 30`.
5. The row of a created market is present in its page; `present == (created_mask >> (8 * p)) & 0xFF` for each page, else `RiskPageMismatch`.
6. A margin-reading transaction names all 7 pages in order, or is refused.
7. A row is written in the same instruction as every change of a field it mirrors.
8. Funding applies exactly one step per call and only when `now >= funding_due`.
9. A step multiplies by the mark (`hourly_index_step`), so the index is atoms per lot, with carry.
10. `avg_lots = trunc(integral / (now - funding_window_start))`.
11. The integral is accrued before every change of `house_net_lots`, at a step, and at a reset.
12. House seats never count as skew.
13. Funding does not run while the effective session is closed or reopening, while paused, or while the mark is not live.
14. An order that adds exposure is refused at or after `funding_due + FUNDING_GRACE`; a reduce-only order and a cancel are not.
15. Close requires health HEALTHY, mark age at most `close_age_max`, and no incident; reopening requires a print newer than the frozen mark, within `max_price_age`.
16. A gap beyond `jump_band_bps` at reopening opens the ordinary incident and does not refuse; the session stays closed.
17. A closed market's position is valued at the frozen mark for at most `CLOSED_VALUATION_MAX`, with `close_guard_bps` added to initial margin only.
18. Liquidation and trigger entries never act in a closed or reopening market; liquidation of other markets values the closed leg at the frozen mark.
19. A reduce-only fill in a closed or reopening market never increases either side's absolute position and never flips a sign.
20. Reopening ends only when the window has passed and the mark has been refreshed after the reopening.
21. A change of `im_bps` or `mm_bps` needs status REDUCE_ONLY or PAUSED and a rise of `mm_bps` of at most 100 bps. As built a rise lands only when sent again a full day after its announcement, a day in which neither the exchange nor the market was paused (5.3).
22. `funding_interval == 3,600` on every market with an extension.

## 10. Invariants

- N1: for every created market, the risk row equals the values of the market, price and extension at the end of every transaction.
- N2: `funding_touch <= now` and `funding_window_start <= funding_touch`; `funding_due = funding_window_start + 3,600` after a step and after a reset (every window is a full hour).
- N3: `house_net_lots` equals the sum of the base positions of the seats with the house bit, in the market.
- N4: `funding_carry` stays below 65,536 in magnitude (`state.rs:567`).
- N5: the funding index changes only in `update_funding_v4`.
- N6: while the stored session is closed **and the health is HEALTHY**, `Price` does not change; a not-healthy closed market changes only through confirming prints of `sync_price_v4` and the recovery of 7.2. The risk row mirrors status and health after every one of them.
- N9: every purpose has one answer in every session state (7.6), and a valuation mark is never zero and never exists while the health is not HEALTHY.
- N10: `abs(funding_index) <= INDEX_LIMIT` (2^40).
- N7: a stored session of 1 or 2 implies `asset_class != 0`.
- N8: no price decimals other than 3, 5 or 8 is reachable from `set_price_source_v4`.

Error names used by this file, with the numbers of file 06 12.3: 195 `FeatureGateClosed`, 213 `DecimalsInvalid` (a decimals value other than 3, 5 or 8), 214 `RiskPageMismatch`, 212 `FundingParamsInvalid`, 192 `SessionClosed`, and in this file's range 271 `MarketIdOutOfRange`, 272 `MarketAlreadyCreated`, 273 `RiskRowMissing`, 274 `SessionParamsInvalid`, 275 `FundingNotDue`, 276 `FundingStale`, 277 `FundingOverflow`, 278 `SessionNotAllowed`, 279 `SessionTransitionInvalid`, 280 `ReopenRefused`, 281 `ReopenNeedsFreshPrice`, 282 `LeverageChangeUnsafe` (as built 196, file 06 12.3); 283 to 295 are spare. The funding error `IndexLimitReached` is 237 of file 02 13. As built (`programs/noirwire-orderbook/src/errors.rs`, which wins): 194 `FeatureGateClosed`, 195 `DecimalsInvalid`, 192 `RiskPageMismatch`, 193 `RiskRowMissing`, 196 `LeverageChangeUnsafe`, 220 `SessionClosed`, 221 `SessionNotAllowed`, 222 `SessionTransitionInvalid`, 223 `FundingSettingsInvalid`, 224 `SessionSignerInvalid`, 225 `MarketExtMissing`, 226 `MarketExtRefused` (7.8), 314 to 316 the wind-down's (7.9), 326 `MarginRiseWhilePaused`, 327 `MarginRiseNotDue` and 328 `MarginRiseNeedsExt` (5.3); the other names here are not built, and 271 to 279 carry the deposit inbox's codes and 280 to 282 the migration's.

## 11. Failure and refusal behaviour

- Every instruction here is atomic: a refusal changes nothing, including the risk row.
- `set_session_v4(REOPENING)` with a gap beyond the band is not a refusal: the incident opens, the transaction succeeds, the session stays closed (7.2).
- `update_funding_v4` called before it is due, or while the mark is not live, refuses `FundingNotDue` or the existing price refusal; it never changes the index.
- A risk reader with fewer than 7 pages, or a page whose present mask differs from the created mask, refuses and loads no market state.
- A reduce-only order whose maker would grow its exposure in a closed market releases that maker; the order continues to the next maker, and never fails as a whole for it.

## 12. Known faults of the earlier text, checked against the code

| Fault | Verdict | Where in the code, and how this design closes it |
| --- | --- | --- |
| The funding step named a nonexistent `lot_value` and left out the multiplication by the mark | CONFIRMED | the mark is already quote atoms per lot (`state.rs:78-80`); the proven `hourly_index_step` multiplies by it (`funding_rate.rs:99`). 6.1, 6.8.1 |
| The old free funding interval and its fee-based bounds are left unrestated | CONFIRMED | `state.rs:716-738` (`funding_fits`) and RULES 12. Restated in 3.5 and 6.7: interval fixed at 3,600 |
| The oracle accepts only exponent +8 against -8 | CONFIRMED | the parser already accepts 8, 5 and 3 (`ALLOWED_DECIMALS`, `magicblock_oracle.rs:53-56`); only creation binds the default. 3.2: wire the chosen decimals through creation once, quote guard kept at 8 |
| Funding window after a late step is shorter than an hour; due time on an hour boundary; denominator zero at 7,200 | CONFIRMED | `funding_due = now + 3600` (6.3, 6.4); vector 6.8.2 |
| One step can exceed the exact cap figure (223.9 gives 224 with carry) | CONFIRMED | 6.3 and 6.8.5 bound by the ceiling; `funding_fits` retested |
| The reopening gap is floored so 100.9 bp passes a 100 bp band; bands may overlap; a one-step branch ignores health | CONFIRMED | 7.2 step 3: exact cross-product, `jump_band_bps >= max_move_bps`, same validators, reopen only when HEALTHY |
| A closed market in an incident cannot be recovered because `sync_price_v4` is refused while closed | CONFIRMED | 7.2: allowed while closed and not healthy, confirming only; `incident_open` derived from health |
| Purposes undefined in some session states (fills, vault, fire, funding, withdraw) | CONFIRMED | one total table in 7.6; reopening valuation mark in 7.5 |
| Insurance sizing used the 5 percent band and one market at a time | CONFIRMED | 7.7: planned maximum unliquidated move, aggregated across correlated markets |
| Kind constants and Exchange byte widths misstated | CONFIRMED | 3.1 and 4.2: `KIND_SPOT` 1, `KIND_PERP` 2; the Exchange byte stays legacy and Root4 is read |
| Mask offsets 20 and 28 in the root record break u64 alignment | CONFIRMED (in the earlier table) | Depends on: masks at 16 and 24, gates at 32, or byte arrays |
| Funding integral denominator misaligned after a late step | CONFIRMED | the earlier text used `now - floor(now/3600)*3600`; 6.2 and 6.8.2 use the window actually integrated |
| "Quantization is not exact": the rate truncates, so a truncated negative skew term can raise a positive net rate | REFUTED for the code, CONFIRMED for the earlier wording | the code divides the whole fraction once toward zero and clamps after (`funding_rate.rs:32-45`), so no term is truncated alone; 6.8.4 |
| The second step of 13 exceeds the ideal 12.5 | CONFIRMED as a single step, closed by the carry | `hourly_index_step` (`funding_rate.rs:99`) pays 12 then 13: 25 atoms for two ideal 12.5 steps, with carry 0 after; 6.8.3 |
| Old skew not integrated before a mark, session or house change | CONFIRMED for house and session; REFUTED for the mark | skew is integrated in lots, so a mark change cannot change the integral (5.4); house change and session change accrue first (5.4, 6.4) |
| Stale funding enforced only at write time; reset due on pause is impossible because `set_paused` cannot write 56 extensions | CONFIRMED | enforcement is at read time (7.4); pause writes nothing (6.5) |
| Closed interest mixed with prior open skew | CONFIRMED | funding is suspended while closed (6.6) and the window restarts at reopening |
| No fresh evidence for reopening; no recovery after a genuine gap beyond the band | CONFIRMED | 7.2 step 2 (a newer print) and step 3 (the incident path), 7.3 (a second print ends the reopening) |
| Effective session stored at write time, goes stale | CONFIRMED | computed at read (7.3); the row stores stored session, `reopen_until`, `session_changed_at` |
| A closed leg shields a seat from liquidation, or blocks withdrawals | CONFIRMED | 7.5 and 7.6: withdrawals value the leg at the edge of its frozen mark; a liquidation counts it at its edge and never lets it shield the seat |
| Rows omit `close_guard_bps`, incident state, and the session data | CONFIRMED | 4.2 row fields |
| The 7-page reader conflicts with a risk-page writer | CONFIRMED, closed | one writer at a time on a single-writer ledger (4.3); the reader proves completeness (4.4) |
| For all 11 symbols specify feed, lot, class, decimals and session | CONFIRMED | 3.3 |

## 13. Cut from scope, and the room left

Cut: a separate `price_decimals` field; a stored close mark; a `closed_rule` and interest-only closed funding; funding timing in risk rows; a stored effective session; a `JumpBandBreached` refusal; skew integrated per mark change; catch-up funding. Room left: 120 reserved bytes in `MarketExt` (5.1), 32 reserved bytes in each risk row (4.2; as built 22, file 08 2.5), 45 free market ids, and the `interest_only` argument of the rate function, kept and unused.

## 14. Open points

Each needs the owner's decision or a measurement. Recommendation given.

1. **Ids of the ten new markets.** The live exchange holds only SOL-PERP at id 0 (file 06 1); the ten others are created after activation. A market id is permanent. Recommendation: give the new markets the lowest free ids in the order of the table in 3.3, and do not renumber.
2. **Whether the oracle timestamp freezes when a market is closed.** If it does, the existing `max_price_age` detects it; if it carries the Friday price forward with a fresh timestamp, only a keeper's close protects the market. Measurement: the recorder's week of prices. Recommendation: do not open stock markets before it is read.
3. **The session authority.** Recommendation: the admin plus one keeper key stored in the root record, authorised for `set_session_v4` only, rotated by the admin.
4. **Every stock threshold** (`jump_band_bps`, `close_guard_bps`, `reopen_window`, `close_age_max`, `CLOSED_VALUATION_MAX`) is a conservative default until the calendar and the recorder are read; three holiday dates are confirmed. Recommendation: launch with the defaults above and tighten after a month.
5. **Closed-market funding.** Recommendation: leave it suspended at launch; add an interest-only rule later in the reserved bytes if the skew pressure over weekends requires it.
6. **`FUNDING_GRACE` (900 s) and `close_age_max` (900 s).** Recommendation: keep both, and measure how often a crank is more than 15 minutes late before changing them.
7. **Whether resting orders and exits are revalidated at fill after a leverage change.** Decided here: a leverage change **grandfathers** existing positions and resting orders (5.3 item 5 and 7.7); a taker is judged at the new setting on its next opening, a growing maker by the midpoint rule of file 02 6.3 at fill time.
8. **Stock leverage 5x with weekend gaps** of up to about 4 to 12 percent on event days: a 5x position has a margin of 20 percent less penalty, so a gap near the top of that range can exceed maintenance. Recommendation: launch stocks at 5x only with `open_interest_cap` sized by the rule of 7.7 (the 12 percent event gap, aggregated) and a per-seat `position_cap`; lower `im_bps` for a stock needs no code.
9. **Vault and closed markets.** The vault part treats a closed or reopening market as not usable for its equity; the money part allows the frozen mark with the guard for ordinary seats. Both are supported (7.6, vault row). Recommendation: keep the vault stricter, so the vault cannot withdraw while it holds a position in a closed market.
10. **Reopening valuation mark.** The reopening mark (7.5) is a new valuation branch; an alternative is to refuse withdrawals of a seat with a leg in a reopening market until it is open. Recommendation: keep the branch (a reopening window is at most 3,600 s).
