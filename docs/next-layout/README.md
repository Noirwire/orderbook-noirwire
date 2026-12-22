# The next stored layout (NWX4): one contract in seven parts

**Status: working draft.** Nothing here is final until the code and its tests implement it. Where this folder and the code disagree, `RULES.md`, `DESIGN.md` and the code describe the live exchange.

This folder is the contract for the next stored layout of the order book, called NWX4. The live exchange is NWX3. The layout field of the exchange record is `NWX3`, then `NWM4` (frozen, being migrated), then `NWX4`. There is no second deploy of the old executable, so after activation repair is forward only.

Every shared item is defined in exactly one file; the others cite it by file and section. Where two files differ, file 06 section 13 records which value won, and this README repeats only figures that an owner file states.

Marks: (code) is read from source with `file:line`; (derived) is arithmetic shown; (proposed) is a choice made here; (measured) is a value read from a run, with its scope.

## 1. Reading order

| File | Subject | Owns |
| --- | --- | --- |
| `06-cutover-gates-and-instruction-index.md` | Cutover, gates, settings record, instruction index | Root4, the gate bits, Migration, the account tags and seeds table, the instruction index, error number ranges, the carried error table |
| `01-seats-pool-and-conditional-orders.md` | Seats, sidecar, pool pages, conditional records | Sidecar prefix and row, buckets, pool pages and slots, handles, the trigger heap, exit and stop-entry records, the order-record flags it lists |
| `02-money-margin-and-liquidation.md` | Money, margin, liquidation | Custody meter, house registry, maker budget, margin modes, liquidation destinations, money invariants |
| `03-deposits.md` | Deposits | Inbox (base chain), cursor, `deposit_v4`, the inbox credit route |
| `04-vault.md` | Maker vault | The Vault account, shares, the epoch close |
| `05-markets-risk-funding-and-sessions.md` | Markets | `MarketExt`, risk pages, funding accumulator, sessions, the eleven launch markets |
| `07-orders-seats-and-trader-calls.md` | Orders, cancels, seats, trader calls | The `place_order_v4` wire bytes and check order, the matching loop, the order record flags it stores, the result record bytes, the open, close, key, release and access calls, `vault_place_v4` and `vault_cancel_v4` |

Read 06 first (it frames the rest), then 01 and 02 (the storage and the money), then 03, 04 and 05, then 07 (it uses all of them).

Hard limits every file respects (measured on the local rollup except where marked): 37 writable accounts per transaction including the fee payer; 64 MiB (67,108,864 bytes) of loaded account data; the default 32 KiB heap; about 1.4 million compute units (assumed, not measured); every u64 and i64 at a multiple of 8 and no implicit padding (`repr(C)` Pod). Rent in the rollup is `(length + 60) * 32` lamports.

## 2. Rent sponsor convention

An instruction that creates, grows or closes an account lists, in this order where present: `exchange (w, sponsor)`, `rent vault (w)`, `magic program`, then `system program` for a create. That is the live shape (code `programs/noirwire-orderbook/src/instructions/setup.rs:246-290`, `376-395`, `567-585`). A sealed account (the book is one) also lists its permission account and the permission program. All W and Keys figures in files 01 to 07 follow it. Whether a pool page or a heap is sealed is an open measurement (section 8.2).

## 3. Map of accounts

Rollup unless the last column says base chain. "Seats" is the ledger seat count (2,048 at launch, at most 34,492).

