# 08. Loss bounds

This file owns the loss bounds of the next layout: the sizing check (section 2), the rule that a perp market's margins outlast a slow liquidation and that the open interest caps of the markets that gap together fit inside their share of the insurance fund, which is the program's version of the owner rule of file 05 7.7; and what happens when a loss gets past them (sections 3 to 8). Each part sits behind its own gate bit, clear unless the admin sets it: 10 `sizing` (section 2), 11 `group_caps` (3 and 6.2), 12 `profit_wait` (4), 13 `house_first` (5), 15 `group_wait` (4.2); bit 14 `wind_down` is section 7. With a bit clear nothing its sections describe is read or refused, and every instruction behaves as files 02 to 07 say. The one exception is 6.1, the frozen mark of a closed market, which no bit gates: only a market closed by `set_session_v4`, which needs bit 9, reads it.

Marks follow the README: (code), (derived), (proposed), (measured).

## 1. Scope

| Part | Status |
| --- | --- |
| Margin rule over a keeper latency of several price steps (2.2) | built |
| Group rule: open interest caps against each group's share of insurance (2.3) | built |
| Per-group insurance spend caps and a withdrawal hold scoped to the group that caused it (3) | built |
| Principal tracking and a profit wait after an incident (4) | built |
| The profit wait scoped by market group (4.2) | built |
| The house taking bankrupt positions first (5) | built; the designed backstop is not, 5.3 |
| Liquidation beside a closed market whose feed is silent (6.1) | built |
| Liquidation while a market settles (6.2) | built |
| A dead-feed wind-down (7) | built; specified in file 05 7.9 |
| The same owner on both sides of a gap (8) | bounded, not detected |

A second rule of the group rooms, refusing an order that takes a group's open interest past its room, is designed and not built.

## 2. The sizing check

### 2.1 Groups and settings

A perp market belongs to the group of its extension's asset class (file 05 6.9): class 0 (crypto) is group 0, classes 1 (stock) and 2 (index) are group 1, class 3 (metal) is group 2 (`group_of`, `crates/engine/src/sizing.rs`). The index sits with the stocks because it gaps with them at the same reopen. A market with no extension reads class 0 from its risk row and counts as crypto.

The settings live in the root record, in what were reserved bytes (`Root4Data`, `programs/noirwire-orderbook/src/v4.rs`):

| Offset | Field | Bounds |
| --- | --- | --- |
| 72 | `keeper_steps` u8: how many price steps a liquidation is planned to lag | `1..=6` (`MAX_KEEPER_STEPS`) |
| 73 | reserved u8, zero | |
| 74 | `gap_bps` [u16; 3]: the largest move each group is planned to take at once, beyond the move limit; a withdrawal values a closed market's leg at the edge of its group's gap (file 05 7.5), and a liquidation counts a leg whose mark may not act at the edge of it, never less than `MIN_GAP_BPS` (file 05 7.5, "Liquidations, as built") | each `500..=10,000` (`MIN_GAP_BPS`) |
| 80 | `share_bps` [u16; 3]: each group's share of the insurance fund | sum `<= 10,000` |
| 86 to 87 | reserved, zero | |
| 88 | `profit_wait` u32: seconds profit waits after the last perp market settles (4.2) | `<= 604,800` (`MAX_PROFIT_WAIT`) |
| 92 | `dead_after` u32: seconds a mark must be stale before a wind-down may start (7); read by `start_wind_down_v4` (file 05 7.9) | `3,600` (`MIN_DEAD_AFTER`) to `604,800` (`MAX_DEAD_AFTER`); bit 14 cannot be set while it is 0 (`LossSettingsInvalid`) |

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

One refusal of a move between groups holds whatever the bits: a move would take the market's pending loss out of its group's profit wait (4.2), so for a perp market `attach_market_ext_v4` and `update_market_ext_v4` refuse it with `GroupChangeUnsettled` (430) while the market's row has an incident, a recorded shortfall, a debt mark or an `owing` mark, or is inside the wait after its `settled_at` (`check_group_move`, `instructions/v4_sizing.rs`). An `owing` mark refuses it whether or not the market's mark may act. Tests `a_market_changes_group_only_while_its_row_has_no_incident_or_record`, `a_market_changes_group_once_its_profit_wait_has_passed` and `group_change_is_refused_while_owing_is_set` (`programs/noirwire-orderbook/src/wind_down_tests.rs`).

The check never runs anywhere else: a price sync, a mark that rises after the check, an order or a liquidation reads none of it.

### 2.5 The risk row

The group rule reads every other market's cap and penalty from its row, which mirrors them from the market's settings at every write of the row (`RiskRow::mirrored`, `crates/engine/src/risk_page.rs`), in what were reserved bytes: `open_interest_cap` u64 at row offset 64 and `liq_penalty_bps` u16 at 72. Bytes 74 to 95 hold the loss fields of 3.1, 4.2 and 4.5 (`loss_capped` u8 at 74, 0 or 1; `debt_waits` u8 at 75, 0 or 1; `insurance_spent` u64 at 80; `settled_at` i64 at 88), which no market account holds, so `RiskRow::mirrored` keeps them; `wound_down` u8 at 76, 0 or 1, written only by `start_wind_down_v4`, which `RiskRow::mirrored` keeps together with the mark it pins (the settlement price, file 05 7.9); `owing` u8 at 77, 0 or 1, set by a takeover or a settlement that leaves a debt on a leg that may still act, and by the first write that lets a debt-marked market act (4.5), which `RiskRow::mirrored` keeps; bytes 78 and 79 stay reserved and zero (`RiskPageCorrupt` otherwise, and for `loss_capped`, `debt_waits`, `wound_down` or `owing` above 1). `debt_waits` is set on a market whose mark may not act (4.5). The group wait of 4.2 adds no row byte: its stamp is in the page header. A row written before the change holds zero there until its market's next row write, and a zero cap counts no loss, so the admin rewrites every row (any `update_market_v4`, or `sync_price_v4` of each market) before relying on the group rule.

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

