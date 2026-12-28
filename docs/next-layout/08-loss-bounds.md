# 08. Loss bounds

This file owns the loss bounds of the next layout: the sizing check (section 2), the rule that a perp market's margins outlast a slow liquidation and that the open interest caps of the markets that gap together fit inside their share of the insurance fund, which is the program's version of the owner rule of file 05 7.7; and what happens when a loss gets past them (sections 3 to 8). Each part sits behind its own gate bit, clear unless the admin sets it: 10 `sizing` (section 2), 11 `group_caps` (3 and 6.2), 12 `profit_wait` (4), 13 `house_first` (5). With a bit clear nothing its sections describe is read or refused, and every instruction behaves as files 02 to 07 say. The one exception is 6.1, the frozen mark of a closed market, which no bit gates: only a market closed by `set_session_v4`, which needs bit 9, reads it.

Marks follow the README: (code), (derived), (proposed), (measured).

## 1. Scope

| Part | Status |
| --- | --- |
| Margin rule over a keeper latency of several price steps (2.2) | built |
| Group rule: open interest caps against each group's share of insurance (2.3) | built |
| Per-group insurance spend caps and a withdrawal hold scoped to the group that caused it (3) | built |
| Principal tracking and a profit wait after an incident (4) | built |
| The house taking bankrupt positions first (5) | built; the designed backstop is not, 5.3 |
| Liquidation beside a closed market whose feed is silent (6.1) | built |
| Liquidation while a market settles (6.2) | built |
| A dead-feed wind-down (7) | built; specified in file 05 7.9 |
| The same owner on both sides of a gap (8) | bounded, not detected |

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
| 86 to 87 | reserved, zero | |
| 88 | `profit_wait` u32: seconds profit waits after the last perp market settles (4.2) | `<= 604,800` (`MAX_PROFIT_WAIT`) |
| 92 | `dead_after` u32: seconds a mark must be stale before a wind-down may start (7); read by `start_wind_down_v4` (file 05 7.9) | `0` or `>= 3,600` (`MIN_DEAD_AFTER`) |

Bytes 88 and 92 are written by `set_loss_settings_v4` only (admin, refused with `LossSettingsInvalid` outside the bounds, changing nothing).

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

So the launch margins survive three maximal prints in a row, about three seconds, and the launch setting is `keeper_steps` 3 (proposed). A slower keeper needs a lower move limit or a higher maintenance margin, not a looser check. As built, on the next layout the keeper sends the account-wide sweep (file 02 10.8), measured over a full table of 2,048 seats in use, 1,874 of them at twelve positions (README 5.1, "The account-wide pass, measured"): one keeper takes up to 4.81 s, about five price steps, and two keepers splitting the table by seat range (`KEEPER_SHARD`) take up to 2.34 s. One keeper reaches about 1,280 seats at twelve positions within three seconds. So `keeper_steps` 3 holds with one keeper for every 1,200 or so seats in use (two for a full table of 2,048); with fewer keepers the last seats of a pass lag about `ceil(pass seconds / min_publish_gap)` steps, 5 for one keeper over 2,048 seats, and the launch margins already refuse 4 (the table above). Run the keepers the seats in use need (`docs/LAUNCH.md`), not a looser check. The rule holds for a seat the keeper reaches within `K` steps of its first print below maintenance; a longer lag is a cost to insurance within the group caps of 3.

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

The group rule reads every other market's cap and penalty from its row, which mirrors them from the market's settings at every write of the row (`RiskRow::mirrored`, `crates/engine/src/risk_page.rs`), in what were reserved bytes: `open_interest_cap` u64 at row offset 64 and `liq_penalty_bps` u16 at 72. Bytes 74 to 95 hold the loss fields of 3.1 and 4.2 (`loss_capped` u8 at 74, 0 or 1; `insurance_spent` u64 at 80; `settled_at` i64 at 88), which no market account holds, so `RiskRow::mirrored` keeps them; bytes 75 to 79 stay reserved and zero (`RiskPageCorrupt` otherwise, and for `loss_capped` above 1). A row written before the change holds zero there until its market's next row write, and a zero cap counts no loss, so the admin rewrites every row (any `update_market_v4`, or `sync_price_v4` of each market) before relying on the group rule.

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

## 3. The group cap and the scoped hold (bit 11, `group_caps`)

Bit 11 needs bit 10, whose shares it reads.

### 3.1 What the insurance seat may spend

Each perp market's risk row counts what the insurance seat has paid toward that market's shortfalls since the admin last cleared it (`insurance_spent`, 2.5). A group's room is its share of the fund as it stood before any counted spend, less what its markets have spent (`group_room`, `crates/engine/src/loss.rs`):