| Account | Tag | Seed | Length | Owner file | Chain |
| --- | --- | --- | --- | --- | --- |
| Exchange | none | `["exchange"]` | unchanged (596) | existing | rollup |
| Ledger | existing | existing | `48 + 304 * seats` (10,485,616 at 34,492) | existing | rollup |
| Market, Book, Tape, Price | existing | existing | 160, 131,160, 28,712, 176 | existing | rollup |
| View | existing | `["view", owner]` | 4,856 at schema 1 (3,736 at schema 0) | 06 (8) | rollup |
| Root4 | `nwroot4_` | `["root4"]` | 256 | 06 | rollup |
| Migration | `nwmigrat` | `["migration"]` | 576 (rent 20,352) | 06 | rollup |
| Sidecar | `nwside__` | `["sidecar"]` | `96 + 128 * seats` (262,240 at 2,048; 4,415,072 at 34,492) | 01 | rollup |
| Pool page (1 to 8) | `nwpool__` | `["pool", page u32 LE]` | `64 + 128 * slots + tail` (563,328 at 4,400 with its 64-byte tail; 4,194,432 at 32,768) | 01 | rollup |
| Trigger heap (per market) | `nwheap__` | `["heap", market u8]` | `64 + 52 * cap + tail` (30,588 at 587, 30,624 with its 36-byte tail; 426,048 at 8,192) | 01 | rollup |
| Custody meter | `nwmeter_` | `["meter"]` | 88 | 02 | rollup |
| House registry | `nwhouse_` | `["house"]` | 280 | 02 | rollup |
| Maker budget (per seat) | `nwbudget` | `["budget", seat u32 LE]` | 128 | 02 | rollup |
| MarketExt (per market) | `nwmktext` | `["market-ext", id u8]` | 256 | 05 | rollup |
| Risk page (7) | `nwrisk__` | `["risk", page u8]` | 800 (32 + 8 * 96) | 05 | rollup |
| Stats4 | `nwstats4` | `["stats4"]` | 928 | 06 with 05 | rollup |
| Vault | `nwvault_` | `["vault"]` | 5,376 | 04 | rollup |
| Inbox cursor | `nwcursor` | `["inbox-cursor"]` | 88 | 03 | rollup |
| Inbox | `nwinbox_` | `["inbox"]` | 6,368 | 03 | base chain |
| Deposit authority | none | `["deposit-authority"]` | none | 03 | base chain |

Retired at activation: old trigger book `["trigger", id]`, old `["stats"]`, `["layout-scan"]`. All eight-byte tags are pairwise distinct (a test asserts it).

## 4. Gate bits, error ranges, constants

### Gate bits (`Root4.gates`, u32 at offset 32; owner: 06 section 3.2)

| Bit | Name | Enables |
| --- | --- | --- |
| 0 | `core4` | everything not listed below; latched at activation (never cleared once set) |
| 1 | `new_claims` | any instruction that claims a pool slot |
| 2 | `attached_exits` | exits attached to orders or positions |
| 3 | `stop_entries` | stop and stop-limit entries |
| 4 | `isolated_margin` | opening an isolated position or funding a bucket |
| 5 | `shared_budget` | the shared-budget order flag and `enable_shared_budget_v4` |
| 6 | `vault_deposits` | `vault_init_v4`, `vault_request_deposit_v4` |
| 7 | `stock_markets` | stock, index and metal markets and their sessions |
| 8 | `inbox_credit` | `inbox_credit_v4` |
| 9 to 31 | reserved | must be zero |

A clear bit refuses with `FeatureGateClosed` (195). Clearing an optional bit never blocks a cancel, reduce, fire, reap, withdraw, release or liquidation.

### Error ranges (owner: 06 section 12.3)

| Range | Owner | Range | Owner |
| --- | --- | --- | --- |
| 13, 82 to 87, 94, 150, 156, 175, 176 | existing | 251 to 270 | 04 vault |
| 182 to 228 | 06 (carried table) | 271 to 295 | 05 markets |
| 229 to 239 | 02 money (229 to 237 assigned, 238 and 239 spare) | 296 to 313 | 06 cutover |
| 240 to 250 | 03 deposits | 314 to 324 | 01 seats and pool (316 only, 317 to 324 spare) |
| | | 325 to 327 | 07 orders (327 `CancelLimitInvalid`, 325 and 326 unassigned) |
| | | 328 to 340 | unassigned |

### Constants with their owner

