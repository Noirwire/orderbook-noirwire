# 08. Loss bounds: market sizing

This file owns the sizing check of the next layout: the rule that a perp market's margins outlast a slow liquidation, and that the open interest caps of the markets that gap together fit inside their share of the insurance fund. It is the program's version of the owner rule of file 05 7.7. Every behaviour here sits behind gate bit 10 (`sizing`), which is clear unless the admin sets it; with the bit clear nothing in this file is read or refused, and every instruction behaves as files 02 to 07 say.

Marks follow the README: (code), (derived), (proposed), (measured).

## 1. Scope

| Part | Status |
| --- | --- |
| Margin rule over a keeper latency of several price steps (2.2) | built |
| Group rule: open interest caps against each group's share of insurance (2.3) | built |
| Per-group insurance spend caps, a withdrawal hold scoped to the group that caused it, principal tracking, a profit wait after an incident, the house taking bankrupt positions first, liquidation while a market settles, a dead-feed wind-down | not built; section 4 states what happens instead |

## 2. The sizing check

### 2.1 Groups and settings

A perp market belongs to the group of its extension's asset class (file 05 6.9): class 0 (crypto) is group 0, classes 1 (stock) and 2 (index) are group 1, class 3 (metal) is group 2 (`group_of`, `crates/engine/src/sizing.rs`). The index sits with the stocks because it gaps with them at the same reopen. A market with no extension reads class 0 from its risk row and counts as crypto.

The settings live in the root record, in what were reserved bytes (`Root4Data`, `programs/noirwire-orderbook/src/v4.rs`):

| Offset | Field | Bounds |
| --- | --- | --- |
| 72 | `keeper_steps` u8: how many price steps a liquidation is planned to lag | `1..=6` (`MAX_KEEPER_STEPS`) |
| 73 | reserved u8, zero | |
| 74 | `gap_bps` [u16; 3]: the largest move each group is planned to take at once, beyond the move limit | each `500..=10,000` (`MIN_GAP_BPS`) |
| 80 | `share_bps` [u16; 3]: each group's share of the insurance fund | sum `<= 10,000` |
| 86 to 95 | reserved, zero | |

`set_sizing_v4(settings)` writes them: signed by the admin, next layout only, no feature bit, and it runs while the exchange is paused. Settings outside the bounds are `SizingSettingsInvalid` (307) and change nothing. It writes the root record alone and checks no market against the new figures: the ops step of section 3 reads every market and reports each against them before it sends. Accounts: admin (s), exchange, root4 (w). Argument: `settings` (`keeper_steps` u8, `gap_bps` [u16; 3], `share_bps` [u16; 3]).

`set_features_v4` sets bit 10 only while the stored settings are within the bounds (`SizingSettingsInvalid`), so the check never runs on zero settings. Bit 10 has no prerequisite, and clearing it is always allowed.

### 2.2 The margin rule

A seat at maintenance must still hold the liquidation penalty after the keeper lags `K = keeper_steps` price steps of the largest move the market accepts, with the funding those steps can charge. A short is the worse side, as for `funding_fits` (file 05 3.5): a rise of `m` per step leaves notional `(1 + m)^K` of what it was, costs `(1 + m)^K - 1` of it, and the penalty and funding are charged on the grown notional. With `B` = 10,000, `P` = `FUNDING_PERIOD` (28,800), `m` = `max_move_bps`, `p` = `liq_penalty_bps`, `f` = `funding_cap_bps * funding_interval`, and `n = 1 + (K * min_publish_gap) / funding_interval` (integer division) the funding steps a window of `K` prints at the fastest cadence can reach:

```
G = (B + m)^K          grown notional, scaled by B^K
L = G - B^K            loss of the move, scaled by B^K
worst = P * B * L + n * f * G + p * P * G
room  = mm_bps * P * B^K
the market fits when worst < room
```

At `K` = 1 and `n` = 1 this is exactly the existing `funding_fits` inequality, so the rule adds nothing at one step (property test `one_keeper_step_is_the_funding_fit`). The arithmetic is u128 and checked; with every bound of `MarketParams::check` and `K <= 6` it cannot overflow.