`set_loss_settings_v4(profit_wait, dead_after)`: signer `admin` (has_one on the exchange, `NotAdmin`), `exchange`, `root4` writable (loader: seeds, tag, size, readiness). `clear_insurance_spent_v4(market_id)`: signer `admin` (has_one, `NotAdmin`), `exchange`, `root4` read only (loader: seeds, tag, size, readiness; read for the page stamp of 4.2), the risk page of `market_id / 8` writable (seeds; the row must be present, `RiskRowMissing`). A clear changes no record, but on a row that still holds one its write takes `settled_at` at the moment and so stamps the page as any row write does (`clearing_the_insurance_spend_of_a_recorded_row_stamps_its_page_under_the_group_wait`, `programs/noirwire-orderbook/src/withdraw_tests.rs`).

## 4. Principal and the profit wait (bit 12, `profit_wait`)

Bit 12 needs bit 11, and is set only once the pool is on (`LossSettingsInvalid`), since the principal lives in the sidecar.

### 4.1 Principal

A seat's principal is what its owner paid in, net of what it took out, never below zero, and never above the collateral the seat held just before its latest payment plus that payment, so a loss lowers it and a seat given to a new owner starts from nothing (`principal_after_deposit`, `principal_after_withdrawal`). It is a u64 in the seat's sidecar row (file 01 3.3): low four bytes at row offset 116, high four at 124, both reserved there before. Deposits are never haircut: principal only decides when money may leave, never how much a seat holds.

Every payment keeps the principal from the moment the pool is on (`Root4.home_pages` not zero), whatever bits 10 to 13 hold, so it is true at every moment bit 12 can be set. Bit 12 decides only whether the wait of 4.2 reads it.

- `deposit_v4` of collateral, once the pool is on, names the sidecar writable as its first remaining account and raises the principal of the seat its view holds, whoever signs the deposit (`PrincipalUnnamed` otherwise).
- `withdraw_v4` and `withdraw_by_key_v4` of collateral, once the pool is on, name the sidecar writable (`PrincipalUnnamed`) and lower it. A spot withdrawal never reads the principal, so it may name the sidecar read only, profit wait or not (test `a_spot_withdrawal_under_the_profit_wait_reads_the_sidecar_read_only`), unless it gives the seat back, which writes the principal (a seat given back, below).
- `transfer_between_balances_v4`, once the pool is on, names the sidecar writable as the first account after the risk pages, before any pool page (`PrincipalUnnamed` otherwise), and the principal moves with the money. A move from collateral to the spot balance lowers it as a collateral withdrawal of the same amount does (`principal_after_withdrawal`), and is refused with `ProfitWaiting` while profit waits, since a spot withdrawal is never held. A move from the spot balance to collateral raises it as a collateral deposit of the same amount does (`principal_after_deposit`). The raise launders no profit: no position adds to or takes from a spot balance, so a move in is a spot withdrawal, which is never held, then a collateral deposit, which raises the principal whoever pays it, and the owner may make both at any moment; and the only way a perp gain reaches the spot balance is a move out, which is refused while profit waits and lowers the principal by what it moves. Money moved out while nothing waits was free to leave custody then, so its return counts as paid in, as a new deposit of it would. Tests `a_move_from_collateral_to_spot_lowers_the_principal_the_wait_reads` and `a_move_from_spot_to_collateral_raises_the_principal_as_a_deposit_does` (`programs/noirwire-orderbook/src/withdraw_tests.rs`).
- Calls that move collateral between a seat and money only that seat can claim back through its collateral write no principal: `move_isolated_v4` and the release of an isolated bucket, `vault_request_deposit_v4`, `vault_bootstrap_v4` and `vault_claim_v4`. Money they bring back to collateral counts as profit above the principal, and since the principal is never above the collateral held at a payment, the money they took out lowers it at the next payment (`principal_after_deposit`, `principal_after_withdrawal`), so such a round trip never lets out more than was paid in. Trade results, fees, funding, liquidation, the house's take and a wound-down market's settlement move collateral and no principal, by the same rule.
- The move to the next layout sets each seat's principal to its collateral at the count, zero for a seat that owes (`count_seats_v4`, file 06), and turns the pool on, so the principal is kept from that count on. `dev_sidecar_v4`, on a test network only, turns the pool on with every principal zero.
- A credit from the deposit inbox is a deposit: once the pool is on, `inbox_credit_v4` names the sidecar writable as its first remaining account, before the views, and raises the principal of each seat it credits; `credit_claim_v4` names it the same way and raises the principal by the claim (`PrincipalUnnamed` otherwise).
- A seat given back has no principal. The rule above starts a new owner from nothing only when its first payment is into collateral: a seat taken with no payment (`set_seat_access_v4` takes one for an owner whose view holds none) and then credited by a call that writes no principal (`vault_claim_v4`) would read the last owner's principal, which a loss that took the collateral to zero left standing, and could take that much out while profit waits. So once the pool is on, every call that gives a seat back sets its principal to zero, and its wait bits (4.2) with it. On the next layout three calls give a seat back, and no other does: the engine's only release is `release_seat`, private to `crates/engine/src/seats.rs`, reached through `close_seat` and `release_if_empty`, and the program reaches those only from these three.
  - `close_trader_v4` (`close_seat_pooled`), which names the sidecar writable whenever its view holds a seat (`PrincipalUnnamed` otherwise, and nothing is written).
  - `release_empty_seats_v4` (`release_empty_seats_listing`), which names it writable already.
  - `withdraw_v4` and `withdraw_by_key_v4`, collateral or spot, when the withdrawal empties a seat that lists no exit (`debit_view_held`, then `WithdrawLoss::after_payout`, `instructions/v4_loss.rs`), which then name it writable (`PrincipalUnnamed` otherwise, and the call changes nothing). A collateral withdrawal that empties a seat would leave the principal at zero by its own rule; a spot one, which writes no principal while the seat stays, sets it to zero.

  The current layout's `close_trader`, `release_empty_seats`, `withdraw` and `withdraw_by_key` give seats back too, but run only before the switch, when no seat has a principal. Tests `a_seat_given_back_leaves_its_next_owner_no_principal_to_take_while_profit_waits` (`programs/noirwire-orderbook/src/withdraw_tests.rs`), over each of the three calls and both assets of a withdrawal, and `a_seat_given_back_has_its_principal_set_to_zero` (`crates/engine/tests/loss.rs`).