| Constant | Value | Owner |
| --- | --- | --- |
| Sidecar prefix / row / bucket stride | 96 / 128 / 24 bytes | 01 |
| Home pages, `home_page(seat)` | 8, `1 + seat mod 8` | 01 |
| Pool page launch size, max slots | 4,400, `MAX_PAGE_SLOTS` 32,768 | 01 |
| `POOL_RESERVE` | 64 slots per page (Root4 `pool_reserve`, immutable) | 01 |
| Protection places per market slot | 2 (claimed with the slot, `records + 2 <= cap`) | 01 |
| Heap entry, default cap, max cap | 32 bytes, 587, 8,192 | 01 |
| `TIE_NEW_BASE` | 2^50 | 01 |
| `exit_limit_max`, `exit_limit_default` | 63, 8 (default settable 2 to 63) | 06 Root4, 05 `MarketExt`, rule 01 |
| `max_heap_ops`, `MAX_LIST_VISITS` | 64 (settable 16 to 64), 512 | 06 Root4, 01 |
| `max_visits` (valuation) | 1,024 (settable 128 to 1,024) | 06 Root4, 02 |
| `max_resting`, `max_tx_pages`, `max_markets` | 32, 8, 56 | 06 Root4 |
| `OI_CAP_CEILING`, `BOOKED_CEILING`, `QUOTE_LIMIT` | 2^17 lots, 2^50, 2^61 | 02 |
| `INDEX_LIMIT`, `RECAP_HEADROOM` | 2^40, 2^46 | 02 |
| `JOURNAL_ENTRY_LEN`, `VALUATION_ENTRY_LEN` | 344, 56 bytes | 02 |
| `SCAN_SEATS_PER_CALL`, `COVER_RANGE_MAX` | 4,096, 64 | 02 |
| Inbox ring capacity, `FINAL_SECONDS` | 128 records, 60 s | 03 |
| Vault table capacity | 64 holders | 04 |
| `MARKET_IDS`, `RISK_PAGES`, `FUNDING_STEP` | 56, 7, 3,600 s | 05 |
| `SEATS_PER_CALL`, `TRIGGERS_PER_CALL` | 256, 32 (migration batches) | 06 |
| `CANCEL_ALL_MAX`, `MAX_OPEN_ORDERS`, `SHARED_MAX_ORDERS` | 32, 32, 56 | 07, 07, 02 |
| Order flags stored | bit 0 ask, bit 1 attached, bit 2 shared budget (house seat only); bit 3 and above reserved | 07 |
| Scratch total of a 32-maker placement | 22,432 bytes of 32,768 (assertion ceiling 24,576) | 01 14.4 |

## 5. Worst-case transactions

W counts writable accounts including the fee payer, Keys counts every account key including the program. Loaded bytes are the owner files' own figures: ledger and sidecar at 34,492 seats, eight pool pages at 4,400 slots (4,506,624 bytes) at launch and at 32,768 slots (33,555,456 bytes) at maximum, the trigger heap at 587 (30,588) and at 8,192 (426,048) entries. Compute is not measured.