`margin_deficit` (`crates/engine/src/sizing.rs`) is `worst + 1 - room`, zero when the market fits. A change is refused with `SizingMarginUnfit` (308) when the market's deficit after it is above zero and above its deficit before it, so a change that does not make a failing market worse (a lower cap, a lower penalty) is never refused by this rule.

Launch values (derived; `LAUNCH_RISK` and `launchLimits`, `sdk/src/v4/migration.ts`: `mm_bps` 1,000, penalty 100, move limit 250, interval 3,600, one print a second): `worst / (P * B^K)` in basis points of the starting notional is

| `K` | crypto (cap 50 bp) | stocks, index, metals (cap 25 bp) |
| --- | --- | --- |
| 1 | 358.9, fits | 355.7, fits |
| 2 | 617.9, fits | 614.6, fits |
| 3 | 883.3, fits | 880.0, fits |
| 4 | 1,155.4, refused | 1,152.0, refused |

So the launch margins survive three maximal prints in a row, about three seconds, and the launch setting is `keeper_steps` 3 (proposed). A slower keeper needs a lower move limit or a higher maintenance margin, not a looser check.

### 2.3 The group rule

A position the margin rule holds keeps at least its penalty while the keeper lags, so a gap of `g` beyond it costs the insurance at most `(g - p)` of its notional. The open interest cap bounds the lots on the losing side of a market, so market `i` can lose at most

```
loss_i = ceil(open_interest_cap_i * mark_i * (gap_bps[group_i] - p_i) / 10,000)   (0 when the gap is not above p_i)
```

quote atoms, with `mark_i` the market's mark in quote atoms per lot. A group's markets gap together, so its loss is the sum over its perp markets, and it fits when

```
loss_group <= floor(insurance * share_bps[group] / 10,000)
```

with `insurance` the insurance seat's collateral (seat 1, zero when negative) at the time of the check.

A change is refused with `SizingGroupUnfit` (309) when its group's loss after it is above the group's allowance and above the group's loss before it, so lowering a cap is never refused by this rule, even in a group that does not fit.

A market with no mark yet counts nothing, so its cap cannot be placed against the fund: with bit 10 set, its open interest cap is at most one lot (`UNPLACED_CAP`), and a larger one is `SizingCapUnplaced` (310). The same holds for a market moving to another group, whose old group would lose the exposure the new one has not checked.

### 2.4 Where it runs

With bit 10 set:

- `create_market_v4` of a perp market: the margin rule on its settings, and the unplaced cap: a new market has no mark, so it is created with a cap of one lot and its cap is raised by `update_market_v4` once it has a mark. No account is added.
- `update_market_v4`: the margin rule against the market's settings before the change, then the group rule with the market's own mark from its price account, its cap and penalty after the change, every other perp market's mark, cap and penalty from its risk row, and the insurance seat. Its remaining accounts are then the ledger (read only) followed by the risk pages of every perp market the root record names, by rising page number, read only (`RiskPageMismatch` when one is missing or out of order). With the bit clear it names and reads none.
- `attach_market_ext_v4` and `update_market_ext_v4`: an asset class that moves the market to another group is `SizingCapUnplaced` while its cap is above one lot; within a group nothing is checked, since neither the margins nor the caps change.

The check never runs anywhere else: a price sync, a mark that rises after the check, an order or a liquidation reads none of it.

### 2.5 The risk row

The group rule reads every other market's cap and penalty from its row, which mirrors them from the market's settings at every write of the row (`RiskRow::mirrored`, `crates/engine/src/risk_page.rs`), in what were reserved bytes: `open_interest_cap` u64 at row offset 64 and `liq_penalty_bps` u16 at 72; bytes 74 to 95 stay reserved and zero (`RiskPageCorrupt` otherwise). A row written before the change holds zero there until its market's next row write, and a zero cap counts no loss, so the admin rewrites every row (any `update_market_v4`, or `sync_price_v4` of each market) before relying on the group rule.

### 2.6 The launch markets against the rule