`room(G) = floor(share_bps[G] * (max(0, insurance) + sum of every perp row's spend) / 10,000) - spend of G's rows`, never below zero.

With bit 11 set, `liquidate_v4`, `liquidate_range_v4` and `liquidate_accounts_v4` read every perp market's row (they already name every perp page) and the insurance seat, and the insurance seat pays a target's shortfall only up to the room of the liquidated market's group, shared by every takeover of a call: each takeover pays from what the ones before it left, so the penalty share a takeover credits the insurance seat never widens the room (test `penalty_income_in_a_sweep_never_widens_the_room`). What it does not pay falls to the fee seat and then to the market's record exactly as file 02 says.

A cross account's debt comes due on the takeover that leaves it flat, which may not be the market that lost it. So under bit 11 the insurance seat pays a cross account's debt only up to the loss of the leg that takeover closed: what the account's collateral fell by in the call. The rest came from legs closed in earlier calls; the fee seat pays it and the market records what is left, marked, so no group's room pays another group's loss. A bucket holds one market, so its whole debt is that market's. And so that the market that lost is the one whose takeover leaves the account flat, a cross account below zero equity holds back its leg of the lowest value at the mark (the highest market id on a tie) as not liquidatable while another of its legs may be taken now: on a market whose mark may act and whose row is not paused. A sweep names the held leg once the others are gone. Tests (`crates/engine/tests/loss.rs`): `a_gap_is_paid_from_its_own_groups_room_whichever_market_the_keeper_calls_first`, a seat of 5,100 long 1 crypto lot and 50 stock lots at 1,000, the stock gapping 25% to 750, rooms of 3,000 from a fund of 10,000: the stock waits, the crypto leg is taken with no spend, then the stock is taken and the stock group spends 3,000, 4,400 recorded on the stock market; `a_debt_left_by_another_markets_leg_is_never_charged_to_this_groups_room`, the same with the crypto market paused: the stock is taken first and the crypto takeover that leaves the seat flat spends nothing of the crypto room, the fee seat paying 1,000 and 6,400 recorded there. The call adds what the insurance seat paid to the market's `insurance_spent`; a call that recorded a shortfall sets `loss_capped`. A cover (`cover_shortfall_v4`, `cover_shortfall_range_v4`) of a market whose row holds `loss_capped` pays from the fee seat alone, so the record a cap left is never paid from the fund behind the cap's back; every cover adds what the insurance seat paid to the row's spend, and the mark goes when the record reaches zero, by a cover or by `reconcile_shortfall_v4` (file 02). Under bit 11 every shortfall a liquidation records is marked, so the fund pays no record made under the cap by a cover. A record left unmarked, made before bit 11 was set or after the admin cleared the mark, is paid by a cover from the fund as file 02 says, and a cover pays any flat seat's debt up to the market's record (RULES 8.6), so such a cover may pay a debt whose loss came on another market and charge the covered market's group; what it pays is bounded by that unmarked record. `clear_insurance_spent_v4` (admin) zeroes a market's spend and mark, after the fund is topped up or by a decision to spend more of it.

So with shares that sum to at most 10,000 (2.1), no group's markets ever take more than their share of the fund between two clears (property test `a_group_never_spends_above_its_cap`), and a shortfall beyond it is a recorded shortfall: a hold, never a haircut. Records from before bit 11 carry no mark and are covered as before.

### 3.2 The scoped hold

Today every collateral withdrawal is refused while any market records a shortfall or any perp market's price is not healthy (`seats::withdraw`). Scoping that hold by current exposure is safe only while nobody can have realized a gain from the gap that caused it:

- **Dislocated, gap not confirmed:** the mark has not moved and no position on the market can trade, so no seat has taken a gain from the gap. With bit 11, a dislocated market holds only the seats with a position or an order on a market of its group; every other seat withdraws as usual.
- **Settling, gap confirmed, and a recorded shortfall:** the market is reduce-only, so a winner can close its position at the new mark and hold nothing in the group a moment later. Freeing seats without a position would let it leave with a gain the losing side has not paid. With bit 11 alone the hold stays global in both states. Bit 12 replaces it with the profit wait (4), which is safe for everyone.

### 3.3 Accounts and checks

`set_loss_settings_v4(profit_wait, dead_after)`: signer `admin` (has_one on the exchange, `NotAdmin`), `exchange`, `root4` writable (loader: seeds, tag, size, readiness). `clear_insurance_spent_v4(market_id)`: signer `admin` (has_one, `NotAdmin`), `exchange`, the risk page of `market_id / 8` writable (seeds; the row must be present, `RiskRowMissing`).