| Instruction | File | W | Keys | Loaded at launch | Loaded at maximum |
| --- | --- | --- | --- | --- | --- |
| `fire_triggers_v4` | 01 | 18 | 28 | 19,605,744 | 49,050,036 |
| `set_trigger_v4` | 01 | 5 | 11 | 15,501,368 | 19,527,932 |
| `cancel_trigger_v4` | 01 | 6 | 9 | 15,500,312 | 19,526,876 |
| `reap_exits_v4` | 01 | 5 | 9 | 15,495,712 | 19,522,276 |
| `audit_heap_v4` | 01 | 1 | up to 11 | heap and up to eight pages: 4,537,212 | 33,981,504 |
| `add_pool_page_v4`, `grow_pool_page_v4`, `add_heap_v4`, `grow_heap_v4` | 01 | 4 | 8, 7, 8, 7 | small | n/a |
| `withdraw_v4`, `withdraw_by_key_v4` | 02 | 7 | 22 | 16,039,158 | 23,301,366 |
| `liquidate_v4` (3 pages, heap) | 02 | 13 | 22 | 16,765,072 | 28,053,844 |
| `liquidate_range_v4` (8 pages, heap) | 02 | 18 | 27 | 19,581,712 | 49,026,004 |
| `backstop_reduce_v4` (8 pages, heap) | 02 | up to 18 | up to 27 | 19,605,568 | 49,049,860 |
| `cover_shortfall_v4`, `cover_shortfall_range_v4` | 02 | 4 | 15 | not stated by the owner (ledger and sidecar alone are 14,900,688) | n/a |
| `reconcile_scan_v4` | 02 | 3 | 14 | 14,907,228 | unchanged |
| `reconcile_apply_v4` | 02 | 11 | 15 | 10,488,636 | unchanged |
| `inbox_credit_v4` (8 views) | 03 | 13 | 17 | 14,946,932 | n/a |
| `deposit_v4` | 03 | 7 (8 with a separate payer) | 12 | 14,906,814 | n/a |
| `vault_close_epoch_v4`, `vault_bootstrap_v4`, `vault_request_deposit_v4` | 04 | 3 | 15 | 15,475,844 | 19,106,948 |
| `vault_claim_v4` | 04 | 3 | 5 | 14,906,064 | n/a |
| `create_market_v4` | 05 | 14 | 18 | under 0.2 MB (no pool page) | n/a |
| `set_session_v4`, `sync_price_v4` | 05 | 6, 4 | 10 | under 0.2 MB | n/a |
| `convert_triggers_v4` (migration) | 06 | 12 | 18 | 26,613,880 | 56,058,172 |
| `convert_seats_v4`, `verify_v4` seats | 06 | 3, 2 | 7, 11 | 14,902,116, 15,597,564 | n/a, 19,228,668 |
| `count_v4` seats, records | 06 | 2 | 8, 7 | 10,618,364, 17,661,340 | unchanged |
| `convert_globals_v4`, `verify_v4` globals | 06 | 17, 2 | 23 | 15,604,164 | 19,235,268 |
| `init_root4_v4` | 06 | 16 | 19 | under 0.1 MB | n/a |
| `place_order_v4` (8 pages, budget) | 07 | 18 | 29 (28 without a budget) | 19,610,552 | 49,054,844 |
| `vault_place_v4` (8 pages) | 07 | 17 | 28 | 19,610,944 | 49,055,236 |
| `cancel_order_v4`, `cancel_all_v4` | 07 | 7 | 11 | 15,631,632 | 19,658,196 |
| `vault_cancel_v4` | 07 | 6 | 11 | 15,632,152 | 19,658,716 |
| `sync_view_v4` | 07 | 2 | 13 | 15,632,688 | 19,659,252 |
| `open_trader_v4`, `open_trader_signed_v4` | 07 | 5 | 10, 11 | under 0.1 MB | n/a |
| `close_trader_v4` | 07 | 7 | 11 | 14,906,396 plus the permission account | n/a |
| `set_order_keys_v4`, `set_order_keys_signed_v4` | 07 | 3 | 6, 8 | 10,491,324 | n/a |
| `release_empty_seats_v4` | 07 | 3 | 6 | 14,901,540 | n/a |
| `set_seat_access_v4` | 07 | 4 | 7 | 14,906,396 | n/a |
| `set_market_access_v4` | 07 | 2 | 5 | under 0.1 MB | n/a |

The `audit_heap_v4` row is derived here (the heap plus eight pages), not stated by file 01.

Against the limits:

| Limit | Value | Largest in this contract | Status |
| --- | --- | --- | --- |
| Writable accounts including the fee payer | 37 (measured, local rollup) | 18 (`fire_triggers_v4`, `place_order_v4`, `liquidate_range_v4`, `backstop_reduce_v4`) | derived from the account lists |
| Loaded account data | 67,108,864 bytes (measured, local rollup) | 49,055,236 in normal operation (`vault_place_v4`, maximum pages and heap); 56,058,172 in the migration only (`convert_triggers_v4`, maximum pages) | derived |
| Heap | 32,768 bytes | scratch 22,432 bytes (68.5 percent, file 01 14.4), build fails above an allocator high water of 28,672 | derived, allocator high water not measured |
| Compute per transaction | about 1,400,000 units | worst place about 950,000 (estimate), cancel-all 165,000, `release_empty_seats_v4` 819,200 | assumed, not measured |
| Packet, base chain | 1,232 bytes | all base-chain instructions under it (file 03 4) | derived |
| Packet, rollup | larger messages accepted | a call with two or more exits is 1,245 bytes and up (file 07 3.2) | measured on the local rollup only (section 8.3) |