What that keeps (proptest `what_leaves_never_exceeds_what_was_paid_in_and_profit_that_finished_waiting`, `crates/engine/tests/loss.rs`): over any run of collateral and spot deposits and withdrawals, moves either way, trade results, money parked in a bucket or a vault and brought back, and incidents opening and settling, what the seat has taken out never exceeds what was paid into it plus the most profit it held at a moment when nothing waited.

Clearing bit 10 or 11 while bit 12 is set suspends the wait with them, as `require_open` reads every bit a bit needs; setting the bit again resumes the wait from the principal every payment kept meanwhile (test `clearing_a_bit_the_wait_needs_suspends_it_and_setting_it_again_resumes_from_true_figures`). Tests `a_withdrawal_while_the_profit_wait_is_off_still_lowers_the_principal_it_later_holds_to`, `a_deposit_by_anyone_while_the_profit_wait_is_off_raises_the_principal` and `the_principal_the_wait_reads_is_always_the_true_one_whatever_the_bits_did` (`programs/noirwire-orderbook/src/inbox_tests.rs`).

### 4.2 The wait

Each perp row's `settled_at` is the last time a write of the row found the market unsettled (an incident open, a shortfall recorded, a debt marked, or an `owing` mark while the market's mark may not act, 4.5) before or after the write, or armed an `owing` mark (`RiskRow::stamped`, `RiskRow::owed`), and never moves back. A row is read unsettled at the moment of the read (`RiskRow::is_unsettled_at`), so an `owing` mark on a market whose feed has just gone stale holds profit with no write. Profit waits while any perp market is unsettled, or until `profit_wait` seconds after the latest `settled_at`, never less than `MIN_PROFIT_WAIT` (3,600): a setting below it, zero by default, waits that long, so profit never leaves the moment the last market settles. While it waits, a collateral withdrawal above the smaller of the seat's principal and its collateral is `ProfitWaiting`; at or below it, the withdrawal is checked as always (initial margin, fresh marks). Nothing else holds a withdrawal under bit 12: an exposed seat can always take out its principal not needed as margin, except that a seat with a position on a dislocated market cannot be valued and is refused by the freshness check until the gap confirms. With bit 15 clear this wait is exchange-wide: it holds the profit of every seat.

#### The group wait (bit 15, `group_wait`)

Bit 15 needs bit 12, whose wait it scopes. With it set, a seat that has not traded while a market group waited takes its profit out, whatever it holds. Clearing bit 15 goes back to the exchange-wide wait above, at once.

**The waits.** Read over the risk rows of every perp market, each at the moment of the call (`wait_scope`, `crates/engine/src/loss.rs`). `G` is a group of 2.1, `wait` is the wait above, and `wide_at` is a stamp in the header of the risk page that holds the row (below).

```
record(m)    = uncovered_shortfall != 0 || debt_waits != 0 || (owing != 0 && the mark may not act)
unsettled(m) = incident_open != 0 || record(m)

every seat waits  = some perp m: unsettled(m) || now < wide_at(page of m) + wait
group G waits     = some perp m in G: unsettled(m) || now < settled_at(m) + wait
waiting           = the groups that wait

profit of seat s waits  <=>  every seat waits  ||  (bits(s) & waiting) != 0
```

So an open incident or a record on any market holds every seat, and the groups matter only for the wait after incidents have closed. A record holds every seat because it can land on another group's market (3.1), because a debt mark or an `owing` mark on a market that cannot act may back winners in any group (4.5), and because a recorded shortfall leaves custody short until it is covered (4.4). The reads are taken at the moment because a feed that stops writes nothing: an `owing` mark becomes a record with no write.

**Which seats are bound.** Three bits of the seat's sidecar row, one a group (file 01 3.3). A call that changes a seat's position on any perp market binds the seat to every group that waits at that moment, whatever group the traded market is in: the maker and the taker of a fill, of an own, shared or vault order or of a fired exit; the target, the liquidator and the house of a takeover; and the seat a wind-down settles. A seat the call touches keeps only the bits of groups still waiting. A call that changes a position and cannot read every perp row, a liquidation or a wind-down's settlement with bit 11 clear, binds every group and clears no bit. A vault claim (`vault_claim_v4`) reads no row, so once the pool is on it binds the claimant's seat to every group, and the seat's next withdrawal waits for exactly the groups then waiting. With bit 15 open, a collateral withdrawal and a move from collateral to spot that succeed clear the bits of groups no longer waiting. The bits of a trade are written when the call succeeds, so a refused call writes none, and a seat that a range call passes over keeps the bits it had. They are written whenever the pool is on, whatever bit 15 holds, as the principal is (4.1), so opening the bit reads true bits. A seat given back has no bits.

**Why by trade, and by every waiting group.** A seat may hold a stock position marked at a gap that nobody has paid for yet, and its equity carries the gain. It can trade a crypto market with a second seat of the same owner at the edge of the crossing band, losing each time, and the second seat takes the gain out. A rule keyed on the traded market's group would let that through, since the second seat never touched a stock market. A rule that bound a seat because its counterparty was bound would let anyone test whether the maker they hit holds stocks. So the binding reads only the seat's own act and the public waits.

| Case | Result |
| --- | --- |
| A seat holds legs in several groups and does not trade | Holding never makes it wait: an unrealized gain is not collateral |
| It closes a leg of a group while that group waits | The close binds it; its profit leaves when every group waiting at the close has ended its wait. Principal leaves as always |
| It realized a gain before a group began to wait and has not traded since | The gain leaves at once |
| It trades a crypto market while the stock group waits | It is bound to the stock group and waits for that wait only |