## 4. Principal and the profit wait (bit 12, `profit_wait`)

Bit 12 needs bit 11, and is set only once the pool is on (`LossSettingsInvalid`), since the principal lives in the sidecar.

### 4.1 Principal

A seat's principal is what its owner paid in, net of what it took out, never below zero, and never above the collateral the seat held just before its latest payment plus that payment, so a loss lowers it and a seat given to a new owner starts from nothing (`principal_after_deposit`, `principal_after_withdrawal`). It is a u64 in the seat's sidecar row (file 01 3.3): low four bytes at row offset 116, high four at 124, both reserved there before. Deposits are never haircut: principal only decides when money may leave, never how much a seat holds.

Every payment keeps the principal from the moment the pool is on (`Root4.home_pages` not zero), whatever bits 10 to 13 hold, so it is true at every moment bit 12 can be set. Bit 12 decides only whether the wait of 4.2 reads it.

- `deposit_v4` of collateral, once the pool is on, names the sidecar writable as its first remaining account and raises the principal of the seat its view holds, whoever signs the deposit (`PrincipalUnnamed` otherwise).
- `withdraw_v4` and `withdraw_by_key_v4` of collateral, once the pool is on, name the sidecar writable (`PrincipalUnnamed`) and lower it. A spot withdrawal reads the sidecar and writes nothing to it.
- `transfer_between_balances_v4` from collateral to a spot balance is refused with `ProfitWaiting` while profit waits, since a spot withdrawal is never held. A move into collateral does not raise the principal: that money waits like profit.
- The move to the next layout sets each seat's principal to its collateral at the count, zero for a seat that owes (`count_seats_v4`, file 06), and turns the pool on, so the principal is kept from that count on. `dev_sidecar_v4`, on a test network only, turns the pool on with every principal zero.
- A credit from the deposit inbox is a deposit: once the pool is on, `inbox_credit_v4` names the sidecar writable as its first remaining account, before the views, and raises the principal of each seat it credits; `credit_claim_v4` names it the same way and raises the principal by the claim (`PrincipalUnnamed` otherwise).

Clearing bit 10 or 11 while bit 12 is set suspends the wait with them, as `require_open` reads every bit a bit needs; setting the bit again resumes the wait from the principal every payment kept meanwhile (test `clearing_a_bit_the_wait_needs_suspends_it_and_setting_it_again_resumes_from_true_figures`). Tests `a_withdrawal_while_the_profit_wait_is_off_still_lowers_the_principal_it_later_holds_to`, `a_deposit_by_anyone_while_the_profit_wait_is_off_raises_the_principal` and `the_principal_the_wait_reads_is_always_the_true_one_whatever_the_bits_did` (`programs/noirwire-orderbook/src/inbox_tests.rs`).

### 4.2 The wait

Each perp row's `settled_at` is the last time a write of the row found the market unsettled (an incident open or a shortfall recorded) before or after the write (`RiskRow::stamped`, applied by every row write that changes the row). Profit waits while any perp market is unsettled, or until `profit_wait` seconds after the latest `settled_at`, never less than `MIN_PROFIT_WAIT` (3,600): a setting below it, zero by default, waits that long, so profit never leaves the moment the last market settles. While it waits, a collateral withdrawal above the smaller of the seat's principal and its collateral is `ProfitWaiting`; at or below it, the withdrawal is checked as always (initial margin, fresh marks). Nothing else holds a withdrawal under bit 12: an exposed seat can always take out its principal not needed as margin, except that a seat with a position on a dislocated market cannot be valued and is refused by the freshness check until the gap confirms.

### 4.3 The ordering gap

Without the wait, a winner on a gap can close during the settle window and withdraw its gain before the losing side is liquidated and its shortfall recorded: liquidation is `StalePrice` while settling (6.2), the hold lifts when the window ends, and the loser's record lands only with the first liquidation after it. With bit 12 the gain waits until `profit_wait` after every market has settled, by when the record exists (test `two_seats_across_a_gap_cost_the_fund_no_more_than_the_group_cap`).

### 4.4 What stays exposed

A principal paid out during an unrecorded or uncovered shortfall comes from custody all seats share. If a shortfall exceeds its group's room, the fee seat and every seat's profit, the last principals out find custody short: the withdrawal fails at the token transfer and waits for a cover, never a haircut.

## 5. The house first (bit 13, `house_first`)

### 5.1 The rule