The 33-order apply step is about 500,000 compute units on top of matching, against about 1.4 million assumed (file 01 open point 3). The `freeze_v4` key count (14 at one market, three more per extra market) needs a lookup table above one market, which is why the migration covers exactly one market.

## 6. Storage and rent budget

All figures are lamports in the rollup, `(length + 60) * 32`, derived. They cover new accounts only; the ledger, the exchange and the existing market, book, tape and price accounts of SOL-PERP already exist. The pool page and the heap include their tails (file 01 4 and 7.1).

Per-account rents: Root4 10,112; Migration 20,352; meter 4,736; house 10,880; budget 6,016 each; MarketExt 10,112; risk page 27,520 (7 pages 192,640); Stats4 31,616; cursor 4,736; Vault 173,952; heap at cap 587 981,888 (cap 8,192: 13,636,608); sidecar 8,393,600 at 2,048 seats and 141,284,224 at 34,492; pool page of 4,400 slots 18,028,416 (8 pages 144,227,328; each further 80 slots of one page 327,680).

New market: market 7,040 + book 4,199,040 + tape 920,704 + price 7,552 + MarketExt 10,112 + heap 981,888 = **6,126,336**. The migrated market needs only MarketExt and a heap: **992,000**. Permission accounts of sealed kinds are not counted (open point 8.2).

| Case | Shared accounts | Markets | Total |
| --- | --- | --- | --- |
| Launch: 1 migrated plus 10 new markets, 2,048 seats | 153,069,952 | 62,255,360 | **215,325,312** |
| Same, sidecar at the full 34,492 seats | 285,960,576 | 62,255,360 | **348,215,936** |
| 56 markets (1 migrated plus 55 new), 2,048 seats | 153,069,952 | 337,940,480 | **491,010,432** |
| 56 markets, sidecar at 34,492 seats | 285,960,576 | 337,940,480 | **623,901,056** |

Shared accounts at 2,048 seats: sidecar 8,393,600 + 8 pages 144,227,328 + globals 254,720 (Root4, meter, house, Stats4, cursor, seven risk pages) + Migration 20,352 + Vault 173,952 = 153,069,952. The 34,492-seat rows replace the sidecar with 141,284,224. The 8 pages hold 4,400 slots each in every row; a seat holds pool slots only for the market slots it uses (two per position, 3 for a position in the pool), so the full-seat rows show the sidecar cost only and the pool is grown by use (file 01 9).

Refunds at retire: with the ledger at 34,492 seats the old trigger book of the live market returns 229,582,464 lamports and the old stats account 7,040 (file 06 V3); at 2,048 seats the old book is far smaller, so the refund is too. A shared-budget maker adds 6,016 per seat.

Base chain, one off: the inbox 16,727,200 lamports (`(6,368 + 128) * 2,575`) and the deposit vault token account 754,475 (file 03).

## 7. Guarantees and their limits

What the contract promises a user, in plain words, and the stated conditions under which each promise does not hold. A guarantee is only as good as the list beside it.

