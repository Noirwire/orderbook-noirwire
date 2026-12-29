# NWX4 part 2: money, margin and liquidation

This part is the contract for where every atom sits, how cross and isolated margin move it, what the custody meter counts, how a liquidation always finds a destination, how the shared-budget maker is margined, and which stored integers can never overflow. It is one of seven parts; the README of this folder maps them.
The scope is cut to what removes state: isolated margin lives only on the four inline seat slots; there is no shared-lot counter (a shared order is simply not counted in the seat's open lots); a market never needs a second reconcile account (the socialised-loss scan writes only the ledger header and the meter, and applies in pages of eight markets).
Marks: (code) is read from source with `file:line`; (derived) is arithmetic shown; (proposed) is a choice made here. Paths are relative to the repository root. Words follow file 06 (header, schema byte, tags), file 05 (risk row, usable mark) and file 01 (sidecar, bucket, handle).

---

## 0. Depends on

From the seats, sidecar and pool part (file 01 sections 2, 3, 5 and 8; section numbers in the form `3.9.1` below are sections of this file):

1. **Bucket money fields.** Each of the four buckets of a sidecar row keeps, at bucket offset 0, `cash` as an **i64** (the earlier `isolated_quote` u64 becomes signed), and at bucket offset 17 `mode` (0 cross, 1 isolated). `exit_count` stays at bucket offset 16. A bucket belongs to the market of the seat's `slot_markets[i]`.
2. **Isolated is inline only.** Overflow position bodies (3.9.1) are cross margin only at launch: body bytes 40..48 (`isolated_quote`) and byte 75 (`mode`) are reserved and must be zero; a loader treats non-zero as `SchemaUnknown`.
3. **Cross positions take an inline slot first.** A cross order claims a free inline slot (code `crates/engine/src/state.rs:427`) before it claims an overflow position, so an isolated order is refused only when all four inline slots hold something (section 4.2).
4. **Chain walks.** Every valuation of a seat walks `overflow_head` through `next_position` and visits exactly `overflow_count` positions on the seat's home page, read only (4.4). A cross position body exposes `base`, `quote`, `funding_checkpoint`, `open_bid_lots`, `open_ask_lots` at body offsets 0..40 (3.9.1).
5. **Pinned positions of the insurance seat.** A position slot of seat 1 (the insurance seat) is never released, reaped or retagged while the market exists (section 10.1). The pool part must honour `pinned` for any slot whose `owner_seat` is 1.
6. **`holds_nothing_v4`** (file 01 3.6) includes the money rules of section 4.7: collateral zero, every spot balance zero, every bucket cash zero.
7. **Sidecar row bytes** (file 01, 3.3): `shared_count` at row byte 121 (u8); `flags` at byte 122: bit 0 house, bit 1 vault, bit 2 shared budget enabled, bit 4 escrow (vault part); `incarnation` at byte 112 (u32); bucket stride 24. Bit 3 is not used and stays reserved. A seat with bit 1 or bit 4 set is refused by the instructions of section 11 that credit or debit a seat outside a fill (`VaultSeat`).

From the order and trigger part:

8. **Order flag.** `Order.flags` bit 2 (value 4) is `SHARED_BUDGET` (3.11), the only order flag this file defines; it is accepted from a house seat only (file 07 R5). `place_order_v4` carries one byte `order_flags` (byte 102 of its data, file 07 3.2) whose bit 0 asks for a shared-budget order. No flag marks a resting reduce-only order: a reduce-only order matches and never rests (file 07 R1). A shared order is post-only and cross margin (section 6.1).
9. **Release path.** `release_order` (code `crates/engine/src/book.rs:151`) takes the `Order` and must skip the open-lot decrement when the order is `SHARED_BUDGET`; the full-fill path (code `crates/engine/src/orders.rs:443-469`) subtracts lots itself and closes the slot directly; every end of an order, both paths included, then calls the one terminal hook of file 01 D5(c) exactly once. `rest_on_seat` (code `crates/engine/src/orders.rs:806`) must skip the open-lot increment for a shared order.
10. **Per-fill hook.** The matching loop calls `shared_clip` (section 6.3) for a maker order with `SHARED_BUDGET` before `try_fill` (code `crates/engine/src/orders.rs:586`) and fills the clipped size.
11. **Liquidation result.** The 64-byte liquidation result carries a one-byte `destination` (0 liquidator, 1 backstop, 2 mixed: a range call whose takeovers went to both). It is byte 60 of the 64-byte result (file 07 9). Status value 10 `NoDestination` is added to `LiquidationStatus` (code `crates/engine/src/liquidation.rs:26-41` has 1 to 8; 9 is `LiquidatorSlotsFull` of the program, file 07 9); results decode by `kind` as in 5.9.
12. **Backstop unwind.** `backstop_reduce_v4` (section 10.5) runs the ordinary reduce-only IOC matching path with seat 1 as the taker and no view; the order part exposes that path by seat index.

From the risk, funding and session part (3.5, 3.6, 12):

13. **Risk row fields read here:** `mark`, `publish_time`, `shortfall`, `funding_index`, `max_age`, `im_bps`, `mm_bps`, `close_guard_bps`, `status`, `oracle_health`, `effective_session`, `session_changed_at`, `kind`. Two marks, both defined by the markets part (05, 7.5): a **live mark** (`usable_mark`: healthy, fresh, session open) for every action price, and `valuation_mark(row, now)` (the live mark; or, in a closed market for at most `CLOSED_VALUATION_MAX`, the frozen mark; or, while the market is reopening, the fresh healthy synced mark; always positive, healthy, no incident) for equity, margin, `debit_check` and the valuation cache. The one table of what each purpose may do in each session state is file 05 7.6. Every "usable" in this part for a held position means `valuation_mark` exists; a position in a closed or reopening market adds `close_guard_bps` of its notional to initial margin only (4.6).
14. **House skew.** Any instruction that changes the position of a seat whose sidecar `flags` bit 0 is set (seat 1 always) first runs the funding accumulator of 3.5.1 for that market, then updates `house_net_lots` (this part names the call points: backstop takeover and `backstop_reduce_v4`).
15. **`status`:** the market status values and `STATUS_REDUCE_ONLY` (code `crates/engine/src/state.rs:28-30`) exist as today.

From the deposits part (`03-deposits.md`): the meter writes of `inbox_credit_v4` and `acknowledge_sweep_v4`, the cursor quantity `unswept = credited_total - swept_acked_total`, and the withdraw floor `UnsweptFunds`. `withdraw_*`, `collect_fees_v4` and `set_custody_cap_v4` list the cursor (read) so they can evaluate I2. From the vault part (`04-vault.md`): the vault and escrow rows of the double-entry table join section 3.2 under the same rule.

From the migration part: seat 1 gets its sidecar row (`incarnation` 1, `flags` bit 0) and one pinned position slot per perp market before activation; the meter is initialised by section 7.4; every perp market's `open_interest_cap` and live open interest are at most `OI_CAP_CEILING` (section 8.1) or the migration refuses.

## 0.1 Provides

| Name | Value | Mark |
| --- | --- | --- |
| `BOOKED_CEILING` | 2^50 = 1,125,899,906,842,624 atoms | (proposed) |
| `RECAP_HEADROOM` | 2^46 = 70,368,744,177,664 atoms: `cap` may not exceed `BOOKED_CEILING - RECAP_HEADROOM`, so an insurance recapitalisation (10.5) always fits under the ceiling | (proposed) |
| `INDEX_LIMIT` | 2^40: the funding index of a market never leaves `[-2^40, 2^40]`; a funding step that would is refused (8.1, H7) | (proposed) |
| `OI_CAP_CEILING` | 2^17 = 131,072 lots, replaces `MAX_OPEN_INTEREST_CAP` 2^24 (code `crates/engine/src/state.rs:85`) in `MarketParams::check` for every market | (proposed) |
| `NOTIONAL_CEILING` per market | 2^52 atoms = `OI_CAP_CEILING * MAX_PRICE` | (derived) |
| `QUOTE_LIMIT` | 2^61 atoms: a growing fill may not leave `abs(quote)` above it | (proposed) |
| `CASH_CEILING` | `BALANCE_CAP` = 2^62 (code `crates/engine/src/state.rs:76`) for every credit | (code) |
| `SHARED_MAX_ORDERS` | 56 | (proposed) |
| `SCAN_SEATS_PER_CALL` | 4,096 | (proposed, measure) |
| `COVER_RANGE_MAX` | 64 seats | (proposed, measure) |
| `JOURNAL_ENTRY_LEN` | 344 bytes (312 + 32) | (derived, 5.4) |
| `VALUATION_ENTRY_LEN` | 56 bytes | (derived, 5.5) |
| `CustodyMeter` | 88 bytes, section 7.1 | (derived) |
| `HouseRegistry` | 280 bytes, section 9 | (derived) |
| `MakerBudget` | 128 bytes, section 6.2 | (derived) |
| Functions | `debit_check(seat, amount)`, `seat_equity(seat)`, `seat_initial_margin(seat)`, `book_value(seat)`, `shared_clip(...)`, `max_fill_interval(alpha, beta)` | sections 4, 6 |
| Error names | section 13; numbers 229 to 234 in file 06 12.3 | (proposed) |
| Money invariants | M1 to M20 (section 12) | |
| Instructions | `deposit_v4`, `fund_insurance_v4`, `collect_fees_v4`, `withdraw_v4`, `withdraw_by_key_v4`, `transfer_between_balances_v4`, `move_isolated_v4`, `set_custody_cap_v4`, `set_house_v4`, `enable_shared_budget_v4`, `close_budget_v4`, `liquidate_v4`, `liquidate_range_v4`, `cover_shortfall_v4`, `cover_shortfall_range_v4`, `reconcile_scan_v4`, `reconcile_apply_v4`, `backstop_reduce_v4` | section 11 |
| Largest writable count | 18 (`backstop_reduce_v4` and `liquidate_range_v4`, each with the heap); single liquidation 13; withdrawal 7 (with the sidecar release) | section 11 |

`set_margin_mode_v4` does not exist in this layout (files 04 and 06 no longer list it): the margin mode of a slot is named by the order that claims the slot (4.2), so there is nothing to change separately. As built it exists and the order names no mode (4.9).

---

## 1. Constants

| Constant | Value | Mark |
| --- | --- | --- |
| `BALANCE_CAP` | 2^62 | (code) `crates/engine/src/state.rs:76` |
| `MAX_PRICE` | 2^35 atoms per lot | (code) `crates/engine/src/state.rs:80` |
| `BPS` | 10,000 | (code) `crates/engine/src/math.rs:4` |
| `MIDPOINT_DIVISOR` | 2 | (code) `crates/engine/src/orders.rs:29` |
| `MAX_FUNDING_CAP_BPS` | 100 | (code) `programs/noirwire-orderbook/src/state.rs:66` |
| `FUNDING_STEP` | 3,600 s | (proposed, 3.5) |
| `RESERVED_SEATS`, `FEE_SEAT` 0, `INSURANCE_SEAT` 1 | | (code) `crates/engine/src/state.rs:17-20` |
| `MAX_POSITIONS_PER_SEAT` | 56 = 4 inline + 52 overflow | (derived, 4.1 of the layout) |
| `MAX_FILLS` | 32 | (code) `crates/engine/src/state.rs:14` |
| `LIQUIDATION_JOURNAL_ENTRIES` | 4 | (code) `crates/engine/src/journal.rs:19` |
| `RECONCILE_SEATS_PER_CALL` today | 8,192 | (code) `programs/noirwire-orderbook/src/state.rs:38` |

---

## 2. The balance sheet

### 2.1 Where one atom of the collateral mint can sit

For the collateral mint every atom is in exactly one of these places. Types are the stored types.

| Place | Field | Type | Counted in margin equity |
| --- | --- | --- | --- |
| cross cash | `seat.collateral` (realized PnL of cross positions lands here at flat) | i64 | yes |
| isolated cash | sidecar bucket `cash`, signed; negative while the slot holds a live position is only the fees and funding charged to the bucket (its equity decides), negative on a flat slot is residual debt (4.5) | i64 | in that bucket's equity only; **never in any cross check** |
| spot balance of the collateral token | `seat.spot[collateral_token].available + locked` | u64 each | no (not in `equity_of`, code `crates/engine/src/margin.rs:221-235`) |
| position legs | `slot.quote` of every position, inline and overflow | i64 | yes (cross) or bucket (isolated) |
| unsettled funding | not stored: `base * (F - funding_checkpoint)` of every position | derived | yes, subtracted |
| fee seat, insurance seat | `collateral` of seats 0 and 1 | i64 | yes |
| vault and escrow seats | ordinary seats (04-vault.md) | | yes |
| unswept inbox credit | counted by the deposits part: `unswept = credited_total - swept_acked_total` | derived | n/a |

There is no stop reserve, no bond held outside a seat, no cash held in the vault accounts, and no money in the maker budget. A conditional record or a shared-budget order locks nothing.

**Definitions.** For a seat `s`, with `F_m` the funding index of market `m` and `mark_m` its mark:

- `slot_value(p) = base * mark + quote - base * (F - funding_checkpoint)` (all in i128).
- `cross_equity(s) = collateral + sum over cross positions p of slot_value(p)`. This is the existing `equity_of` (code `crates/engine/src/margin.rs:221`) restricted to cross positions.
- `bucket_equity(s, i) = cash_i + slot_value(position of inline slot i)` for an isolated slot `i`.
- `seat_equity(s) = cross_equity(s) + sum over isolated slots of bucket_equity(s, i)`.
- `book_value(s) = seat_equity(s) + spot[collateral_token].available + spot[collateral_token].locked`.

`seat_equity` is an accounting total (I1, the vault part's reads). **No margin or qualification test uses it: every margin test, including a liquidator's, uses `cross_equity` against cross requirements, and every bucket test uses that bucket's own numbers**, because an isolated winner cannot pay a cross loss. `seat_equity(seat) -> Result<i128, MarkUnusable(market)>` and `seat_initial_margin(seat) -> i128` (the functions the vault part calls) fail with `MarkUnusable(market)` when a market in which the seat holds a position has no `valuation_mark` (section 0 item 13); they never substitute a stale mark.

### 2.2 Reconciliation identities (a test computes each from stored state)

For the collateral mint, with every ledger seat counted (fee, insurance, vault, escrow, house included), every position of every seat (inline and every overflow body of every page), and every market's marks equal to any common values:

- **I1, book value.** `sum over seats of book_value(s) = CustodyMeter.booked`.
- **I1', the mark-free form** (used by tests and by the migration; needs no oracle): `sum of collateral + sum of spot[collateral_token] (available + locked) + sum of bucket cash + sum over all positions of (quote - base * (F_m - funding_checkpoint)) = booked`. It is the same quantity because `sum of base` over all seats is zero in every market (M9), so `sum of base * mark` is zero.
- **I2, custody.** `custody_token_balance + unswept = booked + custody_surplus`, with `custody_surplus >= 0`. `unswept` is the cursor quantity of the deposits part. Surplus is tokens that arrived outside every metered route; it is reported, never credited. A negative surplus means custody is short and every withdrawal of collateral stops (`CustodyShort`, section 13).
- **I3, flows.** `booked = baseline + inflow_total - outflow_total (mod 2^64)`. `inflow_total` and `outflow_total` are wrapping counters; because `booked <= 2^50` (equality is allowed), the congruence has exactly one solution and is exact (section 8.3). `baseline` is the value of `booked` at activation and is written once.
- **I4, other mints.** For a registered mint other than the collateral mint: `sum over seats of (available + locked) = custody balance of that mint`, and the custody balance only falls (spot markets and deposits of other mints are refused at launch). As built `deposit_v4` takes any registered asset, as the live `deposit` does, so a balance of another mint can rise only where such a mint is registered; the equality holds either way, a seat's balance of it crosses the switch untouched (file 06 5.4, C1) and `withdraw_v4` pays it out, and the meter books the collateral mint alone (7.3).

Why I1 holds (derived, and the reason each double entry of 3.2 is legal):

- A fill moves `p * s` between two quote legs of opposite sign: the sum of quotes is unchanged.
- A close to flat moves `quote` into cash (cross collateral or bucket cash) and zeroes `quote`: the sum is unchanged.
- A fee moves atoms between collateral balances: unchanged.
- Funding. Equity subtracts `base * (F - cp)`. Settling a position moves `base * (F - cp)` out of its quote and sets `cp = F`: that seat's value is unchanged. A step `F -> F + dF` changes seat values by `-base * dF` and the sum over seats by `-dF * sum of base = 0` (M9). So the sum of values never moves except through a metered flow.
- Unsettled funding is not subtracted again when it is settled, because the settled amount leaves the quote and the unsettled term goes to zero in the same step. Equity is therefore invariant under settlement, which is why no instruction settles a position it is not changing (5.3).
- A realized profit of one seat while its counterparty is still open changes the sum of `collateral` fields without a deposit: that is why I1 sums book value, not collateral.
- A loss that exceeds a seat's cash is a negative field (cross collateral or bucket cash), counted once, with its sign. Writing a debt off (setting it to zero without moving atoms from another seat) would break I1 by exactly the amount; no instruction does that. The recorded shortfall is a memo of such debts, not an addend of I1.

### 2.3 Test vectors for the identities (atoms)

Parameters: fee 100 bps, `fee_insurance_share_bps` 2,500, mark and prices as stated.

| Step | State after | `sum collateral` | `sum quote` | `sum book value` | `booked` |
| --- | --- | --- | --- | --- | --- |
| A deposits 1,000; B deposits 1,000 | A c1000, B c1000 | 2,000 | 0 | 2,000 | 2,000 |
| A (taker) buys 10 lots from B at 100. Fee `ceil(1000 * 100 / 10000)` = 10; insurance `floor(10 * 2500 / 10000)` = 2, fee seat 8 | A c990 base +10 q -1,000; B c1000 base -10 q +1,000; fee 8; insurance 2 | 2,000 | 0 | at mark 105: A 990+50 = 1,040; B 1,000-50 = 950; 8; 2 = 2,000 | 2,000 |
| funding index +3 per lot (A long pays) before any settlement | same fields | 2,000 | 0 | A 1,040 - 30 = 1,010; B 950 + 30 = 980; 10 = 2,000 | 2,000 |
| A sells 10 to B at 110. Fee `ceil(1100 * 100 / 10000)` = 11; insurance 2, fee seat 9 | A: funding settled first, quote -1,000 - 30 + 1,100 = 70, collateral 990 + 70 - 11 = 1,049; B: quote 1,000 + 30 - 1,100 = -70, collateral 930; fee 17; insurance 4 | 1,049 + 930 + 17 + 4 = 2,000 | 0 | 2,000 | 2,000 |

The last row is the mark-free form: positions are flat, `base = 0` everywhere, so I1' is `sum of collateral = 2,000`.

Isolated residual debt, one seat: cross collateral 100, bucket cash 5, the isolated position closes flat with a realized loss of 8. Bucket cash is `5 - 8 = -3`. `seat_equity = 100 + (-3) = 97`. The counterparty gained 8. Before: `100 + 5 = 105`; after: `97 + 8 = 105`. I1 holds with the debt counted once. Zeroing the bucket would give 100 and a sum of 108: forbidden.

---

## 3. Every transfer as a double entry

`dBV` is the change of the sum of book value; only rows with a meter effect change it.

| Event | Debit | Credit | Meter | dBV |
| --- | --- | --- | --- | --- |
| `deposit_v4` (collateral token only; file 03 6.2) | custody token account | `collateral` of the beneficiary | `booked += a`, `inflow += a`, cap check | +a |
| `inbox_credit_v4` (deposits part) | tokens in the base vault | `collateral` of the depositor | `booked += a`, `inflow += a`, cap check | +a |
| `fund_insurance_v4` | admin token account | insurance `collateral` | `booked += a`, `inflow += a`, cap check | +a |
| `withdraw_v4`, `withdraw_by_key_v4` | `collateral` after `debit_check` | owner token account | `booked -= a`, `outflow += a` | -a |
| `collect_fees_v4` | fee seat `collateral` | admin token account | `booked -= a`, `outflow += a` | -a |
| `transfer_between_balances_v4`, collateral to spot | `collateral` after `debit_check` | `spot[collateral_token].available` | none | 0 |
| `transfer_between_balances_v4`, spot to collateral | `spot[...].available` | `collateral` | none | 0 |
| perp fill | maker `quote`, taker `quote` (opposite signs) | | none | 0 |
| taker fee, cross position | taker `collateral` | fee seat `collateral`, insurance `collateral` (`split_fee`, code `crates/engine/src/orders.rs:314`) | none | 0 |
| taker fee, isolated position | taker bucket `cash` | the same two seats | none | 0 |
| close to flat, cross | `slot.quote` | `collateral` | none | 0 |
| close to flat, isolated | `slot.quote` | bucket `cash` (may become negative) | none | 0 |
| bucket released (flat, no order, no record, `cash > 0`) | bucket `cash` | `collateral` | none | 0 |
| `move_isolated_v4` in | `collateral` after `debit_check` | bucket `cash` | none | 0 |
| `move_isolated_v4` out | bucket `cash` after the bucket check | `collateral` | none | 0 |
| funding settlement | `slot.quote` of one position | `slot.quote` of its counterparties through the index | none | 0 |
| liquidation takeover | target `quote`, liquidator or backstop `quote` (a fill at the liquidation price) | | none | 0 |
| liquidation penalty share (liquidator destination) | liquidator `collateral` | insurance `collateral` (`liq_insurance_share_bps`) | none | 0 |
| shortfall payment (cross or isolated) | insurance `collateral` (its free cash only, 10.4), then fee seat `collateral` | target `collateral` or bucket `cash` | none | 0 |
| insurance recapitalisation while in distress | admin token account | insurance `collateral` | `booked += a`, `inflow += a`, cap waived up to the debt (7.2) | +a |
| `move_fees_to_insurance` (unchanged) | fee seat `collateral` | insurance `collateral` | none | 0 |
| vault and escrow moves | rows of 04-vault.md 7.1 | | none | 0 |

Rule: an instruction that credits a seat from outside the rollup is metered with a cap check; an instruction that debits a seat toward outside is metered; every other row has no meter effect and preserves I1.

---

## 4. Margin: cross and isolated, per market per seat

### 4.1 What is cut at launch, and the room left

Isolated margin is available only on the four inline slots. A flat position in the overflow pool is cross margin only. House seats, vault seats, the escrow seat and the reserved seats are cross only (an isolated order from them is `MarginModeLocked`). Cut with this: isolated bodies in the pool (the isolated cash and mode bytes of 3.9.1, stop-entry bodies that name an isolated mode), `set_margin_mode_v4`, a per-position debt record, isolated cash that follows a position onto a page. Room left so it can be added without another layout change: body bytes 40..48 and 75 of an overflow position stay reserved for an i64 cash field and a mode byte; bucket `mode` values 2..255 are unused; gate bit 4 `isolated_margin` already exists. Adding isolated overflow later needs a new gate rule and the 4.4 checks on the page, no byte of an existing record moves.

### 4.2 Mode of a slot

The order that claims a slot names the mode (`margin_mode` 0 or 1 in `place_order_v4`). Rules:

1. A slot with a position, an open order, a conditional record (`exit_count > 0`) or non-zero bucket cash cannot change mode. An order that names the other mode fails with `MarginModeLocked`.
2. A slot with none of those (empty in the sense of 4.7, apart from its tag) is re-claimed by the next order, which names its mode afresh.
3. An isolated order needs an inline slot: if the seat already has a slot for the market it uses it (mode must match), otherwise it claims a free or empty inline slot, otherwise `IsolatedNeedsInlineSlot`. It never evicts a cross position from an inline slot.
4. Gate `isolated_margin` (bit 4) is required to open a new isolated position or to move cash into a bucket **unless** the move repays a negative balance (4.5). Reducing, closing, liquidating, moving cash out and repaying debt work with the gate clear.

### 4.3 Which positions count where

Cross margin covers only cross positions: `cross_equity`, initial margin and maintenance margin are sums over cross positions (inline cross slots plus overflow). An isolated slot is excluded from them entirely and carries its own numbers:

- `bucket_im(i) = worst_case_lots(slot_i) * mark * im_bps` and `bucket_mm(i) = abs(base_i) * mark * mm_bps` (the existing `slot_requirement`, code `crates/engine/src/margin.rs:261-281`, on one slot).
- Every comparison of an equity with a requirement is made in **one unit**: `10,000 * (equity - fee) >= requirement_times_bps`, where `requirement_times_bps = worst_case_lots * mark * im_bps` (or `abs(base) * mark * mm_bps` for maintenance). `bucket_im` and `bucket_mm` above are in these times-bps units; an equity in atoms is never compared with them directly (an equity of 100 atoms is not compared with 1,000,000).
- An order on an isolated slot is accepted only if `10,000 * (bucket_equity(i) - reserved_fee) >= bucket_im(i)` counting the order as resting in full, exactly as the cross check of code `crates/engine/src/margin.rs:284-297` does for the whole seat. A fill that grows the position needs `10,000 * bucket_equity >= bucket_im` for a taker and the midpoint of `bucket_im` and `bucket_mm` for a maker (code `crates/engine/src/orders.rs:498-538`, with `equity` and the margins taken from the bucket); a fill that does not grow it follows the same not-riskier rule with bucket numbers; `bucket_equity < 0` after any fill fails the fill. **A live bucket's `cash` may be negative** (a fee charged to cash after earlier gains were not yet realized, code `crates/engine/src/margin.rs:185-194` realizes only at flat): only the equity decides, and a reducing or closing order on a non-flat slot is never refused for a negative `cash`.
- The cross portfolio is checked on cross positions only. An isolated fill never changes cross equity except through the transfer in and out (4.4).
- A dislocated market (RULES 9) holds back only the account that holds a position or an order on it: a cross order is refused (`OracleDislocated`) only if the cross account holds one there, and a bucket's order only for its own market. A bucket's leg never refuses a cross order, and a cross leg never refuses a bucket order. Each side of a fill is valued the same way, so a resting order fills or fails by its own account. No order on the dislocated market itself is accepted, so nothing resting on it fills, by a taker, a fired exit or a shared quote, and no liquidation runs there. Withdrawals are not split this way: a position on a dislocated market, in a bucket or in the cross account, holds the seat's collateral withdrawals under every hold until its feed recovers (`OracleIncident`, or `OracleDislocated` under the profit wait of file 08, 4), and an incident holds them as 4.6 item 1 and file 08, 3.2 say, buckets included.

### 4.4 How a bucket is funded

1. **Atomic open.** A first isolated order carries `isolated_fund` (atoms, at most the cross `collateral`). Before matching, `isolated_fund` moves from `collateral` into the bucket `cash` through one `debit_check` (5.1). With `isolated_fund = 0` and an empty bucket the order is refused with `IsolatedBucketShort`; nothing moves. A later order on a funded bucket may carry `isolated_fund = 0`.
2. **Top up.** `move_isolated_v4(market, amount > 0)`: same `debit_check`; allowed only for an isolated slot that has a position, an order, a record, or a negative balance; never creates a bucket.
3. **Move out.** `move_isolated_v4(market, amount < 0)`: `abs(amount) <= cash` (a negative bucket cannot be drawn on) and, when the slot has a position or an order, `10,000 * (bucket_equity - abs(amount)) >= bucket_im_eff` at the valuation mark, where `bucket_im_eff` uses `im_eff_bps` (4.6 item 4: the close guard is added while the market's session is closed or reopening) and the mark must be a valuation mark. The cash returns to `collateral` through `credit_signed`.
4. A bucket never exists without money and never keeps positive money without a position, an order or a record (M8): the call that leaves a slot flat with no order and no record returns `cash > 0` to `collateral` in the same call (the row "bucket released" of section 3).

### 4.5 Where realized PnL, fees and funding land, and residual debt

| Item | Cross position | Isolated position |
| --- | --- | --- |
| realized PnL at flat | `collateral` (code `crates/engine/src/margin.rs:187-191`, with the narrowing of 8.2) | bucket `cash` |
| taker fee | `collateral` (code `crates/engine/src/orders.rs:480`) | bucket `cash` |
| funding | settled into `quote` and then follows the row above | same, into the bucket at flat |
| liquidation penalty paid by the target | cross equity | bucket equity only |
| shortfall payment received | `collateral` | bucket `cash` |

Residual debt. A bucket whose realized loss exceeds its cash ends flat with `cash < 0`. **Debt means flat**: a bucket is in debt exactly when its slot's `base == 0` and `cash < 0`; a bucket with a live position and a negative `cash` is not in debt (4.3). Rules:

1. The negative `cash` **is** the debt. It is stored once, in the bucket, counted once in `seat_equity` and in I1.
2. A flat bucket with `cash < 0` is not empty (4.7): its slot cannot be released, retagged or re-moded, and the seat cannot be released. It does not touch cross collateral or any other bucket (M7). The debt counts against the bucket's equity, so an order that opens or grows exposure on it is refused `InsufficientMargin` unless the bucket, its debt included, meets initial margin after it, and a move out of it is refused `IsolatedBucketShort`; returning the market to cross margin is refused `IsolatedDebtOutstanding`. **A reducing order never exists on a flat slot, and no order on a non-flat slot is refused for a negative `cash`**.
3. It is paid by `cover_shortfall_v4` (section 10.6): insurance seat first (only from its free cash, 10.4), then fee seat, from **any** market's positive record (the record's market is named separately from the bucket's market, 10.6). What is paid moves into the bucket and that record falls by the same amount.
4. **The owner may repay it** through the repayment branch of `move_isolated_v4` (a positive amount into a bucket with `cash < 0` on a flat slot): the amount is capped at the debt (`min(amount, -cash)`, an excess needs a second ordinary transfer), takes `collateral` through checks 2 to 4 of `debit_check` (valuation marks, `collateral >= amount` before the debit, cross initial margin after it) and is **exempt from check 1** (the shortfall hold and the oracle-health hold) and from the gates, because the hold exists to protect the debt this transfer removes. The recorded shortfall is not touched by the repayment: the scan of 10.7 sees the lower owed total and releases the surplus record. A bucket that reaches `cash = 0` flat with no order and no record is released.
5. A fill never leaves a bucket with `bucket_equity < 0` (4.3). Residual debt arises only in a liquidation takeover (section 10.4), where the shortfall is recorded in the same call, or when a flat close realizes a loss larger than the bucket's cash (a close at a price the equity test already accepted).

Cross debts. `collateral` may be negative while `cross_equity >= 0` (an open cross winner backs it). That is not a debt in the shortfall sense and blocks nothing but a collateral withdrawal (`collateral >= amount` is required **before** the debit, 4.6 item 3). A cross seat is in **debt state** when `collateral < 0` and every cross position (inline and overflow) is flat, which is the sidecar byte `cross_open == 0` (file 01 3.3): flatness is read from the row and never walked. The transition is a liquidation takeover that closes the last cross position: it runs the shortfall payment of 10.4 in the same call, as today (code `crates/engine/src/liquidation.rs:186-218`), with "flat" meaning cross-flat. A voluntary fill cannot create a debt state because it needs `cross_equity >= 0` and at flat `cross_equity = collateral` (code `crates/engine/src/orders.rs:513-516`). The owner repays a cross debt by an ordinary deposit, which has no hold. A cross debt is covered even while the same seat holds positive cash in a bucket, idle or live, and that cash later returns to the seat: the accounts are as separate as two seats' would be.

### 4.6 The single debit check, and the closed-session guard

`debit_check(seat, amount)` is applied around the debit of every cash exit from the cross portfolio: `withdraw_v4`, `withdraw_by_key_v4`, `transfer_between_balances_v4` (collateral to spot), `move_isolated_v4` in (except the repayment branch of 4.5 item 4, which is exempt from item 1), and (vault part) a deposit request, a bond and an epoch reservation. Items 1 to 3 are evaluated **before** the debit on the stored values; item 4 on the values **after** it. In this order:

1. no perp row with a recorded `shortfall > 0` in any of the seven risk pages (`ShortfallOutstanding`), no perp row whose `oracle_health` is not healthy (`OracleIncident`) (code `crates/engine/src/seats.rs:549-556`), and **no insurance distress**: the insurance seat's `collateral >= 0` and its `cross_equity >= 0` at valuation marks (`InsuranceDistress`; a seat 1 position whose mark is unavailable counts as distress). Distress is read for collateral withdrawals and `collect_fees_v4` only; it needs the home page of seat 1 (read). It is resolved by the recapitalisation and unwind path of 10.5;
2. every market in which the seat holds a cross position has a `valuation_mark` (section 0 item 13) (code `crates/engine/src/margin.rs:305-322`, `StalePrice`);
3. `collateral >= amount` before the debit (`InsufficientCollateral`);
4. after the debit, `(collateral - amount + sum over cross positions of slot_value) * 10,000 >= sum over cross positions of worst_case_lots * mark * im_eff_bps`, where `im_eff_bps = im_bps` and, for a position whose market `effective_session` is closed or reopening, `im_eff_bps = im_bps + close_guard_bps` (`DebitCheckFailed`). The seat's open orders count in worst-case lots, as in code `crates/engine/src/margin.rs:202-219`. Isolated buckets are never part of it.

It reads Root4, the seven risk pages and the seat's home page (read-only), the home page of seat 1 for item 1, and the sidecar row. It writes nothing.

Vector (cross, one market): collateral 500, long 4 lots, entry 100 (`quote` -400), mark 100, `im_bps` 2,000, no orders, session open. `cross_equity = 500 + (400 - 400) = 500`; `IM = 4 * 100 * 2000 / 10000 = 80`. Item 3 before the debit: `500 >= 420`. Withdraw 420: collateral 80, `cross_equity 80 * 10,000 = 800,000 >= 4 * 100 * 2,000 = 800,000`: passes (testing item 3 after the debit would read `80 < 420` and wrongly refuse it). Withdraw 421: `79 * 10,000 = 790,000 < 800,000`: `DebitCheckFailed`. Same seat with the session closed and `close_guard_bps` 300: `im_eff = 2,300`; `4 * 100 * 2,300 = 920,000`; withdraw 408: `92 * 10,000 = 920,000` passes, 409 fails.

### 4.7 What "empty" means for money

`seat_is_empty` (3.7) must also hold: `collateral == 0`; `spot[token].available == 0 and locked == 0` for every token; every bucket `cash == 0`. Together with the position, order and record conditions of 3.7. A seat is therefore released only with nothing to strand, and a released seat's index carries no money to its next owner (M12). `release_empty_seats_v4` and `close_trader_v4` refuse otherwise; a depositor withdraws first.

### 4.8 Isolated vectors (atoms)

`im_bps` 2,000, `mm_bps` 500, taker fee 10 bps, cross collateral 1,000, mark 100.

1. Buy 5 lots at 100 isolated, `isolated_fund` 101: fund moves (collateral 899, cash 101). Fee `ceil(500 * 10 / 10000)` = 1 from the bucket: cash 100. Position base 5, quote -500. `bucket_equity = 100 + (500 - 500) = 100`; `bucket_im = 5 * 100 * 2000 = 1,000,000` in times-bps units; `100 * 10,000 = 1,000,000 >= 1,000,000`: accepted. With `isolated_fund` 100: cash 99 after the fee, `990,000 < 1,000,000`: refused `IsolatedBucketShort`, nothing moves (collateral stays 1,000).
2. Fund 119 instead (cash 118 after the fee; collateral 881). Mark 80: `bucket_equity = 118 + 5*80 - 500 = 18`; `bucket_mm = 5 * 80 * 500 = 200,000`; `18 * 10,000 = 180,000 < 200,000`: liquidatable. Mark 82: `118 + 410 - 500 = 28`, `280,000 >= 5 * 82 * 500 = 205,000`: not.
3. Debt: the same position (fund 119, cash 118), the mark gaps to 40. `bucket_equity = 118 + 200 - 500 = -182` (the bucket is below zero). Liquidation takes 5 lots at price 40 (penalty zero because equity is not positive): quote `-500 + 5 * 40 = -300`, flat, cash `118 - 300 = -182`. Insurance has 100 of cash free above its post-trade maintenance and the fee seat 30: they pay 130; `cash = -52`; the market records 52 uncovered, goes reduce-only, `debt_epoch` rises. Cross collateral stays 881 (= 1,000 - 119): untouched. Withdrawals stay held (`ShortfallOutstanding`). **The way out, either of two:** (a) the owner repays: `move_isolated_v4` amount 52 takes 52 from the cross collateral (881 to 829; item 4 of `debit_check` on the cross portfolio only) into the bucket (`cash = 0`, released); the scan of 10.7 then finds owed 0 against recorded 52 and `reconcile_apply_v4` clears the record, which lifts the hold; (b) insurance is topped up by 52 and `cover_shortfall_v4` pays 52, clearing the bucket and the record. Under the earlier rule (repayment refused because 52 is recorded) path (a) was impossible.
4. Live negative cash: cash 1, long 10 at 100 isolated, mark 150 after earlier gains, a permitted move out leaves it. Sell 5 at 150, fee 1 (10 bps of 750 rounds to 1): cash 0, quote `-1,000 + 750 = -250`, base 5. Sell 1 more at 150, fee 1: cash -1, quote -100, base 4, `bucket_equity = -1 + (4 * 150 - 100) = 499 > 0`. Neither fill fails, the slot is not flat, so there is no debt and no refusal: a further reducing sell is accepted. (The earlier text refused even a closing order here.)
5. Cross check never counts a bucket: collateral 0, one isolated bucket with cash 300 and no cross position, a cross debit of 1: item 4 reads `cross_equity = 0`, not 300; with a cross long the requirement is met only by cross equity.

### 4.9 As built

As built (`crates/engine/src/isolated.rs`, `programs/noirwire-orderbook/src/instructions/v4_margin.rs`, tests `crates/engine/tests/isolated.rs` with vectors 1 to 3 above), the mode is a setting of the seat, not a field of the order: `place_order_v4` carries no `margin_mode` and no `isolated_fund`, and `set_margin_mode_v4` exists. Where this list and 4.1 to 4.7 differ, this list holds.

1. `set_margin_mode_v4(expires_at, replacement, client_order_id, market u8, isolated bool)`, signed by an order key on its own seat, sets a perp market's mode. Refused with `MarginModeLocked` while the seat holds a position, open lots, a resting order or an exit on the market, or holds the market in the pool; isolated takes an inline slot, else `IsolatedNeedsInlineSlot`; back to cross the bucket's cash joins collateral, refused with `IsolatedDebtOutstanding` while it is below zero. The two exit places a slot in use holds (file 01) never lock the mode: back to cross they are given back with the slot. Setting the mode the market already has changes nothing. Isolated needs bit 4 with `core4` and an exchange that is not paused (`FeatureGateClosed`, `ExchangePaused`), and, when the seat holds no slot of the market so the call takes one, `new_claims` (bit 1) too, as an order that claims a slot does (`FeatureGateClosed`; engine `isolating_may_claim`); cross needs none of them. Result kind 30, `filled` 1 for isolated and 0 for cross.
2. The mode outlives the position: a flat isolated slot keeps its tag and mode 1, no cross order claims it, and the seat is not given back or closed (`SeatNotEmpty`) until the trader sets cross. This replaces 4.2 item 2.
3. A bucket is funded by `move_isolated_v4` before the first order, so a flat isolated slot may hold cash with no position and no order until the trader orders, moves it out or sets cross; this replaces 4.4 items 1 and 2 and relaxes M8 for that one state. The call that leaves a slot flat with no order (a fill or a cancel) still returns `cash > 0` to collateral (4.4 item 4); a funded slot that was already idle keeps its cash. So an order that closes a position through one maker and would open the other way through the next stops at the close, and a limit order whose fills emptied the bucket never rests its remainder on it: the remainder is cancelled with status 7 (`RemainderCancelledFillCheck`).
4. `move_isolated_v4(expires_at, replacement, client_order_id, market u8, amount i64)`, signed by an order key on its own seat; accounts order key (s), view (w), exchange, root4, ledger (w), the risk pages of every perp market by rising page number, then the sidecar (w) and the pool pages the seat's slots live on. In (`amount > 0`): bit 4 with `core4` and an exchange that is not paused (else `IsolatedInflowClosed`), collateral that holds it (`InsufficientCollateral`), cross initial margin after it on fresh marks (`InsufficientMargin`, `StalePrice`), and the holds of 4.6 item 1 on shortfall and price health (`ShortfallOutstanding`, `OracleIncident`). A repayment, an amount that leaves the bucket at zero or below, needs neither the gates nor the holds; an amount beyond the debt is an ordinary move in, not capped at `-cash`. Out (`amount < 0`): no gate, no pause and none of the holds of 4.6 item 1, since the money only reaches collateral, where a withdrawal is still held; at most the cash (`IsolatedBucketShort`) and, while the slot holds a position, open lots or an order, the bucket's initial margin at a usable mark after it (`IsolatedBucketShort`, `StalePrice`, `OracleDislocated`). Only the bucket's market is read for a move out and only the cross markets for a move in, each settling its own funding first, so a cross market that cannot be priced never holds money in a bucket. No session is read in either direction: the close guard of 4.6 item 4 is not applied, and file 05 7.6 defers to this item. Result kind 31, `filled` the bucket's cash after the move as the bits of an i64.
5. A market not held in isolated margin is `NotIsolated`. The reserved seats are refused; a vault or escrow seat cannot reach either call, which needs a view its owner opened.
6. Fills: realized PnL and the taker fee of an isolated slot go to the bucket (4.5). The initial margin of an order, the per-fill checks and the reduce-only valuation on an isolated slot read the bucket alone; every cross check skips isolated slots. A liquidation is judged on the account that carries the market, the bucket for an isolated slot and the cross account otherwise, and settles the funding of that account's markets only, so a market of the other account that cannot be priced never shields it. A liquidation of an isolated slot has its penalty bounded by the bucket's equity; a bucket below zero after it is paid by the insurance seat and then the fee seat into the bucket, and the rest is recorded on the market (10.4); collateral never pays. A liquidator whose slot of the market is isolated gets the status `LiquidatorSlotsFull` (10.3). Funding of an isolated position is settled into its own `quote` and so reaches the bucket at the close, or is judged against the bucket in a liquidation.
7. Debt: the cross "debt state" of 4.5 and 10.7 reads cross slots only, and the reconcile sweep and the custody meter's scan add every flat isolated bucket below zero to what flat seats owe. `cover_shortfall_v4` and its range form pay a bucket's debt as well as a cross-flat seat's negative collateral (10.6): the insurance seat then the fee seat pay into the bucket, capped at the debt and at the named market's record, whichever market recorded it, and the record falls by the same amount. The bucket form needs the sidecar and the pool pages; without them a seat with an isolated slot is passed over and pays nothing, as a seat with a pool position is.
8. Storage: bucket `cash` (offset 0) and `mode` (offset 17) of the sidecar row (file 01 3.3), and Seat byte 123, `Seat::isolated`, bit `k` set when inline slot `k` is isolated; every load checks the two agree (`ChainIncomplete`). A seat with an isolated slot is refused with `ChainIncomplete` by any call that does not name the sidecar.
9. Errors 235 `MarginModeLocked`, 236 `IsolatedNeedsInlineSlot`, 237 `IsolatedBucketShort`, 238 `IsolatedDebtOutstanding`, 239 `NotIsolated`, 240 `IsolatedInflowClosed`, 241 `SharedBudgetIsolated` (file 06 12.3).
10. Bit 4 on orders: `place_order_v4` refuses with `FeatureGateClosed` an order that is not reduce-only on a market the seat holds in isolated margin while bit 4 or `core4` is clear (engine `order_needs_isolated_margin`), so with the switch off a funded bucket can only be reduced, closed, liquidated, emptied and returned to cross. A fired exit is always reduce-only and there are no stop entries on the next layout, so the fire path needs no gate. A shared-budget order on a market the seat holds in isolated margin is refused with `SharedBudgetIsolated` at placement: a shared budget is cross money.
11. Exit places: an isolated slot comes into use, and takes the two exit places of file 01, exactly as a cross slot does, through the order that claims it or the first order on a funded idle bucket; its bucket's cash keeps the slot in use, and the places with it, until the cash goes back to collateral. Setting the mode takes no place.
12. The trader's view shows the bucket. The sidecar that keeps it is sealed, so every call that writes the trader's snapshot with the pool named (`snapshot_seat` with the store) lays a `BucketCashBlock` at byte 48 of the snapshot's reserve, after the pool position block, when the seat holds the snapshot's market in isolated margin: tag 3 (`BUCKET_CASH_TAG`), the market id, 6 bytes of padding, then the bucket's `cash` i64; zero bytes otherwise (`crates/engine/src/snapshot.rs`, `snapshot_seat`). The view is the trader's own, so this tells nobody else anything. Reader: `viewBucketCash`, `sdk/src/v4/accounts.ts`. Tests: `a_view_shows_the_cash_of_its_market_s_bucket_and_nothing_for_a_cross_market` (`crates/engine/tests/isolated.rs`) and the margin story, which reads the view after an isolated fill.

---

## 5. Per-fill validation, journal, staging, and the valuation cache

### 5.1 The order of work of one fill (what `try_fill` does, extended)

For each proposed fill of `size` lots against a maker order `m` (code `crates/engine/src/orders.rs:586-704`), on **copies**:

1. If `m` is `SHARED_BUDGET`, compute `n = shared_clip(...)` (6.3). `n = 0` is a maker verdict (the order is released, no fill, matching continues). Otherwise `size := min(size, n)`; the order is cancelled for its remainder after this fill.
2. Compute the taker fee on the (possibly clipped) size and `split_fee` (the source, cross `collateral` or bucket `cash`, is chosen by the taker's slot mode).
3. Maker copy: settle funding of the order's market slot only, apply the trade, decrement the maker's open lots (not for a shared order), write the realized quote to the destination of its mode, run the maker check (4.3 or the cross check).
4. Taker copy: apply the trade, charge the fee to cross `collateral` or the bucket, run the taker check, check `abs(quote) <= QUOTE_LIMIT` when the fill grows the position (8.1, H5).
5. Open interest and caps (code `crates/engine/src/orders.rs:546-566`).
6. Fee seat and insurance seat credit capacity (a credit above `BALANCE_CAP` is a taker verdict). **One staged balance per seat**: when the maker, the taker, the fee seat and the insurance seat are staged, a seat that appears in two roles (seat 1 as taker of a `backstop_reduce_v4` order and as the insurance share recipient) holds ONE staged balance to which every role applies, and the self-share is netted **before** validation. The old per-role copies (code `crates/engine/src/orders.rs:613-652` stores the insurance balance from its own original and then overwrites it with the taker's) lose the share: with 100 cash, zero realized PnL, fee 10 and insurance share 2, they write 90 where the netted result is `100 - 10 + 2 = 92`, and the fee seat gets +8; the 2 destroyed would break I1. Seat 0 and seat 1 are never a liquidation target, never a liquidator and never a maker in a call where they are the taker (`NotLiquidatable`, status), including inside a single call or a range. A test runs every alias (taker = insurance, maker = fee seat, target = fallback) with a rollback.
7. Only if all pass: commit. A failure is a verdict (`MakerFails` or `TakerFails`), never an error, and writes nothing.

A refused fill leaves no trace in any area of 5.2. A zero-fill stop therefore leaves the call exactly as before matching.

### 5.2 What is journaled and what is staged (money fields)

| Money field | Where | Journaled | Staged | Written |
| --- | --- | --- | --- | --- |
| `collateral`, `spot`, inline `perp[]` (base, quote, checkpoint, open lots), generations | ledger seat | yes (the entry holds the whole `Seat`) | no | per fill; restored byte for byte on whole-call refusal |
| bucket `cash` (4 per seat) | sidecar row | **yes**: each journal entry also holds the seat's four bucket `cash` values | no | per fill; restored with the seat |
| fee seat and insurance seat | ledger seats | yes | no | per fill |
| `PerpSlot` of an overflow position **in the order's market** | pool body | no | yes: one staged copy per touched (seat, position) | after the last refusable step of the call |
| extension accumulators of the market (house net lots, funding integral and touch time, file 05 5.4), the seat's `cross_open`, the heap's `records` | extension, sidecar, heap | no | yes: in the plan object, with the staged bodies | once, with the last refusable step; a refused call writes none of them |
| overflow positions of **other** markets | pool body | not written | not written | valuations read them; funding is not settled on them (5.3) |
| open interest, book counters, stats, tape | market, book, stats | no | in the plan object (code `crates/engine/src/orders.rs:270-276`) | after the journal concludes |
| custody meter | meter | not touched by a fill | n/a | only by deposits, withdrawals, fees, insurance funding |

A journal entry becomes `Seat` (304) + `index u32` (4) + `pad u32` (4) + `bucket_cash [i64; 4]` (32) = **344 bytes** (derived; code `crates/engine/src/journal.rs:11-19` has 312). With 36 entries the journal grows from 11,232 to 12,384 bytes (derived 36 * 344), and the cache of 5.5 is 2,016 bytes. The scratch total of a 32-maker placement, with the staged bodies of file 01 14.1, is 22,432 bytes; it is stated once, with its arithmetic, in file 01 14.4. **Bucket `cash` has exactly one writer, this journal**: the staging of file 01 never carries a cash value, so a staged bucket cannot restore an older cash over a fee-adjusted one (a staged 24-byte bucket holding 101 written after the fee-adjusted 100 would have done exactly that).

**Whole-call refusal** (a status, not an error): restore every journaled seat and bucket, discard the staged bodies. **A hard error** (any `Err`, compute exhaustion included): the transaction reverts and no receipt is issued. The engine has no fill-or-kill order type (code `crates/engine/src/orders.rs:39-44`), so whole-call refusal after fills was made arises only from a hard error or from a refusal found after matching that the plan did not foresee; the journal restore (code `crates/engine/src/journal.rs:69-104`) is that path.

### 5.3 No side-effect settlement

Equity is invariant under funding settlement (2.2), margin does not depend on `quote`, and `collateral` is not changed by settlement. Therefore **no instruction settles a position it is not changing**: a fill or a takeover settles the funding of the one position whose `base` it changes, before changing it. Valuations read `base * (F - checkpoint)` unsettled. This removes the settlement of every other market that the existing code performs as a side effect (code `crates/engine/src/orders.rs:716`, `crates/engine/src/liquidation.rs:298,392`, `crates/engine/src/seats.rs:564`) and with it any write to an overflow body of a market the call is not about. Inline slots of other markets are not rewritten either, so a call's seat diff is smaller.

### 5.4 Per-fire and liquidation checkpoints

Each fire of `fire_triggers_v4` and each takeover of `liquidate_range_v4` is a step with its own journal checkpoint (the seats it touched, with their bucket cash). A step that ends in a status restores only itself, and so does a takeover of a range that fails inside the engine before it commits: that seat is passed over with nothing recorded and the range goes on (`attempt_liquidation`, `crates/engine/src/liquidation.rs`). A hard error, a commit that fails among them, restores the whole transaction.

### 5.5 Valuation cache (8.3 replaced)

For each distinct seat touched in a call, at first touch, the engine computes once, for every cross position outside the order's market, in i128: `equity_other = sum of slot_value`, `im_other = sum of worst_case_lots * mark * im_eff_bps` (the guard of 4.6 item 4 is part of the cached requirement: a position in a closed or reopening market adds `close_guard_bps`), `mm_other = sum of abs(base) * mark * mm_bps`, and a flag `holds_unusable`. It charges one visit per position to `max_visits` (1,024 per transaction). A fill then evaluates only the order's market and adds the cached remainder; the cache is invalidated only for the market that changes. Cash (`collateral`) and the order-market slot are always read from the seat, so a fill never reads a stale cash value. Entry: `seat u32`, `flags u32`, then three 16-byte little-endian i128 = **56 bytes** (derived 4 + 4 + 48). 36 entries: 2,016 bytes (derived).

The cache holds cross positions only. An isolated slot is not in `equity_other`; its numbers are read from the seat slot and the bucket at each fill that touches it.

Bounds (derived): a seat has at most 56 positions and the first touch skips the order's own market, so a first touch is at most 55 visits; the taker and 17 full makers (18 seats, 18 * 55 = 990) fit 1,024 visits and the taker and 18 makers (19 * 55 = 1,045) do not. The cover instructions no longer walk positions (they read `cross_open`, 10.6). The first-touch cost per visit and the cost per fill are not measured (open point 1).

---

## 6. The shared-budget maker

### 6.1 Rules

A seat with a `MakerBudget` may place shared-budget orders. A shared order is a quote that locks nothing and is margined at the moment it fills.

**As built** (`crates/engine/src/shared_fill.rs`, `programs/noirwire-orderbook/src/instructions/v4_shared.rs`, tests `crates/engine/tests/shared_orders.rs`), where it differs from 6.1 to 6.2 and 6.5: the gate is bit 7 `shared_budget` (file 06 3.2), needing 0 and 1. The admin's mark is the budget itself: only the admin creates one (`enable_shared_budget_v4(seat, show_cap)`, an open seat that is not a vault seat, `show_cap > 0`), bound to the owner the seat has then, and the seat becomes the one house seat the root record keeps for the funding clocks (`Root4.house_seat` and `house_owner`, file 05 6.9: `HouseSeatBusy` while another open seat is the house seat, `HouseSeatNotFlat` for a seat holding a position no clock counted); there is no house registry account, no `set_house_v4`, no `Root4.shared_show_cap` and no sidecar flag, and the registry of section 9 is not built. A shared order is its own instruction, `place_shared_order_v4`, with the accounts of `place_order_v4` up to `stats4`, then the budget, then the market's extension (writable for a market with one; its funding clock settles before any risk is written, file 05 6.9), and the budget must be at the trader's seat and bound to its owner (`WrongDerivation`, `SharedOrderInvalid`); `place_order_v4` carries no `order_flags`. A shared order is post-only, not reduce-only, on a perp market and at most `show_cap` in notional (`SharedOrderInvalid` 263, `NotPerpMarket`); the exchange must not be paused, the market's session must be open (`SessionClosed`), and an order that would claim a position slot needs gate bit 1 as `place_order_v4` does. It is refused on a market the seat holds in isolated margin (`SharedBudgetIsolated` 241); a vault seat never has a budget, since `enable_shared_budget_v4` refuses it (`VaultSeat`). The placement check of item 5 is, as built, stronger than `seat_equity >= 0`: a usable mark on the market (`StalePrice`) and a fill of the market's `min_size` at the order's price that the strict check of 6.3 passes now (`InsufficientMargin`), so a seat that could fill nothing cannot rest an order that only spends the steps of the takers that reach it. A seat that withdraws after placing still leaves orders that clip to zero; each costs a taker one step when it is reached and removed. There is no `shared_count` and no `max_orders`: the shared orders of a seat are bounded by each market's `max_open_orders`, which counts them in `slot_orders`, and by `show_cap`, and a fill never reads the budget, so closing it while shared orders rest is harmless: they keep resting and filling, each fill margined, until they fill, are cancelled or clip to zero (`close_budget_v4`: the admin always, anyone once the seat is not open or no longer held by the bound owner). A seat's market slot stays not empty while a shared order rests there (`slot_orders`), so a seat with live shared orders is not released. The fill clip is 6.3 exactly, the maker check of each shared fill is initial margin on the whole seat with no midpoint and no not-riskier escape (`FillRole::SharedMaker`), and the remainder of a clipped order is cancelled. A fill is margined only at marks that may act: the clip is 0 unless the traded market's mark is usable (healthy and no older than its `max_price_age`) and every market the maker holds a position on has a fresh mark, so a stale mark never margins a shared fill (`a_shared_fill_takes_nothing_while_another_market_the_maker_holds_is_stale`, `a_shared_fill_takes_nothing_at_a_stale_mark_of_its_own_market`). Property test: over random quotes, takes and mark moves on four markets, the house seat meets initial margin after every fill and its open lots stay zero (`every_shared_fill_leaves_the_house_fully_margined`). A shared quote that does not rest (a full side, one that would match a user's or the house's own order, a price outside the band, a fill the house cannot margin, a step limit above the largest) moves no position, keeps the house count equal to the seat's position, and changes nothing but, on a full side, the one order sequence a call that reaches matching takes (`a_shared_quote_that_does_not_rest_moves_no_position_and_takes_a_sequence_only_on_a_full_side`, file 07 O17).

1. Post-only, cross margin only, notional `price * lots` at most `show_cap`, at most `max_orders` live at once (`sidecar.shared_count`), at most 32 resting orders per market including shared ones, and `max_orders <= SHARED_MAX_ORDERS` = 56. Gate `shared_budget` (bit 7) for placement; a clear gate never stops a cancel or a fill. A shared order on an isolated slot, on a vault seat, or that is not post-only is refused (`SharedBudgetIsolated`); a house seat may place one (6.5).
2. **A shared order is not counted in the seat's `open_bid_lots` or `open_ask_lots`.** The order's `SHARED_BUDGET` flag is the discriminator. Placement does not increment them; a fill, cancel, expiry, eviction, self-cross, liquidation release and clip cancel do not decrement them (section 0 item 9). Consequence: an unfilled shared order consumes no margin for any other order and no equity for any withdrawal, because worst-case lots (code `crates/engine/src/margin.rs:202-219`) never see it. `slot_orders` still counts it (the 32-order limit), and `sidecar.shared_count` counts it.
3. `shared_count` rises by one at placement and falls by one at every end of such an order. The ends are not one function today: a cancel, an expiry, an eviction, a self-match and a liquidation release go through `release_order` (code `crates/engine/src/book.rs:151-193`), while a full fill closes the slot directly (code `crates/engine/src/orders.rs:443-469`) after its lots are already subtracted. The one place that decrements `shared_count` (and sets `parent_done`, file 01 6.6) is the **terminal hook** `on_order_terminal`, which every path calls exactly once after its own lot accounting; a full fill of a shared order therefore never leaks the count, and calling `release_order` after a fill (which would subtract the remaining lots twice) is forbidden. Test: after every call `shared_count` equals the number of `SHARED_BUDGET` orders of the seat in all books, and for every slot `open_bid_lots` equals the sum of `remaining` of its non-shared bids (and likewise asks).
4. Cancel and fills never read the budget account. The budget is read only at placement.
5. A shared order has no margin check at placement beyond `seat_equity >= 0` (not negative) and a usable mark on the market; every fill is checked (6.3).

### 6.2 `MakerBudget` (3.15 replaced)

Seed `["budget", seat u32 LE]`, tag `nwbudget`. Read: owner. Created by `enable_shared_budget_v4` (owner signs), rent paid by the sponsor, refunded at close. Length 128, schema 1, header as 3.0 with `aux` 0. Rent `(128 + 60) * 32` = 6,016 lamports (derived).

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 16 | 4 | u32 | seat |
| 20 | 4 | u32 | incarnation |
| 24 | 8 | u64 | show_cap: largest notional of one shared order; at most `Root4.shared_show_cap` (default 600,000,000, 600 USDC) |
| 32 | 2 | u16 | max_orders: at most 56 |
| 34 | 94 | | reserved, 0 |

**As built** (`SharedBudgetData`, `programs/noirwire-orderbook/src/instructions/v4_shared.rs`): length **64**, created by the admin through `enable_shared_budget_v4(seat, show_cap)` and paid by the exchange, with `seat` u32 at 16, a reserved u32 at 20, `show_cap` u64 at 24 and `owner` (32 bytes, the seat's owner when the budget was given) at 32: 16 + 4 + 4 + 8 + 32 = 64. There is no incarnation, no `max_orders` and no sidecar flag; the budget binds to the owner, and a budget whose seat is no longer open or no longer held by that owner is an orphan anyone may close. The table below and the rest of this paragraph are the design it replaced.

Total (derived): 16 + 4 + 4 + 8 + 2 + 94 = 128. A budget is valid only while `(seat, incarnation)` equals the sidecar's. `close_budget_v4` may be called by the owner when `shared_count = 0` (it clears sidecar `flags` bit 2), and by anyone for an orphan: the seat is not open OR its incarnation differs from the budget's (refund to the sponsor). Clearing `flags` bit 2 happens only when both `(seat, incarnation)` equal the sidecar's, so an orphan close never clears a successor's flag. Only `shared_count > 0` makes a seat not empty (4.7, file 01 3.6): an empty budget holder is released like any seat and its budget becomes an orphan; a seat cannot be released while it has live shared orders.

### 6.3 The exact clip rule

At each fill of a shared maker order (before `try_fill`), with the maker seat's state copied and funding of the order's market settled:

Inputs (all i128): `sigma = +1` if the maker buys (the order is a bid), `-1` if it sells; `mark`; `im = im_eff_bps` of the market (4.6; the guard is added when the market is closed or reopening, but a closed market does not match exposure-increasing orders at all, so in practice `im = im_bps`; as built `im` is the market's `im_bps` and no close guard is added); `p` the order price; `s` the order's remaining lots; `E0 = cross_equity` with funding settled; `b` the maker's `base` in this market; `Lb`, `La` its **locked** open bid and ask lots in this market (shared orders excluded, 6.1 item 2); `R` the initial requirement times bps of every **other** cross position (from the cache, 5.5).

Per lot cost to the maker: `d = sigma * (p - mark)` (a bid above the mark costs, a bid below gains). After a fill of `n` lots: `E(n) = E0 - n * d`, `b' = b + sigma * n`, and the worst-case lots of this market are `W(n) = max(0, b' + Lb, La - b')`.

The fill is acceptable when the maker meets **initial** margin with no escape: `10,000 * E(n) >= R + mark * im * W(n)`. (Shared orders use the strict initial rule, not the midpoint and not the not-riskier escape of code `crates/engine/src/orders.rs:520-538`: a quote with no lock must leave the seat fully margined every time it fills.)

Because `W` is the maximum of three affine functions of `n` and the left side is affine, the condition is the conjunction of three affine inequalities. Let `G = 10,000 * E0 - R` and `K = mark * im`:

| Constraint | `alpha` | `beta` | Meaning |
| --- | --- | --- | --- |
| c0 | `G` | `10,000 * d` | the term `0` of `W` |
| c1 | `G - K * (b + Lb)` | `10,000 * d + K * sigma` | the term `b' + Lb` |
| c2 | `G - K * (La - b)` | `10,000 * d - K * sigma` | the term `La - b'` |

Each constraint is `alpha - beta * n >= 0` for integer `n >= 0`. `max_fill_interval(alpha, beta)` returns `(lo, hi)`, an inclusive interval or empty:

- `beta = 0`: all `n` if `alpha >= 0`, else empty.
- `beta > 0`: `hi = floor(alpha / beta)`, `lo = 0`; empty when `alpha < 0`.
- `beta < 0`: `lo = max(0, ceil(-alpha / (-beta)))`, `hi = infinity`.

Division rounds toward negative infinity for floor and toward positive infinity for ceil on possibly negative numerators (`div_euclid` forms). The feasible set of `n` is the intersection of the three intervals, `[lo, hi]`, which is **an interval but not a prefix** (`lo` can exceed 1).

**Clip.** Intersect the interval `[lo, hi]` first with `[1, e]` where `e = min(s, t, x)`: `s` the maker's remaining lots, `t` the taker's remaining lots, `x` the executable size of the step (the size the matching loop proposes). Let `[lo', hi']` be the intersection. If it is empty the clip is **0**: the order is released with no fill (a maker verdict, no tape entry, `shared_count` falls; the quote can be placed again) and matching continues with the next maker. Otherwise the fill is exactly the **upper endpoint** `n* = hi'` (the taker is filled `n*`, not more), the strict initial check of this section is evaluated once more on the real fill, the size is propagated to the order counters, the fee, the tape and the protection staging, and **the remainder of the order is cancelled** after the fill. The position-cap, open-interest-cap and fee-capacity checks of 5.1 steps 3 to 6 then run on `n*`; a failure there is a **taker** verdict, as for any ordinary fill (code `crates/engine/src/orders.rs:624-643`), and the maker is not discarded for it. The clip never searches: it is O(1) integer arithmetic, with no 64-step evaluation. (Taking `min(hi, s)` first and the taker's size afterwards accepted a fill of 4 outside the feasible interval `[5, 15]` of vector 1.)

Why strictly initial margin is exact here: an ordinary maker passes if its fill shrinks the position without raising risk (the not-riskier branch). A shared maker has been given the freedom of no lock, and the price of that freedom is that every fill is judged on the whole seat with no escape. A seat already under initial margin (equity 100, short 10 at mark 100, `im` 20%: requirement 200) can only fill sizes that bring it back inside, and for a buy that is a window with both ends, not a threshold.

### 6.4 Clip vectors

`mark = 100`, `im = 2,000`, `R = 0`, `Lb = La = 0`, `K = 100 * 2,000 = 200,000`.

1. Equity 100, `b = -10`, maker buys at 100 (`d = 0`). `G = 1,000,000`. c0: `alpha = 1,000,000`, `beta = 0`: all `n`. c1: `alpha = 1,000,000 - 200,000 * (-10) = 3,000,000`, `beta = 200,000`: `hi = 15`. c2: `alpha = 1,000,000 - 200,000 * (0 + 10) = -1,000,000`, `beta = -200,000`: `lo = ceil(1,000,000 / 200,000) = 5`. Interval `[5, 15]`. Check: `n = 5`: base -5, `IM = 5 * 100 * 0.2 = 100`, `100 * 10,000 >= 1,000,000` yes; `n = 4`: base -6, `120 > 100` no; `n = 15`: base +5, 100 yes; `n = 16`: 120 no. Order `s = 40`: fill 15 and cancel the rest. `s = 12`: fill 12. `s = 5`: fill 5. `s = 4`: clip 0, order released.
2. Same, maker sells with `b = +10`: c1: `alpha = 1,000,000 - 200,000 * 10 = -1,000,000`, `beta = 10,000*0 + 200,000 * (-1) = -200,000`: `lo = 5`. c2: `alpha = 1,000,000 - 200,000 * (0 - 10) = 3,000,000`, `beta = 0 - 200,000 * (-1) = 200,000`: `hi = 15`. `[5, 15]`.
3. Price effect: maker buys at 101 (`d = 1`), equity 100, `b = -10`. c0: `alpha = 1,000,000`, `beta = 10,000`: `hi = 100`. c1: `alpha = 3,000,000`, `beta = 10,000 + 200,000 = 210,000`: `hi = 14`. c2: `alpha = -1,000,000`, `beta = 10,000 - 200,000 = -190,000`: `lo = ceil(1,000,000 / 190,000) = 6`. `[6, 14]`. Check `n = 14`: equity `100 - 14 = 86`, base +4, `IM = 80 <= 86` yes; `n = 15`: equity 85, base +5, `IM 100 > 85` no; `n = 6`: equity 94, base -4, `IM 80` yes; `n = 5`: equity 95, base -5, `IM 100 > 95` no.
4. Locked lots: `Lb = 3`, rest as vector 1. c1: `alpha = 1,000,000 - 200,000 * (-10 + 3) = 2,400,000`, `beta = 200,000`: `hi = 12`. c2 unchanged: `lo = 5`. `[5, 12]`. `n = 12`: base +2, `W = max(0, 2 + 3, -2) = 5`, `IM = 100 <= 100` yes; `n = 13`: base +3, `W = 6`, 120 no.
5. Other markets already under water: `G < 0` (for example `E0 = 100`, `R = 1,500,000`: `G = -500,000`): c0 with `beta = 0` is empty: clip 0 for every size. The order is released.
6. Taker sizes against vector 1 (interval `[5, 15]`, maker remaining 40): taker remaining 4: `e = 4`, intersection `[5, 4]` empty, clip 0, order released, **no fill of 4**; taker remaining 5: fill 5; taker remaining 12: fill 12; taker remaining 20: fill 15. The brute-force oracle of 14.4 runs these taker sizes.

### 6.5 House maker

The house maker (600 USDC in total for every market) is one cross seat flagged house in the registry (section 9) with one budget whose `show_cap` is the owner's choice and `max_orders` 56: 11 markets at launch use 11 shared orders at most per side set. The funding accumulator (3.5.1) treats house positions as the non-skew side; this part only requires that a house fill runs the accumulator first (section 0 item 14).

---

## 7. The custody meter

### 7.1 `CustodyMeter` (3.3 replaced)

Seed `["meter"]`, tag `nwmeter_`. Public read, program write. Length 88, schema 1, header as file 06 4.1. Rent `(88 + 60) * 32` = 4,736 lamports (derived). Rollup only.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 16 | 8 | u64 | booked: collateral atoms booked into the exchange (I1) |
| 24 | 8 | u64 | cap: an inflow is refused when `booked + amount > cap` |
| 32 | 8 | u64 | high_water: the largest `booked` ever |
| 40 | 8 | u64 | inflow_total: wrapping sum of every metered inflow since activation |
| 48 | 8 | u64 | outflow_total: wrapping sum of every metered outflow since activation |
| 56 | 8 | u64 | reserved, 0 (the unswept quantity lives in the inbox cursor, 03-deposits.md) |
| 64 | 8 | u64 | baseline: `booked` at activation, written once |
| 72 | 8 | u64 | sweep_surplus: atoms still to remove from the recorded shortfall by `reconcile_apply_v4` (10.7); 0 when no sweep is pending |
| 80 | 4 | u32 | sweep_epoch: `debt_epoch` when the scan that produced `sweep_surplus` ended |
| 84 | 1 | u8 | stage: 0 pilot, 1 widened, 2 open |
| 85 | 1 | u8 | sweep_next: 0 none, else the next risk page to apply encoded as the **physical page id plus one** (1..=7 for physical ids 0..=6) |
| 86 | 2 | | reserved, 0 |

Total (derived): 16 + 8 * 8 + 4 + 1 + 1 + 2 = 88 (offset 86 + 2). All u64 sit at multiples of 8 (16, 24, 32, 40, 48, 56, 64, 72); the u32 at 80.

### 7.2 The cap and the stages

1. `cap <= BOOKED_CEILING - RECAP_HEADROOM` (2^50 - 2^46, about 1.06 billion USDC at 6 decimals). There is no "no cap" value: the last stage sets `cap` to that maximum. The deposit-route test of the deposits part (`booked + amount > cap`) is `CustodyCapReached` (150, code `programs/noirwire-orderbook/src/errors.rs:248-249`). The headroom is the room a recapitalisation of the insurance seat needs (10.5); it is the only way `booked` may exceed `cap`.
2. `set_custody_cap_v4` refuses a cap below `booked` (`CustodyCapBelowBooked`) and above `BOOKED_CEILING`. It may raise `stage` by at most one per call and never lowers it. A cap increase requires `custody_token_balance + unswept >= booked` (I2 with surplus not negative), read from the custody token account.
3. The cap meters **every** inflow: `deposit_v4` (both pools), `inbox_credit_v4`, `fund_insurance_v4`, with one exception: while the insurance seat is in distress (`collateral < 0`), `fund_insurance_v4` may credit up to `-collateral` atoms even when `booked + amount > cap` (never past `BOOKED_CEILING`: the headroom guarantees it for any debt below `RECAP_HEADROOM`, and a larger debt is refused with `CustodyCapReached` for the part above the ceiling). The existing ceiling on the custody token balance (`BALANCE_CAP`, code `programs/noirwire-orderbook/src/custody.rs:39`) stays as a second, fixed check.
4. A cap never removes money. It only refuses an inflow; withdrawals are not capped.
5. `high_water = max(high_water, booked)` after every inflow.

As built (`instructions/v4_reconcile.rs`, engine `crates/engine/src/meter.rs`): `set_custody_cap_v4(cap u64, stage u8)` lists admin (s), exchange, root4, meter (w), custody (the collateral token's, checked against the exchange's record), cursor; behind no gate bit, so the cap can always be lowered. In this order it refuses a cap above `MAX_CUSTODY_CAP` (`BOOKED_CEILING - RECAP_HEADROOM`) or a stage below the meter's or more than one above it or above 2 (`CustodyCapInvalid`, 301), a cap below `booked` (`CustodyCapBelowBooked`, 300), and a cap above the current one while `custody_token_balance + cursor.unswept < booked` (`CustodyShort`, 302). Lowering the cap, or keeping it, needs no coverage.

### 7.3 Meter writes

Every instruction that changes `booked` writes, in this order, after all its other checks and before it returns: `booked`, `inflow_total` or `outflow_total` (`wrapping_add`), `high_water`. `booked` is never written without the matching flow counter, and no other instruction writes the meter except `set_custody_cap_v4` (cap, stage), `reconcile_scan_v4` (10.7: sweep fields) and `reconcile_apply_v4` (sweep fields).

As built, every flow of the collateral token into or out of custody on the next layout books the meter in the same instruction, after its transfer: inflows `deposit_v4`, `inbox_credit_v4` (held to the cap, `CustodyCapReached`) and `fund_insurance_v4` (held to the cap but for what the insurance seat owed before it, never past `BOOKED_CEILING`, 7.2 rule 3); outflows `withdraw_v4`, `withdraw_by_key_v4` and `collect_fees_v4`, where an outflow above `booked` is `InvariantBroken` and rolls the instruction back. A spot token is not metered. No other next-layout instruction moves custody tokens (a source test of `programs/noirwire-orderbook/src/inbox_tests.rs` checks it), so `booked` equals the custody the ledger implies after any sequence of them (`crates/engine/tests/custody_meter.rs`).

### 7.4 Money already inside the rollup

At activation the migration writes `booked = baseline = S`, where `S` is I1' computed over the retained NWX3 state at the cutoff, `inflow_total = outflow_total = 0`, `cap` at the pilot value, which is at least `booked` (`begin` bounds the pilot cap above by `BOOKED_CEILING`, 2^50; the lower bound `baseline_booked <= pilot_cap` can only be known after the count and is checked at its end, `MigrationMeter`, file 06 5.2), `stage = 0`. The migration verification also requires `custody_token_balance >= booked` (unswept is zero at activation), else it does not activate. Money already inside is thereby counted in `booked`, capped from the first instruction, and independent of the flow counters from then on: I1 is checked against the seats, I2 against the token account, I3 against the baseline.

### 7.5 What the meter cannot know

I1 cannot be checked on chain without a full scan of the ledger and every pool page; it is an invariant that tests and off-chain auditors compute from stored state (the tests of section 14 assert it after every instruction). I2 is checked on chain at every instruction that has the custody account in its list: `withdraw_v4`, `withdraw_by_key_v4`, `collect_fees_v4` refuse with `CustodyShort` when `custody_token_balance + unswept < booked` before the debit, and `set_custody_cap_v4` as in 7.2. As built all four check it (`coverage` and `book_outflow`, `programs/noirwire-orderbook/src/instructions/v4_reconcile.rs`; engine `Meter::book_covered_outflow`): each outflow reads custody's balance and the cursor's `unswept` before it pays, and books the outflow against that figure after, so a refusal changes nothing; only the collateral token is read and booked, and another token's withdrawal reads no cursor. The three outflows name the deposit cursor read-only right after the meter, before the risk pages (W unchanged, keys one more than before). Tested: `an_outflow_is_refused_while_custody_and_the_unswept_credit_hold_less_than_is_booked` (engine), `an_outflow_of_collateral_is_refused_while_custody_and_the_unswept_credit_cover_less_than_is_booked` and `every_outflow_reads_what_covers_the_meter_before_it_pays_and_books_against_it` (program); on the local network every withdrawal and fee collection of the stories passes the check, since nothing there leaves custody unmetered.

---

## 8. Stored integer headroom

### 8.1 Hard limits

| Limit | Value | Enforced at |
| --- | --- | --- |
| H1 booked | `booked <= BOOKED_CEILING` = 2^50 | the cap check of 7.2, so no inflow raises it past the cap |
| H2 market size | `open_interest_cap <= OI_CAP_CEILING` = 2^17 lots and `position_cap <= open_interest_cap` | `MarketParams::check` (code `crates/engine/src/state.rs:683-684` has 2^24 today), `create_market_v4`, `update_market_v4`, migration verification |
| H3 price | `mark <= MAX_PRICE` = 2^35; a fill price is within the outer band of 50% of the mark (code `crates/engine/src/state.rs:70`), so `price < 2^36` | feed validation (code `crates/engine/src/price.rs:21-25`), band check |
| H4 cash fields | every credit to `collateral`, bucket `cash`, spot goes through `credit_signed` or `credit_token`, so a field stays within +/- `BALANCE_CAP` = 2^62 | code `crates/engine/src/math.rs:92-107` |
| H5 quote | a fill that **grows** a position and leaves `abs(quote) > QUOTE_LIMIT` = 2^61 is a verdict (maker or taker fails); reductions, takeovers and funding settlements are never refused for it | `passes_fill_check` |
| H6 funding | `funding_cap_bps <= 100` per 8 hours (code `programs/noirwire-orderbook/src/state.rs:66`) | unchanged |
| H7 funding index | `abs(funding_index) <= INDEX_LIMIT` = 2^40 for every market: `update_funding_v4` refuses (`IndexLimitReached`) a step that would leave `[-2^40, 2^40]`, the migration refuses an index or a checkpoint outside it, and the market then stops growing through the stale-funding rule of file 05 7.4 until the operator rolls it over (a new market id, positions closed or migrated) | `update_funding_v4`, migration verification |

Consequences (derived):

- `NOTIONAL_CEILING = 2^17 * 2^35 = 2^52` per market. `|base| <= 2^17` because a seat's position is at most the side's open interest and open interest never exceeded its cap (a liquidation takeover does not raise open interest, code `crates/engine/src/liquidation.rs:491-506`). `|base * mark| <= 2^52`. The sum over 56 positions is `< 2^58` (56 < 2^6).
- The earlier bound `MAX_OPEN_INTEREST_CAP * MAX_PRICE * SEAT_SLOTS = 2^61` (code `crates/engine/src/state.rs:87-89`) is for four slots and is replaced by `56 * 2^52 < 2^58`.
- **What is bounded, and what is not.** The earlier claim that total negative equity is below 2^60 used current open interest and one entry-to-mark loss to bound a lifetime sum: it is withdrawn. A position's price loss is at most `2^36 * 2^17 = 2^53`, but past flat losses of a seat, repeated takeovers, negative fees and the lifetime funding of an open position are not bounded by that. What replaces it is enforceable and local: (i) **funding** of one position is bounded by H7: `abs(F - checkpoint) <= 2 * 2^40`, so one position's unsettled funding is at most `2^17 * 2^41 = 2^58`; (ii) every stored field is bounded by its own narrowing check (8.2), and a narrowing that fails refuses only a call that grows a position, never a close, a takeover or a settlement beyond the horizon of H7; (iii) the recorded shortfall `uncovered_shortfall` is a **saturating** u64 memo, never a bound: a saturated record is `u64::MAX`, the scan applies nothing while any term saturates (10.7), and every withdrawal stays held (the safe direction). No proof in this part rests on a total negative equity bound.
- A seat's accounting equity satisfies `E = book_value - spot` and the sum of `book_value` over all seats is `booked` (I1, spot included). The bounds used below are on each stored field (8.2), not on `E`.

### 8.2 Bounds of each stored field

| Field | Stored type | Bound | Argument |
| --- | --- | --- | --- |
| `collateral`, bucket `cash` | i64 | `<= 2^62` in magnitude | H4; a close-to-flat conversion `collateral + quote` goes through `credit_signed` like every other credit (code `crates/engine/src/margin.rs`, `apply_trade`), so it holds the cap too: a fill that would book a close past it fails that side's fill check (a maker's order is released, a taker's remainder cancelled), a target's takeover that would is `NotLiquidatable`, and a liquidator's fails the call (RULES 0 and 12). The sum itself never overflows: `|collateral| <= 2^62` and `|quote| <= 2^62` sum to less than `2^63` |
| `quote` | i64 | `<= 2^61 + 2^53` after a fill, `<= 2^62` after a funding settlement | H5; one fill adds at most `price * size < 2^36 * 2^17 = 2^53` |
| funding payment | i128 temp, narrowed into `quote` | `|base| * |F - checkpoint|` | per hourly step `F` moves by at most `ceil(mark * 100 / 10,000 / 8) + 1 <= 2^25.4` (file 05 6.1: one step is bounded by the ceiling, not the exact rate); with `|base| <= 2^17` the payment is below `2^42.4` per step of one position. With H7 `abs(F - checkpoint) <= 2^41` for the whole life of the market, so the payment of one position is at most `2^17 * 2^41 = 2^58` however long it stays open (at constant mark `2^35`, one side `2^17` lots and 100 bp per 8 hours the transfer alone would otherwise reach `2^60` in 204,800 hours and `2^63` in 1,638,400 hours; H7 stops the index at `2^40` first). `2^61 + 2^53 + 2^58 < 2^62`, so every settlement narrows `quote - payment` to i64 |
| `funding_index` (book, row) | i64 | `<= 2^40` by H7 | a step that would pass the limit is refused |
| `uncovered_shortfall` | u64 | saturating memo, no bound claimed | the existing saturating add (code `crates/engine/src/liquidation.rs:498`) may saturate at `u64::MAX`; saturation holds every withdrawal and blocks every scan application, never the other way |
| `booked`, `cap`, `high_water`, `baseline` | u64 | `<= 2^50` | H1 |
| `inflow_total`, `outflow_total` | u64 | wrapping, congruence exact | 8.3 |
| `open_bid_lots`, `open_ask_lots` | u64 | `<= 32 * 2^17` per market | 32 orders of at most `2^17` lots (the size field is validated against `position_cap <= OI_CAP_CEILING` at placement) |
| i128 margin and equity temporaries | i128 | `2^58 * 10,000 * 2^13.3 < 2^87` | never stored |

### 8.3 Why the flow counters wrap safely

`inflow_total` and `outflow_total` are written with `wrapping_add`. Their only use is the congruence `booked = baseline + inflow_total - outflow_total (mod 2^64)`. Since `0 <= booked <= 2^50 < 2^64`, the residue determines `booked` uniquely, so the test is exact however many times a counter has wrapped. No counter ever refuses an instruction.

### 8.4 What the proof does not rest on

It rests on H1 to H7 and on the per-field bounds of 8.2, not on any total-debt bound. If a deployment sets a larger `open_interest_cap` the check of H2 refuses it. A property test (14.3) drives adversarial wash trades at plus and minus the 50% band between two seats and asserts `abs(quote) <= 2^61 + 2^53` at every step and that no close, liquidation or funding settlement returns a narrowing error.

---

## 9. House registry (3.14)

Seed `["house"]`, tag `nwhouse_`. Read: public. Written by `set_house_v4` (admin). Length 280, schema 1, rollup only. Rent `(280 + 60) * 32` = 10,880 lamports (derived).

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 16 | 1 | u8 | count (1..=16; entry 0 is always the insurance seat) |
| 17 | 7 | | pad, 0 |
| 24 + 16 * i | 4 | u32 | seat |
| 28 + 16 * i | 4 | u32 | incarnation |
| 32 + 16 * i | 8 | i64 | since |

Total (derived): 24 + 16 * 16 = 280. Every i64 sits at `32 + 16 * i`, a multiple of 8.

Rules:

1. A seat is a house seat when it appears here **and** its sidecar `flags` bit 0 is set, with the registry `incarnation` equal to the sidecar's. The two must agree (M16). The registry and the flag are written in the same instruction.
2. Entry 0 is `(seat 1, incarnation of seat 1, creation time)`, written when the registry is created (`init_root4_v4`) and never removed. The insurance seat is therefore always house, and "backstop" is the seat index 1; there is no backstop flag.
3. A designation may be added or removed only while `seat_is_empty` holds apart from the house flag itself (no position inline or overflow, no order, no record, no money, no live shared order): `HouseSeatBusy` otherwise. A house seat other than seat 1 is not pinned and may resign after it flattens. It follows that `house_net_lots` carries nothing from a seat at the moment it joins or leaves.
4. A key reset does not touch an entry (it binds `(seat, incarnation)`, not `seat_epoch`).
5. House seats and the insurance seat are cross only; a house seat may hold a `MakerBudget` (6.5); a house seat is never a vault seat.
6. `set_house_v4` (admin) lists exchange, root4 and the registry; the seat's sidecar row (writable) and ledger row (read), and the seat's home page (read) for the emptiness check. 17th entry: `HouseRegistryFull`.

---

## 10. Liquidation, the insurance seat, and the socialised-loss scan

As built, file 08 changes this section in four places, each behind its own gate bit and none by default: with bit 11 the insurance seat pays a market's shortfalls only up to its group's room and a liquidation may act on a settling mark (08 3.1 and 6.2); with bit 12 a collateral withdrawal above the seat's principal waits after an incident (08 4); with bit 13 the house seat takes a bankrupt position at its bankruptcy price before any liquidator or the insurance seat (08 5); and with no bit, a closed market's frozen mark values a target's leg there in a liquidation on another market (08 6.1). The backstop of 10.3 to 10.5 is not built (08 5.3).

### 10.1 The insurance seat

Seat 1 is the backstop. Money rules:

- **Growth.** Its collateral rises by `floor(fee * fee_insurance_share_bps / 10,000)` of every taker fee (the fee seat gets the rest, so the two sum to the fee, code `crates/engine/src/orders.rs:314-325`), by `ceil(penalty * liq_insurance_share_bps / 10,000)` of a liquidation penalty when a liquidator takes over, rounded up so that a liquidation taken in one-lot calls still pays it, and by what a capped penalty leaves of the target's equity (RULES 8.3; code `crates/engine/src/liquidation.rs`, `to_insurance`), by the whole price discount of a backstop takeover (10.3: the insurance seat buys at the liquidation price, which is below the mark for a long target), by `move_fees_to_insurance` (internal), and by `fund_insurance_v4` (metered).
- **Spending.** It pays shortfalls first, then the fee seat pays (10.6), and it realizes losses on the positions it inherits. **Each atom is spent once**: an insurance payment is limited to the cash that is free above its own post-trade maintenance margin (10.4), so no payment can put the seat below maintenance after it qualified for a takeover at that maintenance.
- **Pinned slots.** For every created perp market seat 1 holds a position slot (inline for the first four markets, overflow on its home page for the rest) that is never released or retagged while the market exists. Count: 11 markets need 7 overflow slots (derived 11 - 4), 56 markets need 52. A market whose backstop slot cannot be claimed is not created (`BackstopUnavailable`). The four inline slots of seat 1 are tagged to the first four markets created after activation and stay tagged. The one slot the migration writes (the live market, file 06 7.3) is a pinned flat overflow position, because the migration writes no ledger byte; the counts above do not change (4 inline plus 7 overflow at 11 markets, 4 plus 52 at 56).
- **Fee seat and insurance seat are cross only, have no view, no keys and no budget.** `collect_fees_v4` refuses while insurance `collateral < 0` (`ShortfallOutstanding`).

Vector (growth): `fee_insurance_share_bps` 2,500; fees of 10, 11 and 3 atoms give insurance `2 + 2 + 0 = 4` and fee seat `8 + 9 + 3 = 20`; a penalty of 20 atoms with `liq_insurance_share_bps` 5,000 gives insurance `10`, and a penalty of 10 atoms with 999 gives it `1`, rounded up.

### 10.2 What a liquidation does, in order

A liquidation is signed: the liquidator is an owner or an order key of its own seat and states a price bound (`worst_price`). There is no unsigned liquidation. The steps, with their status:

1. `admit` as today (code `crates/engine/src/liquidation.rs:419-444`): a paused market, zero size, self, blocked liquidator are errors; the exchange's pause is not (a liquidation only lowers risk, so it runs while the exchange is paused and while `core4` is closed, M18); the market mark must be usable; otherwise status `StalePrice` and nothing changes. As built (`instructions/v4_liquidation.rs`), the liquidated market is valued from its own accounts (market, book and price feed, which the instruction lists) and every other perp market from its stored risk row (no refresh; anyone can `sync_price_v4` first); the liquidated market's row is rewritten from its accounts in the same instruction.
2. Target checks. A position in a closed or reopening market is never liquidated (the frozen mark is not an action price); a seat in another market whose other leg may not act is judged with that leg counted as file 05 7.5 says under "Liquidations, as built" (markets part 7.6). (code `crates/engine/src/liquidation.rs:288-340`): no position in this market: `NoPosition`; the target is never seat 0 or seat 1 (`NotLiquidatable`, in a single call and in a range); for a **cross** target, a live mark in this market, then counted cross equity below cross maintenance. Every other cross leg is counted as file 05 7.5 says under "Liquidations, as built": at its value where its market's mark may act; otherwise its loss in full and its profit as zero, at the edge of its group's planned gap that hurts it (never less than `MIN_GAP_BPS`), or at the settlement price once its market is wound down, with its maintenance at its stored mark. So no leg makes a seat harder to liquidate and **the unconditional liquidation guarantee holds for every cross seat**; such a leg is never taken over itself. Its withdrawals stay held as 4.6 item 2 says; for an **isolated** target (the slot is isolated), a usable mark on **this** market only, then `bucket_equity` below `bucket_mm`; else `NotLiquidatable`. Size is the smallest of the request, the position and the size that restores margin plus buffer (code `crates/engine/src/liquidation.rs:229-262`), computed from the cross numbers or the bucket numbers; the whole position if less than `min_size` would remain. The penalty per lot is capped by the **payer's** equity (cross counted equity, or bucket equity) shared over its whole position on the market and rounded down, and what that rounding leaves of the equity goes from the payer to the insurance seat in the same takeover (RULES 8.3; code `crates/engine/src/liquidation.rs`, `penalty`). The price is `mark - penalty` for a long target, `mark + penalty` for a short one. If it is worse than `worst_price`: `WorstPriceExceeded`. **A price outside the liquidator's bound never routes to the backstop**: the signer refused the price, and the protocol does not take what a signed caller declined.
3. The target's orders in the market are released through the terminal hook (file 01 D5(c)), the target's list in the market is walked once (at most 66 nodes) to set `parent_done` on the members of the released orders and to release the dormant unbound ones (the market's heap record count is written, so the heap and the target's home page are writable), and the position is taken over at the liquidation price by exactly one destination (10.3). A liquidator with no slot of the market claims one: an ordinary pool slot while its home page has one free above the reserve, else one privileged from the reserve, which the reserve does not stop while the liquidator holds no other reserve slot (file 01 9.6).
4. Shortfall (10.4).

Every status other than `Liquidated` changes nothing, byte for byte, as today. Statuses are written where only the liquidator reads them.

### 10.3 The destination

Let `lots` be the size of step 2 and `price` the liquidation price.

**Destination 1, the liquidator.** It can take the position when all hold, tested in this order:

1. **The liquidator holds the market's slot in cross mode, or can claim one**: an inline slot tagged for the market with `mode` cross, or an overflow position of the market on its home page; failing both, a free inline slot, else a pool slot of its home page, claimed as an ordinary claim while the page has a free slot above its reserve and otherwise **privileged**, which may use the page's reserve (file 01 9.6). **An existing isolated tag of the market refuses the destination before any other slot is looked for** (a liquidator never takes into an isolated slot, and never opens a second record of the market in another free inline slot). A page that has reached its reserve never stops a liquidator's first reserve slot. **One seat holds at most one reserve slot at a time**: a liquidator that already holds a slot it took from the reserve (its header's `flags` bit 0, cleared when the slot is released, file 01 4), or has a privileged claim pending in the same call, is not a destination for a takeover that would need another. A page with no free slot at all, the kind limit, `MAX_POSITIONS` markets held, or that second reserve slot makes the liquidator not a destination (`LiquidatorSlotsFull`), and nothing changes.
2. The resulting position is within `position_cap` (`abs(base_L + sigma * lots) <= position_cap`), evaluated on the position after the takeover (the liquidator's open orders count in worst-case lots).
3. A `valuation_mark` on every market where it holds a position or an order.
4. After the takeover and the penalty share, **`cross_equity * 10,000 >= sum over cross positions of worst_case_lots * mark * im_eff_bps`** on the liquidator's **cross portfolio only** (code `crates/engine/src/liquidation.rs:376-410` is the pre-split rule). `seat_equity`, isolated cash and isolated equity never count: a liquidator with zero cross cash and an isolated winner worth 300 taking 10 lots at mark 100 with `im_bps` 2,000 has `cross_equity = 0` against a requirement of `10 * 100 * 2,000 = 2,000,000` in times-bps units (200 atoms) and is **refused**, where the sum including the 300 would have passed and left a cross equity of 0 against a maintenance of 50.

The takeover is a fill at the liquidation price. The liquidator pays `liq_insurance_share_bps` of the penalty, rounded up, to the insurance seat out of its collateral. If any test fails the destination is the backstop.

**Destination 2, the backstop (seat 1), only when destination 1 cannot** (no slot, an isolated tag, margin insufficient, or a mark of the liquidator's own markets not valued). The insurance seat has a pinned slot, so a slot is never the obstacle. It takes a **bounded partial takeover** of exactly one size `n_b`, the **upper endpoint** of a feasible interval:

- Let `[lo, hi]` be the intersection of the intervals of the constraints below, and intersect it with `[1, lots]`. If the result `[lo', hi']` is empty the status is `NoDestination` and nothing changes. Otherwise `n_b = hi'`. **Both endpoints count**: a seat already below maintenance can qualify only by taking at least `lo` lots, and taking fewer (the old `min(lots, room)`) leaves it still below.
- `position_cap`: `abs(base_I + sigma * n) <= position_cap` where `sigma` is +1 when the target is long (the insurance seat buys) and -1 when short; for an opposite-side takeover that would flip its sign the bound applies to the resulting signed position. This gives two endpoints.
- **Maintenance margin of the insurance seat itself**, from its own cash and equity: `10,000 * (E_I + n * g) >= R_I + mark * mm_bps * abs(base_I + sigma * n)`, where `E_I` is its `cross_equity`, `g` the discount per lot that is **guaranteed** for the size taken (below), `R_I` the maintenance requirement of its other positions at valuation marks including unsettled funding. It is the same affine solution as 6.3 (c1 and c2 with `K = mark * mm_bps`, `d = -g`, no locked lots), solved by `max_fill_interval`, so the interval is exact and O(1).
- The insurance seat's `collateral >= 0` and a `valuation_mark` on every market it holds a position in (else `NoDestination`: the insurance spends nothing until it can be valued).
- **The discount `g` is the executed one.** The penalty per lot is capped by the payer's equity shared over its whole position (RULES 8.3; code `crates/engine/src/liquidation.rs`, `penalty`), so it does not depend on the lots taken: `g` is the gain per lot at every `n_b`, and every `n` in the computed interval is feasible at the executed price. Example of the rounding: target equity 4, position 10, mark 100, penalty 2 percent: the discount rounds to 0 for any size, so `g = 0` and the interval is computed with no discount (room 1); the 4 atoms the rounding leaves go to the insurance seat.
- After the takeover the executed price, the realized insurance equity and the maintenance requirement are re-checked once on the real fill, and any dust rule on the target's remainder is applied; a failure is `NoDestination`.

There is no fee and no penalty share when the insurance seat is the taker: the whole discount is its gain (no aliasing of two credits to the same seat). The house funding accumulator is run first (section 0 item 14). If the interval is empty the status is **10 `NoDestination`** and nothing changes. If `0 < n_b < lots`, the takeover of `n_b` lots happens, the status is `Liquidated` with `destination = 1`, and the market is set `STATUS_REDUCE_ONLY` in the same call (the insurance seat has reached its bound, so no exposure may be added until the operator resolves it); `resume_market` (code `crates/engine/src/seats.rs:523-540`) returns it to normal only when no shortfall is recorded and the source is healthy.

**What the insurance seat does not do:** it never absorbs more than its own margin allows, never runs below its maintenance margin to take a position, and never takes at a price the signer refused. There is no automatic deleveraging.

Vectors (atoms): `mark = 100`, `mm_bps = 500`, `position_cap = 100`.

1. Insurance flat with `E_I = 1,000`, target long 20 at price 98 (`g = 2`): `10,000 * (1,000 + 2n) = 10,000,000 + 20,000n >= 100 * 500 * n = 50,000n` gives `n <= 333`; `position_cap` gives `n <= 100`; `lots = 20`: whole takeover, `destination = 1`, market not restricted.
2. Insurance flat with `E_I = 100`, target long 40 at 98: `1,000,000 + 20,000n >= 50,000n` gives `n <= 33.3`, so the interval is `[1, 33]` and `n_b = 33`. `n = 33`: `(100 + 66) * 10,000 = 1,660,000 >= 33 * 100 * 500 = 1,650,000` yes; `n = 34`: `(100 + 68) * 10,000 = 1,680,000 < 1,700,000` no. Takeover of 33 lots, 7 stay with the target, market reduce-only, status `Liquidated`.
3. Insurance `collateral = -5`: status `NoDestination`, nothing changes.
4. **Lower endpoint.** Insurance short 10 at mark 100 (`base_I = -10`), `E_I = 20`, positive cash, no other requirement, `mm_bps = 500`, no discount (`g = 0`), target long 20, so the insurance buys. The constraint is `10,000 * 20 >= 100 * 500 * abs(-10 + n)`, that is `5 * abs(n - 10) <= 20` in atoms, giving `n` in `[6, 14]`. A request of `lots = 2` intersects `[1, 2]` with `[6, 14]`: empty, status `NoDestination`. The earlier `min(lots, room)` took 2 and left a maintenance requirement of `5 * 8 = 40` against equity 20. With `lots = 20`: `n_b = 14`, requirement `5 * 4 = 20 <= 20`.
5. **Pay once.** Insurance cash 100 flat, buys 20 lots at mark 100 with penalty zero: maintenance `20 * 100 * 5% = 100`, `E_I = 100`: it qualifies exactly (`10,000 * 100 >= 20 * 100 * 500`). A target flat deficit of 100 is then paid only from the cash **free above the post-trade maintenance**: `free = 100 - 100 = 0`, so insurance pays 0, the fee seat pays what it holds, and the rest is recorded. The earlier rule paid 100 and left insurance equity 0 against 100 required.

### 10.4 Shortfall after a takeover

1. After the takeover, the payer is the target's **own bucket** for an isolated target, or the target's cross portfolio for a cross target.
2. **Cross target.** If it is in debt state (`collateral < 0` and `cross_open == 0`; "flat" means cross-flat and ignores isolated slots), the insurance seat pays from its **free cash**, then the fee seat, each as far as it reaches (code `crates/engine/src/liquidation.rs:165-218`). The remainder is recorded: `market.uncovered_shortfall += uncovered`, the market becomes `STATUS_REDUCE_ONLY`, `debt_epoch += 1`.
3. **Isolated target.** If the slot is flat with `cash < 0`, the same two payers pay into the bucket `cash`; the remainder is recorded on **this market** exactly as above, and the bucket keeps `cash = -uncovered` (4.5). A flat isolated slot with `cash > 0` and no order and no record returns the cash to `collateral` in the same call.
4. **Free cash of the insurance seat** (the only amount it may pay, here, in a cover and in any later payment): `free = max(0, min(collateral, cross_equity_after - ceil(M_after / 10,000)))`, where `cross_equity_after` is its cross equity after the takeover and `M_after = sum of abs(base) * mark * mm_bps` over its positions after the takeover, **including unsettled funding in the equity** and rounded **up** when divided by 10,000 so a required atom is never given away. If any mark it needs is not a `valuation_mark` the free cash is 0 and it spends nothing until it can be valued. Payment order after a takeover: insurance free cash, then the fee seat (up to its positive `collateral`), then the record. Qualifying for a takeover at maintenance, as 10.3 requires, is therefore not undone by the payment that follows it; a later unrelated cover is limited by the same figure, evaluated at that time, so each atom is spent once.
5. Neither case ever debits the other portfolio: a cross liquidation never changes a bucket, an isolated liquidation never changes cross `collateral` (M7).
6. **Under the group cap** (gate bit 11, file 08 3.1) the insurance seat pays at most the room of the liquidated market's group, and of a cross debt at most the loss of the leg this takeover closed, what the target's collateral fell by in the call; the fee seat pays the rest, and what it cannot is recorded on this market and marked. A cross account below zero equity holds its largest loss back while another of its legs may be taken now, so the takeover that leaves it flat is that loss's own. With bit 11 clear neither applies. Both the per-market calls and the account-wide range of 10.8 decide this in one place (`liquidatable_in_focus`, `settle_shortfall`), so they cannot differ.

### 10.5 `backstop_reduce_v4`

Unwinding what the insurance seat inherited. Signer: `exchange.admin` (the owner holds the key; there is no second operator key and no sidecar backstop flag). Accounts and budgets are those of `place_order_v4` for the market with the admin in place of the order key and **no view**: the receipt is returned in return data and written to the tape. The taker seat is seat 1. Rules: `reduce_only` is forced; the order type is limit or IOC; the size is at most `abs(base_I)`; the price is within the order bands; it runs the ordinary matching path with the ordinary fills and fees; the funding accumulator runs first (item 14); it needs `core4` and never `new_claims`. It cannot open or grow a position of seat 1. The call lists the market's heap writable, because the makers it fills may arm their attached exits.

**Loss-realizing exception and the loss path.** The insurance seat may be underwater after a price move that follows a takeover (a takeover of 10 lots at mark 100 with 50 cash qualifies; at mark 90 its equity is -50). An ordinary sale at 90 would leave equity -50 and the nonnegative-equity test of the fill (code `crates/engine/src/orders.rs:513-516`) would refuse the very unwind this call exists to perform. For seat 1 as taker of this call only, that test is replaced by: **the fill does not increase `abs(base_I)` and does not flip its sign**, and the loss it realizes is booked in the same fill into `collateral` (which may become negative: the debt of the insurance seat, counted once in I1). The self-share of the fee is netted (5.1 item 6). Nothing here pays seat 1 from itself.

**One complete path from a recorded loss back to open withdrawals.** (1) A takeover or a price move leaves the insurance seat with `collateral < 0` or `cross_equity < 0` (distress). (2) Every collateral withdrawal and `collect_fees_v4` refuse with `InsuranceDistress` (4.6 item 1): outflows stop **before** a winner can draw custody that the loss has already spent. (3) The operator unwinds with this call (the loss is realized, never silently dropped) and/or recapitalises with `fund_insurance_v4`, which is exempt from the cap up to the debt and fits under `BOOKED_CEILING` by `RECAP_HEADROOM` (7.2). (4) When `collateral >= 0` and `cross_equity >= 0`, distress ends and withdrawals reopen, provided no market record is outstanding (a recorded shortfall holds separately, 10.7). **Who absorbs a residual that nobody funds: no one automatically.** There is no socialisation of an insurance debt and no automatic deleveraging: withdrawals stay held (the weaker guarantee, open point 5) until the owner recapitalises. This is a deliberate choice for the owner, not a gap.

### 10.6 Shortfall cover

`cover_shortfall_v4(seat, debtor_market, kind, memo_market)`: anyone; `kind` 0 for the cross debt (`debtor_market` unused), 1 for the isolated debt of the bucket of `debtor_market`; `memo_market` names the market whose record is lowered. It requires a debt state (cross: `collateral < 0` and `cross_open == 0`, read from the sidecar row, no home page of the debtor; isolated: slot flat, `cash < 0`). **The records are pooled**: any market with `uncovered_shortfall > 0` can fund either debt, because a record says where a debt was recorded and not whose it is (seats, code `crates/engine/src/seats.rs:517-522`, relies on exactly this aggregate meaning). Pays from the insurance **free cash** (10.4 item 4), then the fee seat, never more than the debt and never more than `uncovered_shortfall` of `memo_market`, lowers that record by the amount paid, mirrors it to the risk row. It needs the home page and all seven risk pages of the insurance seat's valuation (listed read-only). A seat that does not qualify returns 0 and changes nothing (no information about the seat). `cover_shortfall_range_v4(start, count)` is cross debts for `count <= COVER_RANGE_MAX` seats, each decided from the sidecar row alone; the memo market is the lowest market with a positive record.

### 10.7 The socialised-loss scan, bounded and resumable

The existing sweep (code `crates/engine/src/seats.rs:465-521`) reads seats in ranges and, on its last call, lowers the recorded shortfall of **every** market (`for market in markets.iter_mut()`, code `crates/engine/src/seats.rs:505-516`), which needs up to 56 writable market accounts and 7 risk-page mirrors. It becomes two steps.

**State.** Ledger header (code `crates/engine/src/state.rs:488-504`): `debt_epoch`, `reconcile_cursor`, `reconcile_epoch`, `reconcile_owed` keep their meaning. Meter: `sweep_surplus`, `sweep_epoch`, `sweep_next` (7.1).

**`reconcile_scan_v4(count)`** (anyone; `count` in `1..=SCAN_SEATS_PER_CALL`). Reads `count` seats from `reconcile_cursor` (ledger rows and sidecar rows, read-only) and adds to `reconcile_owed`, for every open seat that is not seat 0 or 1, **flat debts only, with flatness read exactly**: `max(0, -collateral)` when `cross_open == 0`, plus `max(0, -cash_i)` for each inline bucket whose slot has `base == 0`. A seat that still holds a position is not a debt, so a cross position worth +100 behind a collateral of -5 no longer inflates `owed`: with the earlier count-everything rule, after the last real debt of 5 was repaid by a deposit the scan still reported at least 5 forever (no qualifying debtor to cover, and the owner need never close), freezing every withdrawal indefinitely. With exact flatness and an epoch bump for every new unpaid debt, the subtraction below is safe in aggregate: repayments only make the old surplus too small, and an equal cover lowers both sides. A running sum that would overflow stays at `u64::MAX` and the scan applies nothing (as today). **At cursor zero the call first sets `reconcile_epoch = debt_epoch` and `reconcile_owed = 0`** (as code `crates/engine/src/seats.rs:473-476` does), and **refuses to start while a sweep is pending** (`meter.sweep_next != 0` and `meter.sweep_epoch == debt_epoch`: `SweepPending`; a pending sweep whose epoch has moved is cleared by the start). When the cursor reaches the end: if `debt_epoch == reconcile_epoch` and the sum is not `u64::MAX`, it writes `sweep_surplus = max(0, sum of recorded shortfall over the seven risk pages - owed)`, `sweep_epoch = debt_epoch`, `sweep_next = 1` (physical page 0); it always resets the cursor, epoch and owed. To read the recorded sum the **final** call lists Root4 and **all seven risk pages** (read-only), and checks them as the single reader does (file 05 4.4); a call that is not the last may list them too. Writable: payer, ledger (the header and the cursor), meter (the last call writes it, so it is always listed): **W 3**, keys payer, exchange, root4, ledger, sidecar, meter, 7 risk pages, program = **14**.

**`reconcile_apply_v4(page)`** (anyone). `page` is the **physical** page id (0..=6) and must satisfy `page + 1 == meter.sweep_next` (`ApplyOutOfOrder`; an apply while idle, `sweep_next == 0`, is refused the same way); `meter.sweep_epoch` must equal the ledger `debt_epoch`, else the pending sweep is cleared (`sweep_surplus = 0`, `sweep_next = 0`) and the call returns success having changed only that. Otherwise the call must list **every market that is present in that page exactly once, in bit order** (the page's `present` mask and Root4's `created_mask` decide; a missing, repeated or out-of-order market is `RiskRowMissing`; a caller can never omit a positive market), and for them in id order it lowers `uncovered_shortfall` by `min(record, sweep_surplus)`, decreases `sweep_surplus` by the same, mirrors the row, then sets `sweep_next = page + 2` (0 after physical page 6, or when `sweep_surplus` is 0). Writable: payer, meter, up to 8 market accounts, the risk page: **W 11**; keys payer, exchange, root4, ledger, meter, 8 markets, risk page, program = **15**. The page order is the "market 0 first" order of the existing rule (physical page 0 first); using the ids literally (page 1 first, a nonexistent page 7) skipped market 0.

**Why it never lowers a record below what flat seats truly owe.** The scan's argument is the existing one (RULES 8.6 and 13.9b): it can only be short if debt moved to a seat already read; a repayment or a cover leaves a read seat over-counted; a liquidation that puts debt on a read seat raises a record and bumps `debt_epoch`, which cancels the apply. Between the end of the scan and the last apply, `cover_shortfall_v4` lowers a record and the owed amount by the same, so `recorded - owed` is unchanged (and because the memos are pooled, which record is lowered does not matter: only the sum is a fact about what flat seats owe); a deposit or a repayment of a debt only lowers `owed` (the surplus grows, and the pending apply removes less than the new truth, which is safe). No other event adds a flat debt: a seat cannot close its own position into one, because a fill that would leave its equity negative is refused (RULES 13.9a), whether the loss came from the mark or from funding, so only a liquidation leaves a flat seat below zero, and one that records the shortfall moves `debt_epoch`. Test the interleavings separately: repayment between scan and apply, cover between scan and apply, a new liquidation between scan and apply (epoch cancels), a close of a seat under water between scan and apply (refused, nothing owed is added), an interrupted apply (`crates/engine/tests/meter_sweep.rs`). The apply stops at the first moved epoch, so a partial application is valid for the part already applied.

**The withdrawal block survives completion.** Collateral withdrawals stop while any risk row has `shortfall > 0` (4.6 item 1). A partial apply leaves rows positive until the last needed page, so the block holds exactly as long as the recorded sum exceeds zero; it never opens early because lowering stops at `owed` (and when `owed = 0` the block opens only at the last record, which is correct). `resume_market_v4` requires every market's record to be zero and so lists all seven risk pages (file 05 8). A scan that cannot finish (the total saturates) leaves the records as they are: the hold stays.

**Bound.** At 56 markets, one apply call touches at most one risk page (8 markets), W 11. A full table of 34,492 seats is `ceil(34,492 / 4,096) = 9` scan calls (derived; `SCAN_SEATS_PER_CALL` is proposed, the existing 8,192 was measured for ledger rows alone, code `programs/noirwire-orderbook/src/state.rs:38`), plus at most 7 apply calls.

Vector: seats A collateral -30 flat (`cross_open` 0); B bucket cash -10 on a flat slot; C collateral -5 with an open cross position (`cross_open` 1: **not counted**); recorded: market 0: 40, market 3: 20 (both on physical page 0). `owed = 30 + 10 = 40`, recorded 60, `sweep_surplus = 20`; `sweep_next = 1`. Apply physical page 0: market 0 `min(40, 20) = 20` leaves 20, `sweep_surplus` 0, `sweep_next` 0. If a liquidation bumped `debt_epoch` after the scan, the next apply clears the sweep and changes no record. Recovery vector: C's only debt of 5 is repaid by a deposit while C keeps a profitable position: the scan reads `owed = 0`, so the record of 5 is cleared and withdrawals reopen (the earlier count-everything scan reported 5 forever). Pooled-memo vector: market 0 has an isolated debt of A of 10, market 1 has a cross debt of B of 10 (records 10 and 10); B repays by deposit: `owed = 10`, recorded 20, surplus 10, apply erases market 0's record; `cover_shortfall_v4(A, market 0, kind 1, memo_market 1)` pays 10 from funded insurance and lowers market 1's record to 0, so both debts and both records end at zero (the per-market rule left A uncoverable).

As built (`instructions/v4_reconcile.rs`, engine `crates/engine/src/meter.rs`), beside the one-instruction forms of 11: neither call has a payer, and neither reads a feature bit or the pause (M18). `reconcile_scan_v4(count u16)` lists exchange, root4, ledger (w), meter (w), then exactly the risk pages that hold the row of every perp market `Root4.perp_mask` names, by rising page number (r, on every call), then, while the pool is on, the sidecar and the eight pool pages (w, file 01 4.1). `count` outside 1 to `SCAN_SEATS_PER_CALL` = 4,096 is `ScanRange` (265). It reads seats from the cursor every reconcile form shares, counting a seat as `reconcile_shortfall_named` does (open, below zero, flat on every market, in the pool too), so no seat is read twice or skipped in one sweep however the calls are split. The recorded sum is that of the perp markets' rows, which every instruction that changes a record rewrites in the same instruction. The call that reads the last seat sets the sweep only when no debt was recorded since the sweep began, the sum did not saturate and the surplus is positive; `sweep_next` is then the first page holding a perp market, plus one. While a sweep is pending at the current `debt_epoch` a scan is `SweepPending` (266); one pending at an older epoch is cleared by the next scan. `reconcile_apply_v4(page u8)` lists exchange, root4, ledger (r), meter (w), risk page `page` (w), then every perp market of that page by rising id (w), finished or not: an unfinished one is checked as a market account of that id and passed over; a missing, repeated, out-of-order or off-page market is refused (`MalformedRemainingAccounts`, `MarketDataMissing`, `RiskRowMissing`). Any page but the one `sweep_next` names, and any page while none is pending, is `ApplyOutOfOrder` (267). It lowers the records in id order, rewrites their rows, and moves `sweep_next` to the next page that holds a perp market, so a page without one is never visited; the sweep ends after the last such page or once the surplus is spent. A one-instruction form that lowers a record moves `debt_epoch` too (`reconcile_shortfall_named`), as a new unpaid debt does, so an apply after either clears the sweep and changes no record: a stale scan is never applied (`crates/engine/tests/meter_sweep.rs`, which also checks that any split of the scan equals one pass). `SCAN_SEATS_PER_CALL` is derived, not measured: half the 8,192 measured for the older sweep, which reads ledger rows alone, since the scan also walks the pool rows; it needs a measurement at a full table with seats in the pool. The migration writes the meter with `migrate_meter_v4(cap u64)` once its census has read every seat: `booked`, `baseline` and `high_water` at the census's booked sum, flows 0, refused if `cap` is below that sum or custody holds less (file 06 9.6). On a test network that did not migrate, only `dev_meter_v4(cap u64)` creates it (admin (s), exchange (w), meter (w), custody (the collateral token's), vault (w), magic program), with `cap` and what custody holds as `booked`, `baseline` and `high_water`; a `cap` below that is `CustodyCapBelowBooked`. Every flow of 7.3 books it from then on.

### 10.8 The account-wide range

A range of 10.2 values a seat once for every market it is sent on: a seat that holds eleven markets is valued eleven times a pass, which is what makes a pass slow (README 5.1). A cross-margin account has one health, so `liquidate_accounts_v4` values each seat once for all its markets and acts where that says a takeover is due.

**Accounts and arguments.** The accounts of `liquidate_range_v4`, so one market's own accounts: the market the call may take positions over on, its **acting market**. Naming every perp market's accounts in one call is not possible: each adds three writable accounts (market, book, extension) and eleven markets would need 48 against the limit of 37. Arguments after the order-key common ones: `start u32`, `count u16`, `from_market u8`, `size u64`, `worst_price u64`, `max_takeovers u8`; `size` and `worst_price` are the acting market's, as in a range.

**What a call does.** Everything that does not depend on a target is checked once, before any seat is read, exactly as a range checks it (step 1 of 10.2 on the acting market), and a call that fails there ends with `StalePrice` at its start. Then, for each seat of `start..start + count` in order, passing over the reserved seats, the liquidator's own, a seat that is not open and one that holds no position:

1. The seat is valued once: its cross account once, and each isolated bucket on its own, each as step 2 of 10.2 decides it (a valuation mark on every market the account holds, then equity below maintenance), read from the risk rows alone, so a closed market's leg counts at its frozen mark (08 6.1) whichever market the call acts on. The acting market's own figures stand in for its row; the call has already found its mark fit to act, so its session is not read. This is the decision of a single liquidation, the same function (`liquidatable_in_focus`, `crates/engine/src/liquidation.rs`), so the two cannot differ.
2. The seat's **candidates** are the markets where it holds a position in an account under maintenance and whose row holds a mark that may act (`liquidation_mark`). For the seat at `start`, candidates below `from_market` are left out: they were tried by the call before.
3. No candidate: the seat is passed over, as blind as in a range.
4. The lowest candidate is the acting market: the takeover is attempted by the single liquidation of 10.2, unchanged (the house first, the group cap, the liquidator's margin and slots, the worst price). After a takeover the seat is valued again from the candidates above that market; an attempt that takes nothing goes on to the next candidate.
5. The lowest candidate is another market: the call ends there. Its result names the seat (`next_start`) and that market (`next_market`) and sets `named`: the next call must act on that market, from that seat, with `from_market` that market.

The call ends as a range ends: after `max_takeovers` takeovers, at the first takeover the liquidator's margin or slots cannot carry, or where its compute budget ends (README 5.1; the seat's cost is counted once for its valuation and once more for each attempt). Its result is a range's, with result kind 12 (`liquidateAccounts`) and `order_seq` holding `next_start` in its low 32 bits, `next_market` in bits 32 to 39 and `named` in bit 40. Sending the pair back as `start` and `from_market` resumes exactly where the call stopped, so no seat and no market is skipped or tried twice.

**The same end state.** A pass of account-wide calls that follows every `named` result makes exactly the takeovers that single `liquidate_v4` calls make when sent seat by seat and, for each seat, market by rising id, on the same rows: same seats, same lots, same prices, same payments (property test `an_account_wide_pass_equals_the_single_calls_seat_by_seat`, `crates/engine/tests/liquidation_accounts.rs`); and so under the loss rules of 08, with the house taking a bankrupt position first and every takeover of the pass drawing on one group room as the single calls do one after another (`an_account_wide_pass_equals_the_single_calls_under_the_house_and_the_group_room`, which also checks that the pass never pays out more than the room). A pass of per-market ranges makes the same calls market by market instead, so where the liquidator's margin, the group room and the house's offset are not exhausted the two passes end in the same state (`an_account_wide_pass_equals_the_per_market_ranges_when_nothing_runs_out`); where one runs out, the order decides who is served first, as it does between two ranges today.

**What a call tells its caller.** A result with `named` says that the seat is under maintenance and holds a position on the named market, before the caller has taken anything. A single call already tells a liquidator the same when its margin cannot carry the takeover (`LiquidatorMarginInsufficient` is only reached for a target that is liquidatable on that market), so the result adds no kind of knowledge, only fewer calls to reach it. It is written where only the liquidator reads it, and every seat passed over leaves no trace.

**Stale rows.** A seat is valued from the rows, so a row older than its market's `max_price_age` counts its holders' legs there at their edge (10.2), so they are judged more strictly, never shielded. The keeper still refreshes the rows before each pass (`rowRefreshes`, 11), so that a lagging row never counts a live leg at its edge. A market that is paused, or whose own accounts refuse where its row did not, is the caller's to step over: it resumes at the same seat with `from_market` one above.

**The keeper.** On the next layout the keeper's liquidation step is one account-wide pass over the table in lanes, one call in flight per order key, each lane going on from its call's cursor and acting on the market a `named` result gives (`ops/keeper-accounts.ts`). Several keepers split the table by equal runs of seats (`KEEPER_SHARD`). Measured over a full table of 2,048 seats, one keeper took up to 4.81 s and two up to 2.34 s (README 5.1).

---

## 11. Instructions

Groups: `X` = exchange (r), root4 (r). `RP` = the seven risk pages (r; the page of a market is w where stated). `Hs` = the home page of seat `s` (r unless stated; the pool part defines `home_page`). Every instruction is `ActiveOnly` and needs gate `core4`; further gates are named. W counts writable accounts including the payer. Keys include the program. The writable limit is 37 (measured, local).

| Instruction | Signer | Accounts, in order | Arguments (bytes) | Gate | W | Keys |
| --- | --- | --- | --- | --- | --- | --- |
| `deposit_v4` | depositor | depositor (s, w), X, meter (w), ledger (w), sidecar (w), view (w), custody authority, custody (w), from (w), token program | amount u64 (collateral token only; file 03 6.2 owns it, and its as-built note says what runs today) | `core4` | 7 | 12 |
| `fund_insurance_v4` | admin | admin (s, w), X, meter (w), ledger (w), custody authority, custody (w), from (w), token program | amount u64 | `core4` | 5 | 10 |
| `collect_fees_v4` | admin | admin (s, w), X, meter (w), ledger (w), custody authority, custody (w), to (w), token program, cursor, RP, H(insurance) (r) | amount u64 | `core4` | 5 | 19 |
| `withdraw_v4` | owner | owner (s, w), X, meter (w), ledger (w), sidecar (w), view (w), custody authority, custody (w), destination (w), token program, cursor, RP, H(owner), H(insurance) (r) | amount u64 | none (class `Exit`, file 06 3.2) | 7 | 22 |
| `withdraw_by_key_v4` | order key | as above with the order key (s, w) in place of the owner; extra arguments `expires_at i64`, `replacement Pubkey`, `client_order_id u64` (the order-key common arguments of file 01 12.1) | amount u64 | none (class `Exit`, file 06 3.2) | 7 | 22 |

As built (`instructions/v4_exits.rs`), before the cursor and the seat pages are read: `withdraw_v4` lists owner (s), exchange, root4, ledger (w), sidecar (w once the pool is on for a collateral withdrawal and for a spot withdrawal that empties a seat whose row lists nothing, which gives the seat back and sets its principal to zero, `PrincipalUnnamed` otherwise and the call changes nothing; w whenever the call names pool pages; r otherwise, a spot withdrawal that keeps its seat included, profit wait or not; the call reads it only once the pool is on, so before that it need not exist; file 08 4.1), view (w), custody authority, custody (w), to (w), token program, meter (w), then exactly the risk pages that hold the row of every perp market `Root4.perp_mask` names, by rising page number (file 05 4.4), then any pool pages (file 01 3.5 and 4.1 as built); arguments `asset u8`, `amount u64`, as the live `withdraw`. `withdraw_by_key_v4` lists the same accounts with the order key (s) in place of the owner, pays only the owner's associated token account, and takes the live `withdraw_by_key` arguments (`expires_at`, `replacement`, `asset`, `amount`). Both run the live withdrawal (`withdraw_core`, `instructions/trader.rs`): no fee reserve, initial margin on every perp market at its risk-row mark, the outflow of the collateral token booked to the meter after the payout (7.3), and no `debit_check` or `UnsweptFunds`. `transfer_between_balances_v4` (`instructions/v4_seats.rs`) is signed by an order key only, as the live call, and lists order key (s), view (w), exchange, root4, ledger (w), then the risk pages as `withdraw_v4` does, then, once the pool is on, the sidecar (w; `PrincipalUnnamed` when it is missing or read only) and any pool pages; arguments `expires_at`, `replacement`, `client_order_id`, then `to_collateral bool`, `spot_token u8`, `amount u64`. It runs the live move (`move_between_balances`, `instructions/trading.rs`): the debit of collateral is margin-checked as a withdrawal is, valued from the risk rows with every position at a fresh mark whatever bit 9 says (file 05 7.5), and one `RESULT_TRANSFER` result is written; once the pool is on it then moves the seat's principal with the money (file 08 4.1). It is an `Admission` row of file 06 3.2.
| `transfer_between_balances_v4` | owner or order key | signer (s, w), X, ledger (w), sidecar, view (w), RP, H | direction u8, amount u64, token u8 | `core4` | 3 | 15 |
| `move_isolated_v4` | owner or order key | signer (s, w), X, ledger (w), sidecar (w), view (w), RP, H | market u8, amount i64 | `core4`; bit 4 for inflow unless repaying debt | 4 | 15 |
| `set_custody_cap_v4` | admin | admin (s, w), exchange, meter (w), custody, cursor | cap u64, stage u8 | none | 2 | 6 |
| `set_house_v4` | admin | admin (s, w), X, house (w), ledger, sidecar (w), H(seat) | seat u32, on u8 | `core4` | 3 | 8 |
| `enable_shared_budget_v4` | owner | owner (s, w), exchange (w, sponsor), root4, ledger, sidecar (w), budget (w, init), view, rent vault (w), magic program, system | show_cap u64, max_orders u16 | `shared_budget` | 5 | 11 |
| `close_budget_v4` | owner, or anyone for an orphan | payer (s, w), exchange (w, sponsor), ledger, sidecar (w), budget (w), rent vault (w), magic program | none | none | 5 | 8 |
| `liquidate_v4` | liquidator key | signer (s, w), view (w), X, ledger (w), sidecar (w), market (w), market_ext (w), book (w), stats4 (w), heap (w), RP (page of the market w), H(target) (w), H(liquidator) (w), H(insurance) (w) | target u32, size u64, worst_price u64 | `core4` | 13 | 22 |
| `liquidate_range_v4` | liquidator key | as above, with all eight home pages (w) | start u32, count u16, size u64, worst_price u64, max_takeovers u8 | `core4` | 18 | 27 |
| `liquidate_accounts_v4` | liquidator key | as `liquidate_range_v4`; the market named is the acting market (10.8) | start u32, count u16, from_market u8, size u64, worst_price u64, max_takeovers u8 | `core4` | 18 | 27 |
| `cover_shortfall_v4` | anyone | payer (s, w), X, ledger (w), sidecar (r), market (w, the memo market), RP (the memo market's page w), H(insurance) (r) | seat u32, debtor_market u8, kind u8, memo_market u8 (7 bytes) | `core4` | 4 | 15 |
| `cover_shortfall_range_v4` | anyone | payer (s, w), X, ledger (w), sidecar (r), market (w), RP (market page w), H(insurance) (r) | market u8, start u32, count u16 (at most 64) | `core4` | 4 | 15 |
| `reconcile_scan_v4` | anyone | payer (s, w), X, ledger (w), sidecar, meter (w), RP (all seven, r) | count u16 | `core4` | 3 | 14 |
| `reconcile_apply_v4` | anyone | payer (s, w), X, ledger, meter (w), every present market of the page in bit order (up to 8, w), risk page (w) | page u8 (physical, 0..=6) | `core4` | 11 | 15 |
| `backstop_reduce_v4` | admin | admin (s, w), X, ledger (w), sidecar (w), market (w), market_ext (w), book (w), tape (w), stats4 (w), heap (w), RP (market page w), H(insurance) (w), the maker pages needed (up to 7, w) | market u8, side u8, size u64, price u64, order type u8 | `core4` | up to 18 | up to 27 |

As built (`instructions/v4_liquidation.rs`, `instructions/v4_treasury.rs`), before the sidecar, the meter, the heap, the seat pages and isolated margin exist, each of these runs the live rule through the live helper on the next ledger, with no gate but the layout (none reads `core4` or the exchange's pause), and rewrites the risk row of every market whose mirrored field it changes:

- `liquidate_v4` and `liquidate_range_v4` take the accounts of `place_order_v4` (`instructions/v4_trading.rs`: order key, view, exchange, root4, ledger, market, book, price feed, tape, stats4, then exactly the risk pages that hold the row of every perp market `Root4.perp_mask` names, by rising page number (file 05 4.4), the liquidated market's page writable, and with it every other page the SDK names, since under bit 12 a takeover may mark a closed market's row on any of them (file 08 4.5; `DebtMarkUnnamed` when the page of a market it marks is read only)) and the arguments of the live `liquidate` and `liquidate_range` after the order-key common ones. A target that cannot be liquidated is the status `NothingToLiquidate`. `ops/keeper.ts` sweeps with the range form; it reads the root record once a sweep, so a call refused `RiskPageMismatch` (a perp created during the sweep on a page none had held) is sent once more after the keeper reads the root record again (`retriedOnPageMismatch`, `ops/upkeep.ts`). Since a liquidation needs a usable mark on every market the target holds, a stale row on one market shields its holders on all of them; so before each sweep the keeper sends `sync_price_v4` for every perp market bound to a price account whose row is older than half its `max_price_age` (`rowRefreshes`, `ops/keeper-layout.ts`), which anyone may send.
- `cover_shortfall_v4(market u8, seat u32)` and `cover_shortfall_range_v4(market u8, start u32, count u16)` list exchange, root4 (read for the page stamp of file 08 4.2), ledger (w), market (w), the market's risk page (w), and pay as the live `cover_shortfall` and `cover_shortfall_range` do (insurance, then the fee seat, up to the market's record). While the pool is on they also name the sidecar and the eight pool pages (w); then a flat isolated bucket below zero is paid as well, into the bucket, from the same record (4.9 item 7). Without them a seat with a pool position or an isolated slot is passed over.
- The scan and the apply are one instruction, `reconcile_shortfall_v4(count u16)`: exchange, root4, ledger (w), then every perp market `Root4.perp_mask` names in bit order (w), then exactly the pages that hold their rows, by rising page number (w), then, while the pool is on, the sidecar and the eight pool pages (w, file 01 4.1); the live `reconcile_shortfall` sweep, which never raises a record. `create_market_v4` sets a perp's `perp_mask` bit before `finalize_market` marks its accounts ready; such a market is named like the others, checked as a market account of that id but for its readiness, and passed over (it holds no order and no position), so an unfinished perp never stops the sweep. Naming every perp and every page stops fitting a transaction at roughly 25 to 32 perps, so the same sweep has a range form, `reconcile_shortfall_range_v4(first u8, last u8, count u16)` (discriminator `fb6110cc72f93838`): the same accounts, but only the perp markets of the root record with ids `first` to `last` and exactly the pages of their rows; `first > last` or `last > 55` is `InvalidSettings`. The seats' sweep (cursor, epoch, owed) is the one both forms share, and the call that reads the last seat lowers only its range's records, by what they record beyond all that flat seats owe (`sum over the range - owed`, market by market in id order), never more. So every call only lowers, the sum of every record never ends below what is owed, and a range never clears a debt that a market outside it still records: with a debt of 100 recorded on id 9 and a stale 40 on id 3, the range 0 to 7 lowers nothing until the debt is repaid or covered, and once nothing is owed each range clears its own. Neither form needs a signer, and the sweep is shared, so a call in which no finished market it names records a shortfall is refused `NoShortfallRecorded` (202) and changes nothing, before it reads a seat (`reconcile_shortfall_named`, `crates/engine/src/seats.rs`): such a call could lower nothing, yet by reading the rest of the table it would finish the sweep another range was reading toward, apply to no market and start the next sweep, so a record of a debt already repaid could be kept up indefinitely by anyone sending, say, `first = last = 55`. The form that names every perp is refused the same way when none records one; a sweep a cover leaves in the middle of the table then waits there, and the next recorded shortfall moves `debt_epoch`, so it costs one more sweep (`crates/engine/tests/reconcile_sweep.rs`). The live `reconcile_shortfall` of the current layout is unchanged: it names every perp market, so no call of it can take a completion from another. What the refusal does not settle: two ranges that each name a recording market still share one sweep, and the call that finishes it applies to its own range alone. Once nothing is owed this is bounded: the range that finishes a sweep lowers its records to zero, its calls are refused from then on, and the other range finishes the next sweep, so with two such ranges both clear within two sweeps (the engine test of two alternating ranges). While flat seats still owe at least what one range records, that range keeps a positive record and stays callable, so a caller who finishes every sweep with it keeps another range's surplus from being lowered for as long as it keeps doing so; the debt is still recorded somewhere and the hold it causes is the one a real debt causes, but a surplus beyond it stays. The smallest fix needs a field the ledger header does not have (its spare bytes are four): publish each finished sweep's result (`owed` and the `debt_epoch` it read at) where any range can apply it until `debt_epoch` moves, which is safe because a later repayment or cover only makes that `owed` too high, never too low; or the scan and apply split below, which applies one surplus to every page in order. This is more cautious than the scan and apply above, which lower any page from one surplus; it costs nothing the block does not already cost, because while anything is owed some record stays positive and withdrawals and fee collection stay shut. `ops/keeper.ts` sends one range per risk page that holds a market recording a shortfall (ids `8p` to `8p + 7`, `reconcileRanges`, `ops/keeper-layout.ts`), each as often as the whole table needs. The scan and apply split replaces both forms once the meter exists.
- `fund_insurance_v4`, `move_fees_to_insurance_v4` and `collect_fees_v4` take the live accounts and arguments; `collect_fees_v4` adds root4 after the exchange and the risk pages of every perp market at the end, and is refused while any of their rows records a shortfall (`ShortfallOutstanding`). `fund_insurance_v4` and `collect_fees_v4` also take the meter (w) after the token program and book the collateral that enters or leaves custody (7.3); `fund_insurance_v4` credits the insurance seat on the next ledger and may pass the cap by what that seat owed before the payment.
- `set_custody_cap_v4` is as 7.2's as-built note: admin (s), exchange, root4, meter (w), custody, cursor; W 2 with the admin paying, keys 7.

Notes:

- `liquidate_v4` and `liquidate_range_v4` list the market's trigger heap (w) and the home pages, and no price feed: stale conditional records are invalidated lazily (bound records go stale by the generation bump) and the target's list is walked once to set `parent_done` on the members of released orders and to release the dormant unbound ones (file 01 13.1, 6.6 rule 7), which writes the heap's record count; the mark is read from the risk row. Every path that can end an order or release an exit names the heap and the home page (file 07 3.7).
- `withdraw_*` writes the meter, the ledger seat, the view, the two token accounts and, on the automatic release of an emptied seat, the sidecar row (file 01 3.5); it reads the home page of the owner and of seat 1 (the distress check, 4.6 item 1). Its custody leg and the `UnsweptFunds` floor (`amount <= custody token balance`) are the deposits part's (03-deposits.md 6.3). Withdrawal order: token walk and `debit_check` (4.6), I2 check (7.5), `UnsweptFunds`, debit the seat, token transfer out, meter write. Destination: the owner's associated token account (`WrongWithdrawDestination` 154, code `programs/noirwire-orderbook/src/errors.rs:255-256`). Refused for a vault or escrow seat (`VaultSeat`).
- Gates: clearing a gate never blocks a cancel, a reduce, a withdraw, a liquidation, a cover or a reconcile (M18).

### 11.1 Worst-case figures (derived)

Loaded account data, launch sizes (pool page 563,328 at 4,400 slots with its 64-byte tail, file 01 4; book 131,160; ledger 10,485,616 at 34,492 seats; sidecar 4,415,072; view 4,856; risk pages 5,600; exchange 596; root4 256; meter 88; cursor 88; custody and destination token accounts 165 each; market 160; market_ext 256; stats4 928); ledger plus sidecar 14,900,688:

- `withdraw_v4`: ledger + sidecar 14,900,688 + the owner's page and seat 1's page 2 * 563,328 = 1,126,656 + view 4,856 + risk pages 5,600 + exchange 596 + root4 256 + meter 88 + cursor 88 + two token accounts 330 = **16,039,158** bytes; with both pages grown to 4,194,432: **23,301,366**.
- `liquidate_v4`: ledger + sidecar 14,900,688; market 160, market_ext 256, book 131,160, stats4 928, risk 5,600, view 4,856, exchange 596, root4 256 = 143,812; three pages 1,689,984; heap 30,588: **16,765,072**; three pages at maximum 12,583,296 and heap 426,048: **28,053,844**.
- `liquidate_range_v4`: 14,900,688 + 143,812 + eight pages 4,506,624 + heap 30,588 = **19,581,712**; eight pages at maximum 33,555,456 and heap 426,048: **49,026,004** (below 64 MiB = 67,108,864).
- `backstop_reduce_v4`: 14,900,688 + market 160, market_ext 256, book 131,160, tape 28,712, stats4 928, risk 5,600, exchange 596, root4 256 = 167,668; up to eight pages 4,506,624 and the heap 30,588: **19,605,568**; at maximum (eight pages 33,555,456, heap 426,048) **49,049,860** (derived).
- With the as-built largest heap, 3,587,596 bytes (68,991 entries, two a seat of 34,492; file 01 7.4) in place of 426,048, each maximum above that loads a heap is 3,161,548 more: `liquidate_v4` 31,215,392, `liquidate_range_v4` 52,187,552, `backstop_reduce_v4` 52,211,408 (derived), all under 67,108,864.
- `reconcile_scan_v4` (last call): 14,900,688 + seven risk pages 5,600 + exchange 596 + root4 256 + meter 88 = **14,907,228**.
- `reconcile_apply_v4`: ledger 10,485,616 + meter 88 + eight markets 1,280 + risk page 800 + exchange 596 + root4 256 = **10,488,636**.

Compute: not measured. Work bounds: a withdrawal walks at most 56 positions; a single liquidation values at most three seats of at most 56 positions each (168) plus the insurance room solution (O(1)); a range liquidation is bounded by `max_takeovers` and the 1,024 visits of the cache; a scan call reads 4,096 seats; an apply call writes 8 markets.

---

## 12. Money invariants

They hold after every instruction. They extend RULES.md section 13.

- **M1 Book value.** I1 and I1' hold at every moment, with the sum over every ledger seat and every position of every page.
- **M2 Custody.** I2 holds; `custody_surplus >= 0` is reported and never credited; an instruction that has the custody account in its list refuses when it would not hold (`CustodyShort`).
- **M3 Flows.** I3 holds modulo 2^64; every instruction that changes `booked` also writes exactly one flow counter and `high_water`.
- **M4 Cap.** `booked <= cap <= BOOKED_CEILING - RECAP_HEADROOM` after every inflow, except an insurance recapitalisation of at most the insurance debt (7.2), which may take `booked` above `cap` and never above `BOOKED_CEILING`; a cap below `booked` is refused; the cap meters every other inflow route.
- **M5 No stranded money.** `isolated cash > 0` implies the slot has a position, an order or a record; a **flat** slot with `isolated cash < 0` is a debt, and globally the sum of recorded shortfalls over all markets is at least the sum of all flat debts (the memo is pooled, per-market equality is not claimed); a released seat holds zero collateral, zero spot, zero bucket cash.
- **M6 Margin per portfolio.** After any call that opens exposure, the cross portfolio meets initial margin on cross positions only for a taker, and the midpoint of initial and maintenance on a growing resting maker (code `crates/engine/src/orders.rs:498-538`; a shared maker meets full initial margin, 6.3); each isolated bucket meets the same rules on its own numbers; no isolated equity ever counts toward a cross requirement, a liquidator's included.
- **M7 Isolation of debt.** A cross liquidation never changes a bucket; an isolated liquidation never changes `collateral` or another bucket; residual debt lives in exactly one place and is counted once.
- **M8 Mode lock.** A slot's mode changes only through an order that claims a slot with no position, no order, no record and zero cash; a slot with `exit_count > 0` or non-zero cash is not empty.
- **M9 Base conservation.** In every market the sum of `base` over all seats (inline and overflow, house included) is zero; funding moves `funding_index` by the same integer for every seat.
- **M10 Single debit check.** Every cash exit from the cross portfolio passes `debit_check`.
- **M11 No side-effect settlement.** An instruction writes `funding_checkpoint` and `quote` only of the positions whose `base` it changes.
- **M12 Empty seats hold nothing.** `seat_is_empty` implies zero money (4.7).
- **M13 Shared lots.** For every slot, `open_bid_lots` and `open_ask_lots` equal the sum of `remaining` of its non-shared orders; `shared_count` equals the number of `SHARED_BUDGET` orders of the seat; a seat with live shared orders has at most `max_orders`, each at most `show_cap`; after every shared fill the maker meets initial margin (6.3) or the fill was clipped or the order released.
- **M14 Backstop.** Seat 1 holds a pinned position slot for every created perp market, never released; entry 0 of the house registry is seat 1; its position never exceeds `position_cap`, its maintenance margin holds after every takeover it makes **and after every payment it makes** (payments are limited to its free cash, 10.4); while it is in distress (`collateral < 0` or `cross_equity < 0`) no collateral withdrawal and no fee collection succeeds, and the only fills it takes are loss-realizing reductions (10.5).
- **M15 Scan safety.** `sweep_surplus <= recorded - flat debts` at the time it is applied (flat debts counted exactly: `cross_open == 0` for cross, `base == 0` for a bucket); a pending sweep applies only while `sweep_epoch = debt_epoch`; a scan never starts over a pending sweep; the apply order is physical page 0 first.
- **M16 House registry.** Registry entries and sidecar house flags agree on `(seat, incarnation)`.
- **M17 Headroom.** Every stored field is within the bounds of 8.2; every i64 narrowing in a close, a liquidation, a takeover and a funding settlement succeeds under H1 to H7.
- **M18 Gates.** Clearing a gate never blocks cancel, reduce, close, withdraw, liquidate, cover, reconcile. Nor does it let a reduce grow anyone: while a gate is clear or the exchange paused, and on a reduce-only market, a fill may only shrink its maker: each fill is capped at the size that brings the maker to flat, never through it, and a resting order whose maker the fill would grow is skipped and stays resting untouched while matching goes on to the next one within the order's limit, unless the order's budget ends on it among the first ten it held back, which are then removed whatever placed the order; a skip is not a step but spends the order's walk budget, `MAX_SKIPS` (file 07 R1).
- **M19 Journal.** After a refused call every seat and every bucket cash is byte-identical to its state before the call.
- **M20 Fill order.** The maker's and the taker's checks run on copies; a fill that fails either is never partially applied.

---

## 13. Errors and refusals

Numbers are in file 06 12.3 (this part's range is 229 to 239; the highest code in use today is 181, code `programs/noirwire-orderbook/src/errors.rs:298-300`). Names that already carry a number in the carried table of file 06 12.3 keep their meaning: `CustodyCapReached` 150 (reused), `CustodyCapBelowBooked` 196, `DebitCheckFailed` 227, `IsolatedBucketShort` 191, `MarginModeLocked` 190, `SharedBudgetNotEnabled` 199, `SharedBudgetExceeded` 200, `SharedBudgetIsolated` 201, `HouseSeatBusy` 210, `HouseRegistryFull` 211, `BackstopUnavailable` 223, `VaultSeat` 209.

New: 229 `IsolatedNeedsInlineSlot` (an isolated order and no inline slot), 230 `IsolatedDebtOutstanding` (returning to cross margin a market whose **flat** bucket has `cash < 0`; an order on it is `InsufficientMargin` and a move out of it `IsolatedBucketShort`, 4.5), 231 `CustodyShort` (`custody_token_balance + unswept < booked`), 232 `ApplyOutOfOrder`, 233 `ScanRange` (count zero or above the limit), 234 `OiCapCeiling` (a market parameter above `OI_CAP_CEILING`), 235 `InsuranceDistress` (a collateral withdrawal or a fee collection while the insurance seat has `collateral < 0` or `cross_equity < 0`), 236 `SweepPending` (a scan started over a pending sweep), 237 `IndexLimitReached` (a funding step past `INDEX_LIMIT`); 238 to 239 are spare. As built (`programs/noirwire-orderbook/src/errors.rs`), the scan's three carry other numbers: `ScanRange` 265, `SweepPending` 266, `ApplyOutOfOrder` 267; and the cap's: `CustodyCapBelowBooked` 300, `CustodyCapInvalid` 301 (a cap above `MAX_CUSTODY_CAP` or a stage that is neither the meter's nor the next, 7.2), `CustodyShort` 302. The isolated margin's are 235 `MarginModeLocked`, 236 `IsolatedNeedsInlineSlot`, 237 `IsolatedBucketShort`, 238 `IsolatedDebtOutstanding`, 239 `NotIsolated`, 240 `IsolatedInflowClosed` and 241 `SharedBudgetIsolated` (file 06 12.3). `OiCapCeiling`, `InsuranceDistress` and `IndexLimitReached` are not built: no collateral withdrawal or fee collection reads the insurance seat, so item 1 of 4.6 holds for the recorded shortfall and the oracle health alone (`seats::withdraw`, `crates/engine/src/seats.rs`). `QuoteLimit` (a growing fill past 2^61) is a verdict, not an error, and has no number.

Statuses (not errors): `LiquidationStatus` 10 `NoDestination` (9 is `LiquidatorSlotsFull`, file 07 9).

Failure behaviour: every instruction above that returns an error writes nothing (a refusal after token movement reverts the transaction). Verdicts (a maker or taker failing a fill, a clip of zero, `NoDestination`, `NotLiquidatable`) change nothing beyond the release of the failed maker order, and are written only where the caller reads them.

---

## 14. Tests that pin this part

14.1 After every instruction of every test, the harness computes I1, I1', I2, I3 and M5, M9, M11 to M13 from stored state and asserts them.
14.2 The vectors of 2.3, 4.6, 4.8, 6.4, 10.3 and 10.7 are unit tests with exactly these numbers.
14.3 Headroom walk: two seats trade the same market at plus and minus 50% of the mark in a loop for 100,000 fills with funding steps interleaved; assert `abs(quote) <= 2^61 + 2^53`, no narrowing error on close, liquidation or settlement, and I1 at every step.
14.4 Clip: for random seat states and random taker sizes (including 4, 5 and 12 against vector 1 of 6.4), `shared_clip` equals the brute-force largest `n <= min(maker remaining, taker remaining, executable size)` with `10,000 * E(n) >= R + mark * im * W(n)` evaluated per `n`, and is 0 exactly when no such `n >= 1` exists; the feasible set is an interval.
14.5 Scan: interrupt the scan at every cursor value and the apply at every page; resume; assert the records never fall below the flat debts and the epoch rule cancels an apply after a recorded liquidation.
14.6 Journal: refuse a call after the third fill of a 32-maker order and assert every seat, bucket cash and staged body is restored.
14.7 Liquidation destination: liquidator with no slot in the market, liquidator with an isolated tag of the market and a free inline slot (refused), liquidator with isolated equity 300 and cross equity 0 (refused), liquidator with insufficient margin, price outside the bound (no insurance takeover), insurance at its room limit (partial and reduce-only), insurance whose interval is `[6, 14]` against a request of 2 (`NoDestination`), insurance with negative collateral (`NoDestination`), insurance paying a flat target deficit of 100 with 0 free cash (pays 0), targets seat 0 and seat 1 (refused, single call and range).
14.8 Insurance distress path: takeover at mark 100, mark 90, withdrawal refused (`InsuranceDistress`), loss-realizing reduce at 90 accepted with the loss booked, top-up above the cap accepted, withdrawal reopens; every alias of the fee (taker = insurance: 92 and +8) with rollback.
14.9 Recovery: an isolated debt of 52 repaid by `move_isolated_v4` with a recorded 52 and the gate clear, then scan and apply, then withdrawal; the pooled-memo vector of 10.7; a cross debt repaid by a deposit while a profitable position stays open; the scan resumed at every cursor and the apply at every physical page 0 to 6.
14.10 Funding horizon: the index at `INDEX_LIMIT` refuses the next step (`IndexLimitReached`) and a settlement at the limit narrows without error.

---

## 15. Open points

Only what needs a decision or a measurement.

1. **Compute of the valuation cache and the fill.** First touch of a seat with 56 positions, one fill with the order-market re-evaluation, the strict clip, and a liquidation with three valuations are not measured. Measure on the target with 18 full makers and a 56-position taker. Recommendation: keep `max_visits` 1,024 and lower it if a fill exceeds the budget.
2. **`OI_CAP_CEILING` of 2^17 lots.** It is the only change of an existing parameter bound. Every live market's cap and open interest must be at most 2^17 or the migration refuses. Alternatives: keep 2^24 and run a running sum of `open_interest_cap * MAX_PRICE` against `2^58` in the meter. Recommendation: 2^17; lower a live cap before migrating if needed (lowering a cap below current open interest is already allowed).
3. **`SCAN_SEATS_PER_CALL` and `COVER_RANGE_MAX`.** 4,096 and 64 are proposed; the 8,192 measured for the old scan did not read sidecar rows. Measure with every seat a debtor. Recommendation: use the measured value, with the limit below 8,192.
4. **Keeper incentive for the backstop fallback.** The liquidator that triggers a backstop takeover earns nothing (the discount goes to insurance). Recommendation: none at launch (the house runs the keeper); revisit when third-party keepers exist, as a fixed share of the discount.
5. **Insurance seat below zero.** With `collateral < 0` or negative equity the seat cannot take (`NoDestination`), `collect_fees_v4` and every collateral withdrawal stop (`InsuranceDistress`), and the only way out is the unwind and the recapitalisation of 10.5. Its debt is not a recorded shortfall and **nobody absorbs it automatically**: withdrawals stay held until the owner tops it up, which is the weaker guarantee of this part. Decision for the owner: accept the hold (recommended: a hold is reversible and loses nothing), or specify an internal loss allocation.
6. **Strict initial margin for shared fills.** It refuses risk-reducing fills that stay below initial margin (6.3). Alternative: the ordinary maker rule. Recommendation: strict; it is what lets an unlocked quote be safe.
7. **Isolated on overflow positions.** Cut at launch (4.1). Confirm the cut with the owner; a seat that wants isolated positions in five or more markets cannot have them.
8. **Per-market attribution of debts.** A record says where a debt was recorded, not whose it is (kept from today), and now any market's record may cover any debt (10.6). Recommendation: unchanged; only the sum matters.
9. **Funding index rollover.** At `INDEX_LIMIT` a market stops funding and growing (file 05 7.4) until the operator rolls it over. At 100 bp per 8 hours the limit is reached after about 25,000 hours (2.9 years) of one-signed maximum funding, far longer at ordinary rates. Recommendation: monitor `abs(funding_index)` and roll a market at 50 percent of the limit.
10. **Backstop operator.** `backstop_reduce_v4` uses the admin key (no second key). Alternative: a separate reduce-only operator key through a view for seat 1. Recommendation: the admin key; one fewer secret and no view for a reserved seat.