**Why no order of calls lets out a gain backed by an unbooked loss.** As 4.3, this assumes that every deficit an incident creates is booked, paid or recorded, before the wait of its group ends, and that a debt left on a leg is marked (4.5). A gain nobody has paid for exists only where a counterparty went below zero, which under the margin rule (2.2) needs a print beyond the move limit, and that print opens an incident. The group waits from the incident's first write until `wait` after the write that ends it. Value reaches a seat's collateral only through a change of its position, which binds it, through a vault claim, or through payments by the insurance and fee seats, which pay debtors and collected fees. A bit set while a group waits stays while it waits, since clearing only drops groups whose wait has ended. By the time the wait ends the deficit is booked: if it was recorded, every seat waits until it is covered and `wait` has passed. So the group wait keeps what it keeps, and it is never stricter than the exchange-wide one, since no page stamp is later than a row's `settled_at` (below).

**The page stamp.** `wide_at` is a u32 of Unix seconds in the risk page header, bytes 18 to 22; bytes 22 to 24 stay zero and a page never stamped reads zero. It is written only while bit 15 is open (`PageStamp`, `crates/engine/src/risk_page.rs`), so with the bit closed no write moves a byte an earlier build refuses. A write that changes a row raises its page's `wide_at` to now when the stored row, or the new one once stamped (`RiskRow::stamped`), holds a record at that moment, or when the new row carries an `owing` mark stamped at that moment (`RiskRow::stamps_page`). The write that ends a record therefore stamps, and every seat waits `wait` from it; so do the arming, which stamps `settled_at` (4.5), and every write in its second. Each of these writes leaves the row's `settled_at` at now, so no page stamp is later than the `settled_at` of the row whose write made it, and that is why the group wait is never stricter than the exchange-wide one. A later write of a row that carries `owing` while the market's mark may act leaves `settled_at` where it was and does not stamp, so with bit 15 set every seat waits `wait` from an arming, as the exchange-wide wait does, and while the mark may not act, read at the moment. The record is read on the stamped row because a pausing write past the lapse holds one before `stamped` runs and none after: that write ends the mark, as the lapse does, and leaves `settled_at` where it was, so it does not stamp.

**Opening the bit.** No page is stamped while bit 15 is closed, so opening it inside the wait after a record would free every seat not bound to a group. A change of the gates that opens the group wait, by setting bit 15 or by setting a prerequisite under a stored bit 15, is therefore refused with `GroupWaitUnsettled` (410) while the exchange-wide wait holds at that moment (`require_group_wait_may_open`, `instructions/v4_features.rs`). Such a call names the risk pages of every perp market the root record names, by rising page number and read only, as its remaining accounts; every other change of the gates reads none. An `owing` mark on a market whose mark may act refuses it only inside the wait after its arming, since the waits read the row at every call and the first write after it stops acting stamps the page, unless that write ends the mark at its lapse. Tests `the_group_wait_opens_only_while_profit_waits_nowhere` and `group_wait_needs_profit_wait` (`programs/noirwire-orderbook/src/withdraw_tests.rs`).

**Engine tests** (`crates/engine/tests/loss.rs`): `a_seat_that_has_not_traded_during_a_stock_wait_takes_its_old_profit_out`, `a_close_during_a_wait_binds_the_seat_until_that_wait_ends`, `a_trade_on_another_groups_market_binds_the_seat`, `a_bound_seat_is_released_when_its_wait_ends_and_not_held_by_a_later_wait_elsewhere`, `a_recorded_shortfall_holds_every_seat_whatever_its_bits`, `a_debt_mark_holds_every_seat_for_the_wait_after_it_clears`, `with_group_wait_clear_the_wait_is_exchange_wide`, `a_put_after_a_trade_without_group_waits_fails_closed`, `a_seat_passed_over_in_a_range_keeps_at_least_its_bits`, `a_wind_down_settlement_binds_the_settled_seat`, `a_seat_given_back_has_no_wait_bits` and `an_owing_mark_on_a_closed_stock_market_holds_every_seat_and_binds_a_crypto_fill`; and the stamp in `crates/engine/tests/risk_page.rs`, `wide_at_round_trips_in_page_bytes_18_to_22`, `wide_at_is_stamped_by_a_write_that_finds_or_leaves_a_record_and_not_by_an_incident` and `an_owing_mark_stamps_its_page_only_at_a_write_that_leaves_settled_at_at_the_moment`.

**Which calls read the group wait.** `withdraw_v4` and `withdraw_by_key_v4` of collateral, and `transfer_between_balances_v4` from collateral to spot, which reads the seat's bits from the sidecar it already names. With bit 15 open a move to spot is refused only for a seat whose profit waits. Tests `under_the_group_wait_profit_waits_only_for_the_groups_its_seat_is_bound_to`, `transfer_to_spot_waits_only_for_a_bound_seat`, `a_seat_given_back_has_no_wait_bits` (`programs/noirwire-orderbook/src/withdraw_tests.rs`), `vault_claim_v4_binds_the_claimant_to_every_waiting_group` (`vault_bot_tests.rs`), `a_settlement_binds_the_settled_seat_to_the_waiting_groups` (`wind_down_tests.rs`) and `every_call_that_may_trade_names_the_wait_bits_of_its_fills_before_it_trades` (`v4_tests.rs`).

### 4.3 The ordering gap

Without the wait, a winner on a gap can close during the settle window and withdraw its gain before the losing side is liquidated and its shortfall recorded: liquidation is `StalePrice` while settling (6.2), the hold lifts when the window ends, and the loser's record lands only with the first liquidation after it. With bit 12 the gain waits until `profit_wait` after every market has settled, by when the record exists (test `two_seats_across_a_gap_cost_the_fund_no_more_than_the_group_cap`).

### 4.4 What stays exposed

A principal paid out during an unrecorded or uncovered shortfall comes from custody all seats share. If a shortfall exceeds its group's room, the fee seat and every seat's profit, the last principals out find custody short: the withdrawal fails at the token transfer and waits for a cover, never a haircut.