| Guarantee | Stated conditions under which it does not hold | Source |
| --- | --- | --- |
| Every atom of collateral is accounted for: the sum of seat balances plus insurance equals what the custody account holds (the meter identities), and no inflow is accepted above the custody cap. | The cap is an owner setting that rises in three stages. The identities detect a shortfall but do not make users whole: if the custody token balance is below what is booked, collateral withdrawals fail with `CustodyShort` until the operator repairs it. | 02 7 and 12; 06 15 |
| A cancel, a reduce-only order, a withdrawal, a release and a close of your own seat are never refused for a feature switch, a closed market, a stale funding clock or a view that was never upgraded. | Not available during the migration freeze (`MigrationActive`, 218) and before activation; a call with an invalid or expired key or signature fails; a withdrawal still needs a fresh mark on every market where you hold a position and must pass the margin check; a blocked seat cannot close. | 06 3.2, 8 (U5), 14.2; 07 4, 5, O5; 02 4.6 |
| A cancel removes the order and releases its unbound exits. | An order that is not on the book (already filled or removed) is answered with `OrderNotFound` in the result, not as a failure. | 07 4 |
| A reduce-only order never grows your position, never flips it, and never rests. | It can fill less than asked or not at all (the book may not cross; a fill that would leave your equity negative ends with status 7). | 07 R1, O6 |
| Every fill is checked on both sides at the fill, with current marks, margin settings and all your positions; an order you can no longer afford is removed instead of filling. | A resting order is never a promise of a fill: its maker can be removed (maker failure, self-trade, expiry, a blocked seat, band breach, dust below the minimum). An order is also removed at its next partial fill if a raised minimum notional leaves it below the minimum. | 07 3.6, R2, R6 |
| No fill can increase exposure while a market is reduce-only, closed, reopening or its funding is stale. | New orders in such a market are refused; only reductions run. Funding becomes stale 900 s after it is due, so a late keeper stops new exposure. | 07 R7, P8 to P10; 05 7.4, 7.6 |
| One take profit and one stop loss per non-flat position are guaranteed: the two places are claimed with the position and no admission check applies to attaching them. | The gate `attached_exits` must be set and the mark must allow the call. Further exits, a second take profit and a stop entry beyond the two places are best effort and can be refused or not stored. An open can be refused with `HeapFull`, `PoolFull` or `PoolReserveOnly` when a market's heap or the seat's home page has no room: at launch a market's heap of 587 entries holds 293 positions. | 01 9.1 to 9.3, 9.6, 6.6 P1; 07 3.4.1, 3.10 item 5 |
| An armed exit fires at its trigger. | Only when a keeper runs `fire_triggers_v4` (the contract has no on-chain scheduler), the market is not paused, a usable mark exists and the needed pages are named; a fire result is not stored, and an exit that cannot fill is marked unfillable and retried. | 01 12.4, 13 (waiting bound), 18 point 8; 06 3.2 |
| A liquidation always has a destination: a liquidator with the slot, else the insurance seat up to its room. | If the insurance seat cannot take (no room, collateral below zero, no valuation mark) the status is `NoDestination` and nothing changes; the market then goes reduce-only when insurance reaches its bound. A seat 1 loss is not absorbed automatically. | 02 10.2, 10.3, 10.5, 15.5 |
| A recorded shortfall is spread over the socialised-loss scan, and no atom is credited twice. | Withdrawals pause while any shortfall is recorded, any market oracle is unhealthy, or the insurance seat is in distress (`InsuranceDistress`, 235); they reopen after the unwind and recapitalisation. Collateral withdrawals and fee collection are held, not lost. | 02 4.6 item 1, 10.6, 10.7, 15.5 |
| A deposit through the route that ships (route T) credits your seat when `deposit_v4` returns. A record parked by the inbox route is refunded for the exact amount to the exact depositor. | The inbox route is off until its devnet experiments pass and gate bit 8 is set. A depositor with no view, a schema-0 view, a full seat table or a deposit below the seat minimum is parked, not credited. There is no unilateral exit for a record the rollup may already have credited. The base-chain payout of a withdrawal is the rollup operator's relay, outside this program. | 03 5.4, 6, 14, 16.6; E9 |
| A withdrawal is atomic in the program: the debit, the token transfer out and the meter write happen together or not at all. | A withdrawal is refused when the custody token account is below the amount (`UnsweptFunds`) until the sweep is acknowledged. | 03 6.3; 02 11 |
| The vault prices every deposit and withdrawal once per epoch at the vault seat's equity, with the arithmetic of the formal model. | At most 64 holders; a gated epoch returns all withdrawals when cash is short; no strike while a held market is closed or reopening (an impaired close returns everything after 24 hours); the table is public; the vault launches closed and only with its gate set. | 04 R10a, 15; 02 4.7 |
| Trades by the house maker and the vault bot carry a shared budget only on the house seat; a shared order is clipped so the seat's initial margin holds on every fill. | The maker must keep its budget funded; a budget stop ends a call with the fills so far (status 8), and 66 quotes exceed the 56-order shared budget. | 07 R5, 3.6; 02 6 |
| The migration is all or nothing until activation: an abort restores the old state exactly and activation cannot pass after an abort began. | The exchange is unavailable between the freeze and activation (the measured duration decides how long). After activation only forward repair applies. | 06 9.1, 9.4, 14.2 |
| A seat is released only when it holds nothing. | A blocked or pinned seat (house, vault, escrow, seat 1) is never released; an owner can hold only the seat its view names. | 01 3.5, 3.6; 07 10.2, 10.4, O16 |