Insurance 500 USDC (500,000,000 atoms), penalty 100 bp, planning marks of `LAUNCH_MARKETS` (derived). Gaps and shares are a proposal: crypto 2,000 bp (the profile's `MAINNET_SIZING`), stocks and index 1,200 bp (the top of the measured event-day range of 7.7 of file 05), metals 1,000 bp; shares 4,000, 4,000 and 2,000 bp, so 200, 200 and 100 USDC. The largest cap of each market with its group's allowance split evenly:

| Market | Group | Mark | Largest cap, lots | Notional, USDC | Loss at 131,072 lots, USDC | At 131,072 lots |
| --- | --- | --- | --- | --- | --- | --- |
| SOL | crypto | 57,561 | 4,571 | 263.1 | 1,433.5 | refused |
| BTC | crypto | 449,959 | 584 | 262.8 | 11,205.6 | refused |
| ETH | crypto | 739,150 | 356 | 263.1 | 18,407.6 | refused |
| HYPE | crypto | 666,700 | 394 | 262.7 | 16,603.3 | refused |
| NVDA | stocks and index | 716,500 | 507 | 363.3 | 10,330.4 | refused |
| TSLA | stocks and index | 794,400 | 457 | 363.0 | 11,453.6 | refused |
| AAPL | stocks and index | 688,000 | 528 | 363.3 | 9,919.5 | refused |
| GME | stocks and index | 1,027,000 | 354 | 363.6 | 14,807.2 | refused |
| SPYx | stocks and index | 731,010 | 497 | 363.3 | 10,539.6 | refused |
| XAU | metals | 719,210 | 772 | 555.2 | 8,484.1 | refused |
| XAG | metals | 828,600 | 670 | 555.2 | 9,774.6 | refused |

The ceiling of 131,072 lots that 7.7 of file 05 names fails every group by a factor of 180 to 290 (crypto 47,650 USDC of loss against 200, stocks and index 57,050 against 200, metals 18,259 against 100): at 500 USDC of insurance the caps must come down to the column "Largest cap", or insurance must rise in proportion. Each group's allowance holds about 1,050 (crypto), 1,820 (stocks and index) and 1,110 (metals) USDC of open interest in total.

## 3. Operations

- `make mainnet-next-admin ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals>` (and the `local-` and `rehearsal-` targets) reads every perp market's settings and risk row and the insurance seat, prints each market's margin use over the keeper's steps and what a gap of its group costs at its cap and mark, and each group's loss against its share of insurance, then shows `set_sizing_v4` with the figures given; it sends only with `APPLY=yes`. Figures outside the bounds of 2.1 are refused before anything is read. A ledger the rollup does not serve is said so, and the shares are then not read.
- With bit 10 set, `ACTION=update-market` names the ledger and every perp market's risk page, which the check reads.

## 4. Not built

These loss bounds are not built. What the program does instead:

- **Per-group insurance spend.** A shortfall on any market draws on the whole insurance seat, then the fee seat, and records the rest (file 02, liquidation). The group shares of 2.1 bound only the caps.
- **A withdrawal hold scoped to a group.** Every collateral withdrawal is refused while any market records a shortfall or any perp market's price is not healthy (`seats::withdraw`), whichever group it is in.
- **Principal tracking and a profit wait.** No seat records what its owner paid in. A winner on a gap may withdraw its profit, at fresh marks and with its margin met, once the hold above lifts, which can be before the loss on the other side is recorded.
- **The house taking bankrupt positions first, and the designed backstop.** A bankrupt position is taken by a liquidator at the mark with no bonus, the insurance seat pays the deficit, and what it cannot pay is recorded as the market's shortfall. The backstop of file 02 is not built.
- **Liquidation while a market settles.** For the settle window after a confirmed gap (900 s at launch) a liquidation on the market is `StalePrice` (file 05, `sync_price_v4`).
- **A dead-feed wind-down.** A market whose feed stops stays where it is; there is no admin path to settle it at a stated price.
- **The same owner on both sides of a gap.** No check links two seats of one owner, and none is possible. The group rule bounds what such a pair can take from the fund: at most its group's allowance, whatever the pair does.