**Fees wait like profit.** The fee seat is paid from every market, pays what a group cap leaves (3.1) and has no principal, so with bit 12 set a collection of collateral fees (`collect_fees_v4`) is refused with `ProfitWaiting` while the exchange-wide wait of 4.2 holds, whatever bit 15 says: some perp market unsettled at that moment, or inside `profit_wait` of its `settled_at`. A collection of spot fees, and every collection with bit 12 clear, is as before. The accounts are unchanged. Tests `collect_fees_v4_waits_on_a_debt_mark`, `collect_fees_v4_waits_for_the_wait_after_an_incident_clears`, `collect_fees_v4_takes_spot_fees_during_a_wait` and `collect_fees_v4_with_bit_12_clear_is_unchanged` (`programs/noirwire-orderbook/src/withdraw_tests.rs`), and the page stamp of a row write, `a_row_write_stamps_its_page_only_under_the_page_stamp` (same file).

### 4.5 A debt left on a market whose mark may not act

**The gap.** A takeover can leave a cross account whose only positions are on markets whose mark may not act (closed with a silent feed, stale, dislocated, or paused), below zero. No liquidation takes those legs until the market's mark may act again (6.1), so no takeover leaves the account flat and no shortfall is recorded (3.1): the debt waits for that mark, up to the seven days of 6.1 or longer, while no market reads unsettled and the wait of 4.2 does not run. The seats that gained on the legs already taken could take their gain out meanwhile, and the shortfall recorded at the open would find that profit gone, which is the ordering gap of 4.3 stretched over a weekend.