## 8. Consolidated open points

Grouped by who can close them. Each carries its recommendation and where it comes from (file, section).

### 8.1 Needs the owner's decision

1. **Custody cap stages and soak.** `CAP_PILOT`, `CAP_WIDENED`, `CAP_OPEN` and every soak length. Recommendation: pilot cap at the booked sum plus the surplus plus a small margin named at step 5; widen only after a week of clean audits (06 18.1; 02 7.2; 07 16.1).
2. **Maker access on the live market.** The invite list ends at activation; anyone can rest orders once `core4` opens, protected by the custody cap, margin, the 32-order limit and heap room. Recommendation: confirm it is intended before activation; otherwise keep the market reduce-only until an access rule exists (06 18.5; 07 3.10, 16.1).
3. **Heap room is the bound on positions.** Each market slot costs two pool slots and two heap places, so a launch heap of 587 holds 293 positions per market and a 294th open is refused. Recommendation: accept; the operator grows the heap before the custody cap is raised past what 293 positions can hold; raise the heap maximum before the seat table passes 4,096 holders of one market (01 18 points 1 and 9; 07 3.10 item 5, 16.2).
4. **Exit limits and fire results.** `exit_limit` default 8, range 2 to 63, one stop entry per position; fire results are not stored. Recommendation: as written (01 18 points 7 and 8).
5. **`OI_CAP_CEILING` 2^17 lots.** Every live cap and open interest must be at most 2^17 or the migration refuses. Recommendation: 2^17; lower a live cap before migrating if needed (02 15.2; 06 C9).
6. **Isolated margin on overflow positions and isolated stop entries are cut.** A seat cannot hold isolated positions in more than four markets. Recommendation: confirm the cut (02 15.7; 07 0.3).
7. **Backstop and insurance.** The admin key operates `backstop_reduce_v4`; no keeper incentive; an insurance seat below zero holds withdrawals until topped up by hand (the weaker guarantee in section 7); per-market attribution of debts unchanged; strict initial margin for shared fills. Recommendation: as written (02 15.4 to 15.6, 15.8, 15.10).
8. **Deposit economics.** Flat user fee 0.05 USDC; ring capacity 128; no unilateral exit for an undecided record; the meter's `unswept` field stays reserved; a second checker for acknowledgments. Recommendation: as written, review after 100 real deposits (03 16.3 to 16.8).
9. **Vault policy.** Keep the withdrawal gate (not pro-rata); `floor` 100,000 atoms and bootstrap 1,000,000 atoms; placeholder caps (total 1,000 USDC, holder 400, minimum 50); mode 1 for the pilot; a public holder table; crypto markets only at first with a 24-hour impair grace. Recommendation: as written (04 15.1, 15.4 to 15.8).
10. **Market policy.** Ids of the ten new markets are the lowest free ids in table order; session authority is the admin plus one keeper key at Root4 offset 96; stock thresholds start at the stated defaults; closed-market funding stays suspended; `FUNDING_GRACE` and `close_age_max` 900 s; stock leverage 5x only with a sized `open_interest_cap`; the vault stays stricter than ordinary seats in a closed market; the reopening valuation branch stays; a leverage change grandfathers existing positions and resting orders. Recommendation: as written (05 14.1, 14.3 to 14.10).
11. **Cutover policy.** Wait for the old funding interval and settle it before the pause (F1); keep the new funding rule on (it cannot be gated); keep 56 market ids; the same-transaction rule for a cap change and a feature change is tooling, not program; the pool size at the freeze (one home page carries at most 2,168 migrated positions at launch size). Recommendation: as written (06 18.4, 18.6, 18.9 to 18.11).
12. **Order details.** A zero trigger expiry on a stop entry must be valid in file 01, or `expiry` must be required non-zero for stop entries (07 16.4); `InsufficientMargin` 24 for a too-small isolated fund with 191 kept for an empty bucket (07 16.5; 02 4.1). Recommendation: confirm both with the owner files as written.
13. **Core gate latch.** `core4` is latched at activation in files 01, 05 and 06 (once set it is never cleared; `set_paused` stops admission). Recommendation: keep; the optional bits 1 to 8 stay the per-feature kill switches (06 3.2).