With bit 13 set and a house seat named (`Root4.house_seat`), a liquidation of a target below maintenance whose equity on that account is at or below zero (bankrupt), and for which the market is the account's only position, first offers the position to the house, when the house holds the opposite side of the market in cross margin and every market it holds has a usable mark. The house closes `q` lots of both positions at the target's bankruptcy price `p_b = mark + ceil(deficit / lots)` for a long target and `mark - ceil(deficit / lots)` for a short one (refused below one), so a full close leaves the target at zero or just above and the house takes the rounding. `q` is the smaller position, cut to what keeps the house at or above maintenance: `q <= (10,000 * E_H - M_H) / (10,000 * |p_b - mark| - mark * mm_bps)` when the divisor is positive, with `E_H` and `M_H` the house's equity and maintenance times 10,000, and checked again on the result. Both seats only reduce, so neither needs a slot and the market's open interest falls by `q`. A call in which the house took lots takes nothing else: the target's orders on the market are released and the keeper's own takeover comes with its next call, which finds the house's side spent or its room used. The target's deficit on those lots becomes the house's loss at the mark; the insurance seat pays nothing for them.

The deficit priced into `p_b` is the whole account's, so the house takes only an account's last leg: a target that kept another leg, a live one or one on a closed market valued at its frozen mark, would keep that leg's upside while the house paid the account's loss. Such a target is taken by a keeper at the mark with no bonus (the penalty is capped by equity, zero below zero), and the house is offered the last leg when it is the only one left (test `the_house_takes_nothing_from_a_target_that_keeps_another_leg`). Partial takes of that last leg stay: the price is the same per lot, so a part taken gives the target nothing the rest would not. Money is conserved, as both seats trade the same lots at the same price, and the house ends at or above maintenance, checked on the result (proptest `the_houses_take_conserves_money_and_keeps_it_at_maintenance`).

### 5.2 The house's own loss

The house never takes more than keeps it at maintenance, so its loss from a take is bounded by its equity above maintenance (test `the_house_takes_no_more_than_keeps_it_at_maintenance_and_the_keeper_takes_the_rest`). A house that later goes under maintenance is liquidated like any seat; a deficit it leaves follows 3.1, a group-capped spend and then a recorded shortfall, which holds withdrawals and never reduces a deposit.

### 5.3 The designed backstop

`backstop_reduce_v4` and the destination byte of file 02 10.3 to 10.5 are not built. What happens instead: the house first (5.1), then any keeper at the mark with no bonus, then the insurance seat within its group's room, then the fee seat, then the market's record and reduce-only.

## 6. Liquidation beside a closed market, and while a market settles

### 6.1 A closed market's leg (no bit: only a closed market reads it)

A seat holding a position on a closed stock or metal market whose feed has gone silent used to be unliquidatable on every market: its health could not be computed, so a crypto loss beyond maintenance over a weekend stayed open (test `a_silent_leg_on_an_open_market_still_shields_the_seat` keeps the rule for a market that is open). Now a liquidation values such a leg at the market's frozen mark (`MarketRisk::valuation_mark`, `crates/engine/src/margin.rs`) when every one of these holds; otherwise the old refusal stands:

- the market's risk row is closed (`session` 1, written only by `set_session_v4`, which needs bit 9 to close a market, so with bit 9 never set nothing changes);
- it is not the market liquidated: that market is read from its own accounts, open, so its own leg needs a mark that may act, and a closed market's position is taken over only at a fresh healthy mark as 7.8 of file 05 says (test `the_closed_market_itself_is_never_liquidated_at_its_frozen_mark`);
- the mark is not zero, the health is HEALTHY, the mark is stamped no later than now, and it was no older than `max_price_age` when the market closed, or was published since (the close conditions of 7.1 of file 05 are not built, so this stands in for them);
- the market closed at most `CLOSED_VALUATION_MAX` (604,800 s, seven days) ago (test `a_frozen_mark_values_nothing_past_the_limit_or_when_it_was_stale_at_the_close`).

The leg is valued at plain maintenance, as 7.6 of file 05 states. The frozen mark is a valuation price only: the liquidator, and the house under bit 13, still need a mark that may act on every market where they hold a position (test `a_keeper_holding_a_closed_leg_cannot_take_a_position_over`); no fill or transfer reads it. A withdrawal reads it while bit 9 is set, with the leg's loss in full and its profit counted as zero (file 05 7.5, "Withdrawals, as built"); with bit 9 clear a seat with a closed leg whose feed is silent cannot withdraw until the market opens and its mark is fresh. Test `a_closed_markets_frozen_mark_values_its_leg_and_the_seat_is_liquidated_elsewhere` (`crates/engine/tests/closed_valuation.rs`): a long of 50 lots on a crypto market and 2 on a closed stock market whose feed has been silent ten minutes is liquidated on the crypto market, and its stock leg is left as it was.