**The rule.** With bit 12 set, a takeover that leaves its target's cross account holding no leg that may act (a mark that may act, on a market not paused), wound-down legs aside, marks the market of each of its legs that may not act, wound-down legs aside (`debt_waits` 1 in its row, 2.5), when the account's equity as a withdrawal values it is below zero or cannot be computed: each such leg at the edge of its group's planned gap that hurts it, its loss there in full and its profit as zero (file 05 7.5), so a group with no planned gap cannot value it and marks. A leg that cannot be valued (a dislocated or stale feed) is never an error: it counts as equity not computable, so it marks. A marked row counts as unsettled with an open incident and a recorded shortfall (`RiskRow::is_unsettled`), so profit waits while any row is marked (4.2; `withdraw_loss` reads a row still unsettled as unsettled now, and `require_transfer_free` refuses the move to spot). A wind-down's settlement under bit 12 marks by the same rule (`settlement_debt_waits`, which reads the seat as the settlement left it through the takeover's own `debt_waits_on`): a settlement that leaves its seat's cross account holding no leg that may act, wound-down legs aside, with equity below zero or not computable as a withdrawal values it, marks the market of each of its legs that may not act, wound-down legs aside. A seat's own state never fails a settlement: a dislocated, stale or paused leg elsewhere only makes the mark.

**A debt left on a leg that may still act.** With bit 12 set, a takeover or a settlement that leaves its target's account below zero as a liquidation counts it (`counted_equity`: every leg read whatever its price, one whose mark may not act at its edge with its profit zero) while it still holds a leg that may act, wound-down legs aside, arms `owing` on the market of each such leg and stamps `settled_at` (`debt_marks_on`, `RiskRow::owed`). A solvent account arms nothing, whatever its other legs, so a takeover never shows a solvent target's markets. This covers a partial takeover (a liquidator's size, or the house's take of 5.1), a leg held back under the group cap (3.1), an account with legs on several markets, and an isolated bucket left with lots on its own market. While `owing` is set the row is unsettled at every moment its mark may not act (closed, paused, unhealthy, wound down or stale), read at that moment; while the mark may act the row itself holds nothing, and the stamp of the arming still holds the wait that follows it (4.2; with bit 15, the page stamp of 4.2). It lapses at a write that finds the market already acting `OWING_LAPSE` (900 s) after `settled_at`; every return to acting is a write that stamps `settled_at`, so the lapse counts from the latest return. A debt mark turns into an `owing` mark at the first write that finds its market able to act, so a market that acts briefly and stops again before the keeper takes the leg still holds profit. The start of a wind-down clears both.

The first write of the row that finds its session open, its status not paused, its health HEALTHY, its market not wound down and its mark fresh (`MarketRisk::is_fresh`, the freshness every risk check reads: a mark, not dislocated, published no longer than `max_price_age` ago) clears the mark (`RiskRow::stamped`) and stamps `settled_at`: `set_session_v4` at an open whose feed has published, a resume, or else the first row write that finds a fresh mark, a price sync's (`sync_price_v4`) among them. A pause ends the wait only at the resume; a stale feed only at its next fresh print. A settling market keeps its mark until it is HEALTHY again, which costs nothing, since profit already waits on its incident. Profit then waits `profit_wait` more from the first moment a takeover may act on the leg, by when a keeper has taken it at that mark and any shortfall is recorded, as 4.3 says of a gap. A market opened while its feed is still silent keeps its mark. A wound-down market's legs are settled at its settlement price, never at a mark, so `start_wind_down_v4` clears its market's mark, and sets `wound_down` and the settlement price, when it rewrites the row; the market is SETTLING while any lot on it is held (file 05 7.9), which holds profit by itself, and the row write of its last settlement stamps `settled_at`.

**Why this rule and not another.**

- The mark records no amount. What the account owes is not known until a live mark prices the leg; an amount recorded now would hold every collateral withdrawal with bit 12 clear (`ShortfallOutstanding`, 10) and could be covered before it is owed.
- Not only closed markets. A takeover can leave a debt on a paused leg, which a liquidation never takes, or on a stale or dislocated one: no next takeover settles it until its mark may act again, so its profit has to wait the same way.
- It sits on the market's own row, since that market's mark may act again at a fresh price is what ends the wait, and the row write the open or its first fresh price already makes clears it with no other call. A mark on the liquidated market's row would need that row to learn of another market's open.
- Only the takeover or the settlement that leaves the debt sets it: a withdrawal cannot find such an account without reading every seat. A takeover or a settlement that leaves a leg whose mark may act cannot set a debt mark, since the write that sets it finds the mark able to act and `stamped` clears it at once; nothing guarantees the next takeover comes before that leg stops acting, so it arms `owing`, which outlives the writes of an acting market.
- Not a mark at every session close: it would hold every seat's profit every night and weekend, from each close to `profit_wait` after the open, whether or not any account owed anything.
- Not a refused close while a bankrupt account holds a leg: the program knows only the accounts a call has touched, and a market left open with a stale feed is worse (file 05 7.1).
- Not only a whole takeover of an account below zero: a position larger than every liquidator's margin would never be taken, and it does not cover the other ways to leave a leg.
- Not a count of open debts on each market: an account taken in parts would be counted twice and hold profit for ever, and telling accounts apart needs state on every seat.
- It waits for a fresh mark and not for the open alone: an open with a silent feed lets no takeover act, so a mark cleared then would let the wait end before the debt is recorded.
- It is read only through `is_unsettled`, which every reader of the wait already reads, and only under bit 12; with bit 12 clear nothing is marked and a liquidation writes no row but its own market's (10).

**Accounts.** A takeover that marks a market writes that market's row, so `liquidate_v4`, `liquidate_range_v4` and `liquidate_accounts_v4` name every risk page they name writable (the SDK's `liquidate`, `liquidateRange` and `liquidateAccounts` do). With bit 12 set, `settle_wound_down_v4` and `settle_wound_down_range_v4` name every risk page writable too, for the same reason (the SDK's `settleWoundDown` and `settleWoundDownRange` always do, and the keeper's settlement names every perp market's page). A mark whose page the call names read only is `DebtMarkUnnamed` (317), and the call changes nothing. With bit 12 set the check comes first: a liquidation or a wind-down's settlement that names any risk page read only is refused `DebtMarkUnnamed` before any seat is valued, whatever the target, so the refusal says nothing about it.

**What stays exposed.** A debt its owner pays down before the open, or a gap that never comes, still holds profit until the first fresh mark after the open and the wait after it; principal leaves as always (4.2). A market whose feed never publishes again keeps its mark, so profit waits on every seat until its feed returns or the market is wound down (7). The first fresh mark clears the mark whether or not a takeover then acts: a keeper that takes the leg later than `profit_wait` after it records the shortfall once the wait has ended.

Four more points stay open around `owing`:

- An account that goes below zero in the seconds before its leg stops acting, and that no call touches before it does, arms nothing: no call saw it. Its debt is recorded at the next fresh mark. It is the keeper's lag at the close, and no price move can be forced to make use of it.
- An arming less than `OWING_LAPSE` (15 minutes) before a close holds every seat's profit through the closure and `profit_wait` after the next open, even when the rest was taken minutes after the arming: about 17.5 hours overnight and 66 hours over a weekend.
- A keeper that takes the remainder more than `OWING_LAPSE` after the market acts again records the shortfall after the flag has lapsed; if the market stops acting first, the debt waits unrecorded, as with a debt mark. A market whose feed flaps never completes 15 minutes of acting, so its flag holds profit through each stale stretch and `profit_wait` after it, for as long as the flapping lasts.
- The maker's fill check reads every leg at its stored mark, so it counts a wound-down leg at the settlement price until the seat is settled (file 05 7.9).

Tests: `a_takeover_that_leaves_a_debt_on_a_closed_leg_marks_that_market`, `a_takeover_that_leaves_a_debt_on_a_paused_leg_marks_that_market`, `a_takeover_that_leaves_a_debt_on_an_open_stale_leg_marks_that_market`, `a_takeover_that_leaves_a_debt_on_a_dislocated_leg_marks_that_market_and_never_fails`, `a_marked_row_is_unsettled_until_a_write_finds_its_market_open_at_a_fresh_mark`, `a_market_opened_while_its_feed_is_silent_keeps_its_mark_until_a_fresh_price` (`crates/engine/tests/loss.rs`), `a_marked_paused_row_clears_only_when_resumed_at_a_fresh_mark` (`crates/engine/tests/risk_page.rs`), `a_settlement_that_leaves_a_debt_on_a_closed_leg_marks_that_market`, `a_settlement_that_leaves_a_debt_on_a_stale_or_paused_leg_marks_that_market`, `a_dislocated_other_leg_never_fails_a_settlement`, `a_wound_down_leg_never_shields_the_seat` (`crates/engine/tests/wind_down.rs`), `a_debt_left_on_a_closed_market_holds_profit_until_the_wait_after_its_first_fresh_mark`, `a_debt_left_on_a_paused_market_holds_profit_until_the_wait_after_its_resume` (`programs/noirwire-orderbook/src/withdraw_tests.rs`), `a_range_with_a_seat_holding_a_dislocated_leg_settles_every_seat`, `a_settlement_marks_the_closed_markets_it_leaves_a_debt_on` and `the_start_clears_the_mark_of_its_market_and_its_settling_holds_profit` (`programs/noirwire-orderbook/src/wind_down_tests.rs`). For `owing`: `a_partial_takeover_of_a_bankrupt_target_arms_its_market`, `a_partial_of_a_solvent_target_with_an_unpriced_leg_arms_nothing`, `a_house_take_that_leaves_lots_arms_their_market`, `a_takeover_that_leaves_a_bankrupt_target_a_leg_that_may_act_arms_that_leg` (`crates/engine/tests/loss.rs`), `a_settlement_of_a_solvent_seat_with_an_unpriced_leg_arms_nothing` (`crates/engine/tests/wind_down.rs`), `an_owing_row_holds_profit_only_while_its_mark_may_not_act_and_lapses_after_its_lapse_of_acting`, `a_debt_mark_turns_into_owing_at_the_first_write_that_may_act` (`crates/engine/tests/risk_page.rs`), `a_partial_takeover_then_a_close_still_holds_profit_until_the_rest_is_taken` (`programs/noirwire-orderbook/src/withdraw_tests.rs`), `a_call_naming_a_risk_page_read_only_is_refused_before_any_seat_is_valued` and `every_liquidation_checks_its_risk_pages_writable_before_valuing` (`programs/noirwire-orderbook/src/wind_down_tests.rs`).

## 5. The house first (bit 13, `house_first`)

### 5.1 The rule

With bit 13 set and a house seat named (`Root4.house_seat`), a liquidation of a target below maintenance whose equity on that account is at or below zero (bankrupt), and for which the market is the account's only position, first offers the position to the house, when the house holds the opposite side of the market in cross margin and every market it holds has a usable mark. The house closes `q` lots of both positions at the target's bankruptcy price `p_b = mark + floor(deficit / lots)` for a long target and `mark - floor(deficit / lots)` for a short one (refused below one), so the house never pays more than the deficit and a full close leaves the target at zero or fewer than `lots` atoms below it, a shortfall paid in the order of RULES 8.5. `q` is the smaller position, cut to what keeps the house at or above maintenance: `q <= (10,000 * E_H - M_H) / (10,000 * |p_b - mark| - mark * mm_bps)` when the divisor is positive, with `E_H` and `M_H` the house's equity and maintenance times 10,000, and checked again on the result. Both seats only reduce, so neither needs a slot and the market's open interest falls by `q`. A call in which the house took lots takes nothing else: the target's orders on the market are released and the keeper's own takeover comes with its next call, which finds the house's side spent or its room used, and the lots it leaves a bankrupt target arm `owing` on the market (4.5), so a close before that call still holds profit. The target's deficit on those lots becomes the house's loss at the mark, but for the atoms the rounding leaves, which the shortfall order of RULES 8.5 pays.

The deficit priced into `p_b` is the whole account's, so the house takes only an account's last leg: a target that kept another leg, a live one or one on a closed market valued at its frozen mark, would keep that leg's upside while the house paid the account's loss. Such a target is taken by a keeper at the mark with no bonus (the penalty is capped by equity, zero below zero), and the house is offered the last leg when it is the only one left (test `the_house_takes_nothing_from_a_target_that_keeps_another_leg`). Partial takes of that last leg stay: the price is the same per lot, so a part taken gives the target nothing the rest would not. Money is conserved, as both seats trade the same lots at the same price, and the house ends at or above maintenance, checked on the result (proptest `the_houses_take_conserves_money_and_keeps_it_at_maintenance`).

### 5.2 The house's own loss

The house never takes more than keeps it at maintenance, so its loss from a take is bounded by its equity above maintenance (test `the_house_takes_no_more_than_keeps_it_at_maintenance_and_the_keeper_takes_the_rest`). A house that later goes under maintenance is liquidated like any seat; a deficit it leaves follows 3.1, a group-capped spend and then a recorded shortfall, which holds withdrawals and never reduces a deposit.

### 5.3 The designed backstop

`backstop_reduce_v4` and the destination byte of file 02 10.3 to 10.5 are not built. What happens instead: the house first (5.1), then any keeper at the mark with no bonus, then the insurance seat within its group's room, then the fee seat, then the market's record and reduce-only.

## 6. Liquidation beside a closed market, and while a market settles

### 6.1 A leg whose mark may not act (no bit)

A seat holding a position on a closed stock or metal market whose feed has gone silent used to be unliquidatable on every market: its health could not be computed, so a crypto loss beyond maintenance over a weekend stayed open (test `a_silent_leg_on_an_open_market_never_shields_the_seat`). Now a liquidation counts such a leg as file 05 7.5 "Liquidations, as built" says, whatever its market's state; the four conditions below are those of a frozen mark, which only withdrawals read:

- the market's risk row is closed (`session` 1, written only by `set_session_v4`, which needs bit 9 to close a market, so with bit 9 never set nothing changes);
- it is not the market liquidated: that market is read from its own accounts, open, so its own leg needs a mark that may act, and a closed market's position is taken over only at a fresh healthy mark as 7.8 of file 05 says (test `the_closed_market_itself_is_never_liquidated_at_its_frozen_mark`);
- the mark is not zero, the health is HEALTHY, the mark is stamped no later than now, and it was no older than `max_price_age` when the market closed, or was published since (a late close is recorded with none, file 05 7.1, until a print no older than `max_price_age` at the close reaches the row);
- the market closed at most `CLOSED_VALUATION_MAX` (604,800 s, seven days) ago (test `a_frozen_mark_values_nothing_past_the_limit_or_when_it_was_stale_at_the_close_and_the_leg_counts_at_its_edge`).

Its maintenance is at its stored mark. The frozen mark is a valuation price only: the liquidator, and the house under bit 13, still need a mark that may act on every market where they hold a position (test `a_keeper_holding_a_closed_leg_cannot_take_a_position_over`); no fill or transfer reads it. A withdrawal reads it while bit 9 is set, valuing the leg at the edge of its group's planned gap (2.1) that hurts it, with the leg's loss there in full and its profit counted as zero, so it takes out only what survives that gap (file 05 7.5, "Withdrawals, as built"); with bit 9 clear a seat with a closed leg whose feed is silent cannot withdraw until the market opens and its mark is fresh. Test `a_closed_markets_frozen_mark_values_its_leg_and_the_seat_is_liquidated_elsewhere` (`crates/engine/tests/closed_valuation.rs`): a long of 50 lots on a crypto market and 2 on a closed stock market whose feed has been silent ten minutes is liquidated on the crypto market, its stock leg counted at its edge and left as it was. Tests of the shield that is gone: `a_stale_close_never_leaves_a_cross_crypto_leg_unliquidatable`, `a_frozen_winner_never_props_up_a_losing_crypto_leg`, `penalty_cap_uses_counted_equity`, `a_dislocated_leg_never_shields_the_seat` (`crates/engine/tests/closed_valuation.rs`), `a_silent_leg_on_an_open_market_never_shields_the_seat_from_the_sweep` (`crates/engine/tests/liquidation_accounts.rs`) and `a_wound_down_leg_never_shields_the_seat` (`crates/engine/tests/wind_down.rs`).

What stays exposed: a move beyond the planned gap at the next print. A hedged seat whose closed or stale leg is in profit is judged as if that profit did not exist until a live mark confirms it; that is the price of never letting an unconfirmed gain carry a losing leg.

### 6.2 While a market settles (bit 11)

After a confirmed gap a market is `ORACLE_SETTLING` for the settle window (900 s at launch, file 05; at least 60 s) and today every liquidation on it, or by a liquidator holding it, is `StalePrice` (`MarketRisk::usable_mark` needs a healthy market). With bit 11 set, a liquidation may act on a settling mark that is fresh (`MarketRisk::liquidation_mark`), at the confirmed price, with every other protection unchanged: worst price, penalty capped by equity, the liquidator's initial margin, the group cap. A dislocated mark, before the gap confirms, never acts.

## 7. A dead-feed wind-down (bit 14, `wind_down`)

Built, and specified in file 05 7.9: with bit 14 set, the admin closes a perp market whose feed has been silent for `dead_after` (2.1) seconds at one settlement price inside the market's band (`start_wind_down_v4`), anyone else may start it after twice that silence, at the last accepted mark and never while the exchange is paused, and anyone then settles each seat on it at that price (`settle_wound_down_v4`, `settle_wound_down_range_v4`), its debt paid as a liquidation's is, under the group cap of 3.1 when bit 11 is set. Bit 14 gates only the start: a settlement is admitted by the market's own wind-down record (the settlement price in its extension), not by the bit, so clearing the bit never strands a market already wound down, whose settlements go on. With bit 14 clear and no wind-down started, a market whose feed stops keeps its last mark; once that mark is older than `max_price_age`, orders and liquidations on it refuse as stale and withdrawals of seats holding it refuse at the freshness check, and the only paths are the admin's `restrict_market_v4` (reduce-only or paused) and, on a test network build, `reset_price_v4`. The start is also refused while the mark is no older than `max_price_age`, and a wound-down row is never fresh (file 05 7.9).

## 8. The same owner on both sides of a gap

No check links two seats of one owner, and none is possible. What bounds such a pair: the group rule of 2.3 bounds what a gap of its markets can cost at their caps; the group cap of 3.1 bounds what the fund pays for the losing seat to the group's room, the rest recorded; with bit 12 the winning seat's gain waits (4.2) while its principal may leave. Worked example (test `two_seats_across_a_gap_cost_the_fund_no_more_than_the_group_cap`): two seats of 5,000 atoms each, long and short 50 lots at 1,000 at ten times, the mark gaps 25% to 750; the long is 7,500 short, the fund of 10,000 with a 3,000 bp share pays 3,000, 4,500 is recorded, and the short's 12,500 gain cannot leave beyond its 5,000 principal. Residual exposure: the pair takes at most its group's room from the fund per clear of the spend, and while the recorded shortfall stays uncovered every seat's profit waits.

## 9. Operations

- `make mainnet-next-admin ACTION=sizing KEEPER_STEPS=<steps> GAPS=<crypto,stocks,metals> SHARES=<crypto,stocks,metals>` (and the `local-` and `rehearsal-` targets) reads every perp market's settings and risk row and the insurance seat, prints each market's margin use over the keeper's steps and what a gap of its group costs at its cap and mark, and each group's loss against its share of insurance, then shows `set_sizing_v4` with the figures given; it sends only with `APPLY=yes`. Figures outside the bounds of 2.1 are refused before anything is read. A ledger the rollup does not serve is said so, and the shares are then not read.
- With bit 10 set, `ACTION=update-market` names the ledger and every perp market's risk page, which the check reads.
- `ACTION=features OPEN=group_wait` opens bit 15. It refuses before sending while a prerequisite is closed or a perp market's row holds the exchange-wide wait at the rollup's clock (`groupWaitOpenRefusal`, `ops/next-admin-request.ts`), which the program refuses too (4.2).

## 10. With the bits clear

With bits 11 to 13 clear, which is the default: a shortfall draws on the whole insurance seat, then the fee seat, and records the rest (file 02); every collateral withdrawal is refused while any market records a shortfall or any perp market's price is not healthy (`seats::withdraw`); no seat's principal is read for a hold; a bankrupt position is taken by a liquidator at the mark with no bonus; and for the settle window a liquidation on the market is `StalePrice`. The loss rules then change nothing: the engine's wrappers with no rules are the calls they wrap (tests `without_a_room_the_liquidation_is_the_current_one` and `without_a_cap_no_leg_waits_and_the_fund_pays_the_whole_debt`). The risk row still counts insurance spend and stamps `settled_at`, and once the pool is on every payment keeps the principal (4.1), so setting a bit later starts from true figures.

## 11. Errors

| Code | Name | When |
| --- | --- | --- |
| 311 | `ProfitWaiting` | A collateral withdrawal above the seat's principal, or a move from collateral to spot, while profit waits (4.2) |
| 222 | `SessionTransitionInvalid` | `set_session_v4` with a session other than open (0) or closed (1), or the session the market already has. A close is never refused for its mark (file 05 7.1) |
| 312 | `LossSettingsInvalid` | `set_loss_settings_v4` with `profit_wait` above 604,800 or `dead_after` outside 3,600 to 604,800 s; `set_features_v4` setting bit 12 before the pool is on; or `set_features_v4` setting bit 14 while the stored `dead_after` is below 3,600 (not set) |
| 313 | `PrincipalUnnamed` | The pool on, whatever the loss bits, and a collateral deposit, withdrawal or credit, a move between balances, a close of a seat (`close_trader_v4`), or a withdrawal that gives its seat back does not name the sidecar writable (4.1) |
| 314 to 316 | `WindDownEarly`, `WindDownState`, `WindDownPrice` | The wind-down of 7, each as file 05 7.9 says |
| 317 | `DebtMarkUnnamed` | With bit 12 set, a liquidation or a wind-down's settlement names a risk page read only; refused before any seat is valued (4.5) |
| 410 | `GroupWaitUnsettled` | `set_features_v4` opening the group wait while profit waits across the exchange (4.2) |
| 430 | `GroupChangeUnsettled` | `attach_market_ext_v4` or `update_market_ext_v4` moving a perp market to another group while its row is unsettled, holds an `owing` mark or is inside its profit wait (2.4) |