### 8.2 Needs a measurement on the local network

14. **Compute.** `RESOLVE` 450, `CLAIM` and `RELEASE` 700, `HEAP_OP` 4,000; the 33-order apply (about 500,000); the fire pass; reap of 32; the valuation cache and one fill with a 56-position taker; a liquidation with three valuations; a worst `place_order_v4` of 32 fills (950,000 estimated); allocator high water under a 32-maker placement (22,432 bytes assumed). Recommendation: measure with all eight pages at maximum size, then lower `MAX_LIST_VISITS`, `max_heap_ops` or `max_visits` if the total passes 1.4 million (01 18 points 3 and 4; 02 15.1; 07 16.9).
15. **Batch sizes.** `SCAN_SEATS_PER_CALL` 4,096 and `COVER_RANGE_MAX` 64 with every seat a debtor; `SEATS_PER_CALL` 256 and `TRIGGERS_PER_CALL` 32 at half of the measured limit; the frozen duration at 2,048 and at 34,492 seats (about 178 and 686 calls); about 440 pool grow calls to provision; `release_empty_seats_v4` at 2,048 seats per call (819,200 estimated; lower the constant to 1,024 if over 700,000) (02 15.3; 06 18.2, 18.3, R6, R7; 01 18.6; 07 16.6).
16. **Vault close compute** with 64 entries and a 56-position vault seat; lower the table capacity if it passes 700,000 units (04 15.2).
17. **House maker and vault bot quoting load.** 77 transactions per full refresh at 11 markets and 3 levels per side, each a single-writer slot. Recommendation: measure a resting-only place; quote two levels per side and refresh only markets whose mark moved if the sustained rate is too high (07 6, 16.7).
18. **Which new kinds are sealed** (pool page, heap, MarketExt, vault) and so need a permission account in the create calls; no limit is near (W 5 against 37) (01 18 point 10).

### 8.3 Needs a measurement on devnet

19. **Deposit inbox experiments E0 to E11:** does the rollup read a fresh base account and at what commitment, can the deposit authority sign the sweep, fees, freshness, skew (`FINAL_SECONDS` 60), the 8-view credit at 34,492 seats, sweep and restore. Recommendation: launch route T only; switch route 1 on only when E1 and E4b pass and the preconditions hold (03 16.1, 16.2, 16.4, 14.1).
20. **Oracle freeze behaviour for stock feeds:** if the timestamp carries the Friday price forward with a fresh time, only a keeper close protects the market. Recommendation: do not open stock markets before the recorder's week of prices is read (05 14.2).
21. **Mark age at the vault strike:** twice the measured oracle publish interval, never above 120 s (04 15.3).
22. **Pool growth trigger:** the operator grows a page at 80 percent used, alarmed at 70; 16 growth calls at 56 markets (01 18 points 2 and 5).
23. **Oversize messages.** A call with two or more exits is 1,245 bytes and up and needs the hosted rollup to accept messages over 1,232 bytes (measured on the local rollup only). Recommendation: confirm on the hosted rollup; if refused, attaching a take profit and stop loss stays possible with `set_trigger_v4` (909 bytes) and `exits_len` on an order is limited to 1 (07 3.2, 16.3).

### 8.4 Unresolved inside the set

- The migrated tie uses `entry = seat * 2 + which` (two records per seat in the old trigger book, code `crates/engine/src/triggers.rs:96`). The old book's per-entry stride was not re-derived; the rehearsal checks the count of records per seat against the old book length (06 section 14).
- The compute figures of file 07 (950,000 for `place_order_v4`, 819,200 for `release_empty_seats_v4`) are estimates with no measurement; item 14 and item 15 cover them.