What stays exposed: the frozen mark can be wrong by the gap at the next open. A seat judged healthy at the frozen mark may be under at the open, and one judged under may not be; the gap is then a loss of the market's own liquidation, bounded as 2.3 and 3 say.

### 6.2 While a market settles (bit 11)

After a confirmed gap a market is `ORACLE_SETTLING` for the settle window (900 s at launch, file 05) and today every liquidation on it, or by a liquidator holding it, is `StalePrice` (`MarketRisk::usable_mark` needs a healthy market). With bit 11 set, a liquidation may act on a settling mark that is fresh (`MarketRisk::liquidation_mark`), at the confirmed price, with every other protection unchanged: worst price, penalty capped by equity, the liquidator's initial margin, the group cap. A dislocated mark, before the gap confirms, never acts.

## 7. A dead-feed wind-down (bit 14, `wind_down`)

Built, and specified in file 05 7.9: with bit 14 set, the admin closes a perp market whose feed has been silent for `dead_after` (2.1) seconds at one settlement price inside the market's band (`start_wind_down_v4`), and anyone then settles each seat on it at that price (`settle_wound_down_v4`, `settle_wound_down_range_v4`), its debt paid as a liquidation's is, under the group cap of 3.1 when bit 11 is set. With bit 14 clear a market whose feed stops keeps its last mark; once that mark is older than `max_price_age`, orders and liquidations on it refuse as stale and withdrawals of seats holding it refuse at the freshness check, and the admin's only paths are `restrict_market_v4` (reduce-only or paused) and, on a test network build, `reset_price_v4`.

## 8. The same owner on both sides of a gap

No check links two seats of one owner, and none is possible. What bounds such a pair: the group rule of 2.3 bounds what a gap of its markets can cost at their caps; the group cap of 3.1 bounds what the fund pays for the losing seat to the group's room, the rest recorded; with bit 12 the winning seat's gain waits (4.2) while its principal may leave. Worked example (test `two_seats_across_a_gap_cost_the_fund_no_more_than_the_group_cap`): two seats of 5,000 atoms each, long and short 50 lots at 1,000 at ten times, the mark gaps 25% to 750; the long is 7,500 short, the fund of 10,000 with a 3,000 bp share pays 3,000, 4,500 is recorded, and the short's 12,500 gain cannot leave beyond its 5,000 principal. Residual exposure: the pair takes at most its group's room from the fund per clear of the spend, and while the recorded shortfall stays uncovered every seat's profit waits.

## 9. Operations

- `make mainnet-next-admin ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals>` (and the `local-` and `rehearsal-` targets) reads every perp market's settings and risk row and the insurance seat, prints each market's margin use over the keeper's steps and what a gap of its group costs at its cap and mark, and each group's loss against its share of insurance, then shows `set_sizing_v4` with the figures given; it sends only with `APPLY=yes`. Figures outside the bounds of 2.1 are refused before anything is read. A ledger the rollup does not serve is said so, and the shares are then not read.
- With bit 10 set, `ACTION=update-market` names the ledger and every perp market's risk page, which the check reads.

## 10. With the bits clear

With bits 11 to 13 clear, which is the default: a shortfall draws on the whole insurance seat, then the fee seat, and records the rest (file 02); every collateral withdrawal is refused while any market records a shortfall or any perp market's price is not healthy (`seats::withdraw`); no seat's principal is read for a hold; a bankrupt position is taken by a liquidator at the mark with no bonus; and for the settle window a liquidation on the market is `StalePrice`. The loss rules then change nothing: the engine's wrappers with no rules are the calls they wrap (tests `without_a_room_the_liquidation_is_the_current_one` and `without_a_cap_no_leg_waits_and_the_fund_pays_the_whole_debt`). The risk row still counts insurance spend and stamps `settled_at`, and once the pool is on every payment keeps the principal (4.1), so setting a bit later starts from true figures.

## 11. Errors

| Code | Name | When |
| --- | --- | --- |
| 311 | `ProfitWaiting` | A collateral withdrawal above the seat's principal, or a move from collateral to spot, while profit waits (4.2) |
| 312 | `LossSettingsInvalid` | `set_loss_settings_v4` outside the bounds of 2.1, or bit 12 set before the pool is on |
| 313 | `PrincipalUnnamed` | The pool on and a collateral deposit, withdrawal or credit does not name the sidecar writable (4.1) |
| 314 to 316 | `WindDownEarly`, `WindDownState`, `WindDownPrice` | The wind-down of 7, each as file 05 7.9 says |
