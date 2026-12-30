# The next stored layout (NWX4): one contract in eight parts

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
| `08-loss-bounds.md` | Loss bounds | The sizing check (gate bit 10): the margin rule over the keeper's latency, the group rule of open interest caps against insurance, the sizing settings; the group cap on insurance spend and the scoped hold (bit 11), principal and the profit wait (bit 12), the house first (bit 13), liquidation beside a closed market and while a market settles, and which loss bounds are not built |

Read 06 first (it frames the rest), then 01 and 02 (the storage and the money), then 03, 04 and 05, then 07 (it uses all of them), then 08.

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
| Trigger heap (per market) | `nwheap__` | `["heap", market u8]` | `64 + 52 * cap + tail` (30,588 at 587, 30,624 with its 36-byte tail; 856,140 at 16,463, two entries a seat of 8,192 seats; 3,587,596 at 68,991, two a seat of 34,492) | 01 | rollup |
| Custody meter | `nwmeter_` | `["meter"]` | 88 | 02 | rollup |
| House registry | `nwhouse_` | `["house"]` | 280 | 02 | rollup |
| Maker budget (per seat) | `nwbudget` | `["budget", seat u32 LE]` | 128 | 02 | rollup |
| MarketExt (per market) | `nwmktext` | `["market-ext", id u8]` | 256 | 05 | rollup |
| Risk page (7) | `nwrisk__` | `["risk", page u8]` | 800 (32 + 8 * 96) | 05 | rollup |
| Stats4 | `nwstats4` | `["stats4"]` | 928 | 06 with 05 | rollup |
| Vault | `nwvault_` | `["vault"]` | 5,376 | 04 | rollup |
| Inbox cursor | `nwcursor` | `["inbox-cursor"]` | 88 | 03 | rollup |
| Claim book | `nwclaimb` | `["claim-book"]` | `24 + 48 * entries` (393,240 at 8,192 entries) | 03 (3.4) | rollup |
| Inbox | `nwinbox_` | `["inbox"]` | 6,368 | 03 | base chain |
| Deposit authority | none | `["deposit-authority"]` | none | 03 | base chain |

Retired at activation: old trigger book `["trigger", id]`, old `["stats"]`, `["layout-scan"]`. All eight-byte tags are pairwise distinct (a test asserts it).

## 4. Gate bits, error ranges, constants

### Gate bits (`Root4.gates`, u32 at offset 32; owner: 06 section 3.2)

| Bit | Name | Enables |
| --- | --- | --- |
| 0 | `core4` | everything not listed below; set and cleared by `set_features_v4` |
| 1 | `new_claims` | any instruction that claims a pool slot |
| 2 | `attached_exits` | exits attached to orders or positions |
| 3 | `new_funding` | the funding clock of 05 6.9 for every market with an extension; with bit 9, `attach_market_ext_v4` and `update_market_ext_v4`. The design named it `stop_entries`; stop entries are not built (07 3.4.2) |
| 4 | `isolated_margin` | opening an isolated position or funding a bucket |
| 5 | unused | reserved, zero; shared budgets are bit 7 |
| 6 | `vault` | `vault_init_v4`, `vault_request_deposit_v4` |
| 7 | `shared_budget` | `enable_shared_budget_v4`, `place_shared_order_v4` |
| 8 | `inbox_credit` | `inbox_credit_v4`, `inbox_claim_v4`, `credit_claim_v4` |
| 9 | `sessions` | as built: closing a stock or metal market (05 7.8) |
| 10 to 13 | `sizing`, `group_caps`, `profit_wait`, `house_first` | the loss bounds (08, 06 3.2) |
| 14 | `wind_down` | `start_wind_down_v4`, the start of the dead-feed wind-down (05 7.9); its settlements, `settle_wound_down_v4` and `settle_wound_down_range_v4`, read the market's own record, not the bit |
| 15 | `group_wait` | the profit wait of bit 12 scoped by market group (08 4.2); needs bits 10 to 12, and opens only while no profit waits across the exchange (`GroupWaitUnsettled`) |
| 16 to 31 | reserved | must be zero |

A clear bit refuses with `FeatureGateClosed` (194). Clearing an optional bit never blocks a cancel, reduce, fire, reap, withdraw, release or liquidation.

### Error ranges (owner: 06 section 12.3)

| Range | Owner | Range | Owner |
| --- | --- | --- | --- |
| 13, 82 to 87, 94, 150, 156, 175, 176 | existing | 250 to 264 as built | 04 vault and 02 shared budget (06 12.3) |
| 182 to 228 | 06 (carried table) | 271 to 295 | 05 markets |
| 229 to 239 | 02 money (229 to 237 assigned, 238 and 239 spare) | 296 to 313 | 06 cutover |
| 240 to 250 | 03 deposits | 314 to 324 | 01 seats and pool (none assigned: 314 to 316 are the wind-down's, 317 to 324 spare) |
| | | 314 to 316 | the dead-feed wind-down of 05 7.9: 314 `WindDownEarly`, 315 `WindDownState`, 316 `WindDownPrice` (06 12.3) |
| 220 to 234 as built | 05 funding and sessions (220 to 226 assigned, 06 12.3) | 325 to 327 | 07 orders (as built 326 `MarginRiseWhilePaused` and 327 `MarginRiseNotDue`, both of `update_market_v4`, 05 5.3; `CancelLimitInvalid` is 201, not 327; 325 unused) |
| | | 328 to 340 | unassigned (as built 328 `MarginRiseNeedsExt` of `update_market_v4`, 05 5.3, and 331 `DepositClaimEmpty`; 332 retired, never reassigned) |
| | | 380 to 382 | 03 deposit claims: 380 `ClaimBookFull`, 381 `ClaimBookCorrupt`, 382 `ClaimBookInUse` |
| | | 410, 430 | 08 group wait: 410 `GroupWaitUnsettled` (4.2), 430 `GroupChangeUnsettled` (2.4) |

### Constants with their owner

| Constant | Value | Owner |
| --- | --- | --- |
| Sidecar prefix / row / bucket stride | 96 / 128 / 24 bytes | 01 |
| Home pages, `home_page(seat)` | 8, `1 + seat mod 8` | 01 |
| Pool page launch size, max slots | 4,400, `MAX_PAGE_SLOTS` 32,768 | 01 |
| `POOL_RESERVE` | 64 slots per page (Root4 `pool_reserve`, immutable) | 01 |
| Protection places per market slot | 2 (claimed with the slot, `records + 2 <= cap`) | 01 |
| Heap entry, default cap, max cap | 32 bytes, 587, 8,192 as proposed; as built 52 bytes an entry with its five ids, created at 195 and grown 196 a step to at most 68,991 (`HEAP_MAX_ENTRIES`, two a seat of 34,492) | 01 |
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
| `MARGIN_RISE_NOTICE`, the notice a rise of maintenance takes | 86,400 s | 05 5.3 |
| `SEATS_PER_CALL`, `TRIGGERS_PER_CALL` | 256, 32 (migration batches) | 06 |
| `CANCEL_ALL_MAX`, `MAX_OPEN_ORDERS`, `SHARED_MAX_ORDERS` | 32, 32, 56 | 07, 07, 02 |
| Order flags stored | bit 0 ask, bit 1 attached, bit 2 shared budget (house seat only); bit 3 and above reserved | 07 |
| Scratch total of a 32-maker placement | 22,432 bytes of 32,768 (assertion ceiling 24,576) | 01 14.4 |

## 5. Worst-case transactions

W counts writable accounts including the fee payer, Keys counts every account key including the program. Loaded bytes are the owner files' own figures: ledger and sidecar at 34,492 seats, eight pool pages at 4,400 slots (4,506,624 bytes) at launch and at 32,768 slots (33,555,456 bytes) at maximum, the trigger heap at 587 (30,588) and at 68,991 (3,587,596) entries, the most, two a seat of 34,492 (it was 8,192 entries, 426,048 bytes, which held only 4,096 seats; each maximum below rose by 3,161,548 with it, the largest now 52,216,784, 78 percent of 67,108,864). Compute is not measured.

| Instruction | File | W | Keys | Loaded at launch | Loaded at maximum |
| --- | --- | --- | --- | --- | --- |
| `fire_triggers_v4` | 01 | 18 | 28 | 19,605,744 | 52,211,584 |
| `set_trigger_v4` | 01 | 5 | 11 | 15,501,368 | 22,689,480 |
| `cancel_trigger_v4` | 01 | 6 | 9 | 15,500,312 | 22,688,424 |
| `replace_trigger_v4`, `list_exits_v4`, `cancel_exits_v4` | 01, 07 | as built, file 06 11.4 | 29 | those of `set_trigger_v4` as built and the market's extension, 256 | the same |
| `reap_exits_v4` | 01 | 5 | 9 | 15,495,712 | 22,683,824 |
| `audit_heap_v4` | 01 | 1 | up to 11 | heap and up to eight pages: 4,537,212 | 37,143,052 |
| `add_pool_page_v4`, `grow_pool_page_v4`, `add_heap_v4`, `grow_heap_v4` | 01 | 4 | 8, 7, 8, 7 | small | n/a |
| `withdraw_v4`, `withdraw_by_key_v4` | 02 | 7 | 22 | 16,039,158 | 23,301,366 |
| `liquidate_v4` (3 pages, heap) | 02 | 13 | 22 | 16,765,072 | 31,215,392 |
| `liquidate_range_v4` (8 pages, heap) | 02 | 18 | 27 | 19,581,712 | 52,187,552 |
| `backstop_reduce_v4` (8 pages, heap) | 02 | up to 18 | up to 27 | 19,605,568 | 52,211,408 |
| `cover_shortfall_v4`, `cover_shortfall_range_v4` | 02 | 4 | 15 | not stated by the owner (ledger and sidecar alone are 14,900,688) | n/a |
| `reconcile_scan_v4` | 02 | 3 | 14 | 14,907,228 | unchanged |
| `reconcile_apply_v4` | 02 | 11 | 15 | 10,488,636 | unchanged |
| `inbox_credit_v4` (8 views) | 03 | 13 | 17 | 14,946,932 | n/a |
| `deposit_v4` | 03 | 7 (8 with a separate payer) | 12 | 14,906,814 | n/a |
| `vault_close_epoch_v4`, `vault_bootstrap_v4`, `vault_request_deposit_v4` | 04 | 3 | 15 | 15,475,844 | 19,106,948 |
| `vault_claim_v4` | 04 | 3 (4 with the pool on) | 7 | 14,906,916 | n/a |
| `create_market_v4` | 05 | 14 | 18 | under 0.2 MB (no pool page) | n/a |
| `set_session_v4`, `sync_price_v4` | 05 | 6, 4 | 10 | under 0.2 MB | n/a |
| `convert_triggers_v4` (migration) | 06 | 12 | 18 | 26,613,880 | 56,058,172 |
| `convert_seats_v4`, `verify_v4` seats | 06 | 3, 2 | 7, 11 | 14,902,116, 15,597,564 | n/a, 19,228,668 |
| `count_v4` seats, records | 06 | 2 | 8, 7 | 10,618,364, 17,661,340 | unchanged |
| `convert_globals_v4`, `verify_v4` globals | 06 | 17, 2 | 23 | 15,604,164 | 19,235,268 |
| `init_root4_v4` | 06 | 16 | 19 | under 0.1 MB | n/a |
| `place_order_v4` (8 pages, budget) | 07 | 18 | 29 (28 without a budget) | 19,610,552 | 52,216,392 |
| `vault_place_v4` (8 pages) | 07 | 17 | 28 | 19,610,944 | 52,216,784 |
| `cancel_order_v4`, `cancel_all_v4` | 07 | 7 | 11 | 15,631,632 | 22,819,744 |
| `vault_cancel_v4` | 07 | 6 | 11 | 15,632,152 | 22,820,264 |
| `sync_view_v4` | 07 | 2 | 13 | 15,632,688 | 22,820,800 |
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
| Compute per transaction | 1,400,000 units | as built, 1,325,233 measured (`place_order_v4` filling 15 makers at twelve positions, section 5.1, before an order's fills were bounded at 8); the costliest order under the bound is bounded by class (file 07 3.6): an isolated order with exits on a position that holds exits of its own is not certified, 1,357,781 on fill-heavy inputs and 1,416,826 on the loose removal-heavy bound, both to be measured before the fill count of 6 is frozen; every larger call measured is refused or split | measured, local rollup (5.1) |
| Packet, base chain | 1,232 bytes | all base-chain instructions under it (file 03 4) | derived |
| Packet, rollup | larger messages accepted | a call with two or more exits is 1,245 bytes and up (file 07 3.2); as built the largest sent is 1,590 bytes (5.1) | measured on the local rollup only (section 8.3) |

The 33-order apply step is about 500,000 compute units on top of matching, against about 1.4 million assumed (file 01 open point 3). The `freeze_v4` key count (14 at one market, three more per extra market) needs a lookup table above one market, which is why the migration covers exactly one market.

### 5.1 Measured on the local network

As built, measured by `make test-v4` and `make test-migration` on the local validator and rollup, with all eight pool pages named and the ledger at the seat count shown (the stories open about 100 to 150 seats, not the 34,492 of the tables above, so a per-seat cost is the figure to scale). "W" counts writable accounts with the fee payer, "bytes" is the legacy wire size, and "at twelve" is a seat holding a position on all twelve of its markets, eight of them in the pool. Every story asserts W at most 37 and loaded data under 64 MB.

| Call | Case | Compute | W | Bytes |
| --- | --- | --- | --- | --- |
| `place_order_v4` | a taker filling one maker, 25 seats | 92,545 | | |
| `place_order_v4` | the taker at 4, 8 and 12 positions (0, 4, 8 in the pool) | 148,751; 172,199; 195,495 | 17 | |
| `place_order_v4` | an isolated taker filling one maker | 174,622 | | |
| `place_order_v4` | filling at once with eight exits | 220,208 | 18 | 1,590 |
| `place_order_v4` | filling 16 makers at twelve, each order the maker's last on the market | 1,367,183 before the loss bounds; out of compute after (1,398,319 spent) | 17 | |
| `place_order_v4` | filling 15 makers at twelve, the step limit (`NEXT_LAYOUT_MAX_STEPS`) before a fill cost a step and a half | 1,325,233 | 17 | |
| `place_order_v4` | 32 makers at twelve, on an exchange set to 32 steps | out of compute at 1,400,000 before the bound below; with it the call fills 16 and stops at the step limit, 1,366,903 | 17 | |
| `place_order_v4` | reduce-only under a pause, walking 0, 16, 96 and 97 bids of makers at twelve | 258,777; 341,935; 757,256; 679,749 (the 97th ends the walk); as built the 97th's walk then removes the first ten it held back, to measure (`tests/v4/pool.ts`, file 07 3.6) | | |
| `vault_place_v4` | a bid of the bot that rests | 151,641 | | |
| `place_shared_order_v4` | a quote of the house seat that rests | 148,264 | | |
| `set_trigger_v4` | one stop loss; one in the pool | 110,875; 116,647 | | |
| `set_trigger_v4` | a take profit and a stop loss | 119,131 | | |
| `set_trigger_v4` | eight whole exits on an open position | 153,052 | 18 | 1,514 |
| `fire_triggers_v4` | one stop that fills; four that fill; four in the pool | 163,574; 285,582; 354,416 | | |
| `fire_triggers_v4` | one stop at twelve whose order fills 10 bids of makers at twelve, inline; in the pool (before a fired order's fills were bounded at 6) | 890,390; 968,781 (910,952; 989,343 with the loss bounds) | | |
| `fire_triggers_v4` | the same on a reduce-only market at its retry, inline; in the pool | 935,197; 1,015,324 (956,836; 1,035,737 with the loss bounds) | | |
| `fire_triggers_v4` | the worst pass: that stop in the pool, beside 4 retried take profits moved back and 8 stale stops of seats at twelve released | 1,152,987 (247,013 to spare); 1,173,746 (226,254 to spare) with the loss bounds | | |
| `fire_triggers_v4` | a stop that fills nothing goes to retry, the stop behind it fills | 186,766 | | |
| `fire_triggers_v4` | a price sync and a pass in one transaction | 211,009 | | |
| `fire_triggers_v4` | a stop at twelve in the pool fired into one-lot bids of ten makers at twelve, each bid carrying one of its seat's eight exits there: fills 5, two steps a fill | to measure (`tests/v4/pool.ts`), below 1,400,000 | | |
| `place_order_v4` | an order of the step bound into the same bids: fills 6 | to measure (`tests/v4/pool.ts`), below 1,400,000 | | |
| `fire_triggers_v4` | on a reduce-only market, a stop behind all 128 bids four flat seats may rest: an attempt that removes ten and fills nothing; the seventh, which fills behind the last 68 | to measure (`tests/v4/protection.ts` prints both) | | |
| `cancel_trigger_v4` | a stop loss | 106,936 | | |
| `list_exits_v4` | no exit; eight exits | to measure (`tests/v4/protection.ts` prints both) | | |
| `replace_trigger_v4` | the last of seven exits | to measure (`tests/v4/protection.ts`) | | |
| `cancel_exits_v4` | seven exits | to measure (`tests/v4/protection.ts`) | | |
| `reap_exits_v4` | a stop that protects its position; one that outlived it; a seat with no exit | 39,861; 44,490; 39,201 | 5 | |
| `liquidate_v4` | valuing a target at 4, 8 and 12 positions, taking nothing | 137,156; 147,922; 158,708 | | |
| `liquidate_v4` | inline; on a pool position; into the liquidator's pool (target at five) | 169,530; 169,961; 183,600 | | |
| `liquidate_range_v4` | nothing to take: 8, 16, 32 seats (7, 14, 28 at twelve) | 420,205; 712,494; 1,297,072 | 17 | |
| `liquidate_range_v4` | 16 seats, 14 at twelve, 4 takeovers | 935,938 | 17 | |
| `liquidate_range_v4` | 32 seats with 4 takeovers; 64 seats | out of compute at 1,400,000 before the range metered itself | | |
| `liquidate_range_v4`, metered | 64 seats asked from seat 44, 40 at twelve: three calls, each ending where its budget ends (35, 19 and 10 seats) | 973,552; 956,119; 563,413 | 17 | |
| `liquidate_range_v4`, metered | the same with four takeovers in the last call | 973,552; 956,119; 792,933 | 17 | |
| `liquidate_range_v4`, metered | the costliest call of a keeper pass over 34 perp markets, 167 seats in use | 990,853; 1,009,550 (two runs) | 17 | |
| `liquidate_accounts_v4` | one seat, under maintenance on another market than the call's: named, nothing taken | 128,295 | 17 | |
| `liquidate_accounts_v4` | the same seat on its own market: one takeover | 179,707 | 17 | |
| `liquidate_accounts_v4`, metered | the costliest call of an account-wide pass over the 2,048-seat table, 167 seats in use, 34 perp markets: 42 calls | 631,029 | 17 | |
| `liquidate_accounts_v4`, metered | the costliest call of an account-wide pass over a full table, 2,048 seats in use, 1,874 at twelve positions, 34 perp markets: 124 calls of 16.5 seats (`make test-keeper-pass`) | 638,065 | 17 | |
| `liquidate_accounts_v4`, metered | one call over the 1,875 seats no one holds at the top of the table, all reached: at most 144 a seat with the call's own work, against `RANGE_SKIP_UNITS` 400 | 270,462 | 17 | |
| `release_empty_seats_v4` | one call over the 2,048-seat table | 576,290 | 3 | |
| `withdraw_v4` | 4, 8 and 12 positions (0, 4, 8 in the pool), with the meter and the cursor | 98,329; 106,784; 115,220 | | |
| `reconcile_scan_v4` | one call over the whole table of 2,048 seats, 166 open | 105,167 | 12 | 839 |
| `reconcile_apply_v4` | not reached: the scan found nothing beyond what seats owe | | | |
| `inbox_credit_v4` | 1 record; 3 records | 33,725; 44,985 (about 5,600 a record, so about 73,000 for the most of 8, derived) | 5 | 408; 442 |
| `update_funding_v4` | with the extension, seconds behind | 35,657 to 36,221 | | |
| `freeze_v4`; `abort_migration_v4` | the costliest call of each (`make test-migration`, on the order book story's set-up, 2,048 seats) | 52,509; 17,513 | 6; 2 | 442; 211 |
| `clear_triggers_v4`; `migrate_root_v4` | | 36,816; 141,819 | 3; 7 | 278; 1,102 |
| `migrate_risk_page_v4`; `migrate_pool_page_v4` | | 37,377; 57,761 | 5; 6 | 344; 413 |
| `migrate_sidecar_v4`; `migrate_heap_v4`; `migrate_market_ext_v4` | | 67,422; 53,791; 58,081 | 7; 7; 7 | 739; 443; 497 |
| `count_seats_v4`; `migrate_meter_v4`; `activate_layout_v4` | `count_seats_v4` at 512 seats a call, each seat's principal written | 312,078; 49,741; 58,343 | 6; 6; 2 | 477; 450; 475 |
| `close_moved_account_v4` | after an abort, the costliest of eight kinds, sealed ones with their permission | 32,622 | 5 | 378 |
| The same steps on a ledger of 8,192 seats (`make test-migration-8192`, 3 to 4 minutes) | freeze; abort; clear; root; risk page; pool page; sidecar; heap; extension; census at 512 seats a call; meter; switch; close after the abort | 52,509; 17,513; 36,821; 141,819; 37,377; 57,761; 70,567; 53,791; 58,081; 312,215; 49,741; 58,343; 32,622 | as above | as above |
| `set_features_v4` to `attached_exits`; `fire_triggers_v4` over a heap of 16,463 entries | after that switch, two perps, nothing due | 15,918; 104,759 | 2; 18 | 248; 872 |
| `deposit_v4`, `open_trader_v4`, `close_trader_v4` | | 31,827; 39,201; 47,890 (53,337 with the pool) | | |
| `publish_pool_supply_v4` | eight pages | 34,309 | | |

What this changes, as built:

- **A call on the next layout has at most `NEXT_LAYOUT_MAX_STEPS` = 15 steps**, whatever the exchange's `max_steps` (up to 32) allows (`Exchange::steps_per_call`, which `market::env` reads; the current layout is unchanged), and an order fills at most 6 of them (next point). A call that meets more ends with `remainderCancelledStepLimit`, as at any step limit. Thirty-two makers at twelve ran out of compute, so a larger bound made a large order fail whole instead of filling part; sixteen fills took 1,367,183 before the loss bounds were built and ran out of compute after (1,398,319 spent when it stopped), so the step bound is fifteen, and it is not raised without measuring again. Test: `a_next_layout_call_takes_at_most_fifteen_steps_whatever_the_exchange_allows`, which asserts the 15 steps; the pool story sends an order across the makers on an exchange set to more steps and sees 6 fills (`ORDER_FILLS`, `tests/v4/pool.ts`).
- **Work the 16-fill figure did not carry costs steps, and a walk shares them.** `place_shared_order_v4`'s walk is metered the same way, 12 skips a step within `MAX_SKIPS` 96, though as a post-only quote it fills nothing as it places. `place_order_v4` and `vault_place_v4` give up 1 step on a market with an extension and 2 for every order, whatever its class, the most attached exits or a reduce-only order need (`Exchange::place_steps`), so every order on a market has one bound, 13 steps or 12; every fill costs two steps, its walk and the arms of the maker's exits charged whether or not the maker's order carries any (`WALK_UNITS` 12 of a 12-unit step), so either bound is 6 fills, a count that stays provisional until the class certificate of file 07 3.6 is measured; and under a stop 12 skips cost a step (`SKIPS_PER_STEP`). The unit table, the certificate and its inputs, the classes it covers (the place class with exits is not certified) and the measurements that decide the count are file 07 3.6. A fired order shares its 10 steps the same way: a fill two steps, a removal a step, a skip a twelfth, a held-back order a quarter, so it fills at most 5 and passes up to 76 orders it cannot fill and still fills behind them (file 01 12.4). Any reduce-only order whose budget ends on such orders removes the same first ten, whatever placed it (file 01 12.5a). A pass does at most 12 releases, promotions, unmatched records and parks together, about 15,350 units each ((1,152,987 - 968,781) / 12) and more at depth; it finds the order an exit rides on by a binary search and reads no side. A pass of one fire is the one certified, so the crank asks for one.
- **A liquidation range meters itself on the next layout.** Before it reads each seat `liquidate_range_v4` counts the seat's cost against a budget of `RANGE_SEAT_UNITS` 900,000 (`seat_cost`, `instructions/trading.rs`: `RANGE_PASS_UNITS` 2,000 for a seat it passes over, `RANGE_VALUE_UNITS` 10,000 and `RANGE_MARKET_UNITS` 3,400 a market for a seat it values; the program forbids unsafe code and so cannot read the compute left), ends where the next seat would not fit, and returns that seat as `order_seq` (`next_start`). The keeper sends it with the full 1,400,000 units and follows each range from there (`restOfRange`), so no call runs out of compute and nothing is halved; up to 500,000 units stay for takeovers, four at about 56,000 each. Measured: 64 seats asked from seat 44, 40 at twelve, ran as calls of 35, 19 and 10 seats costing 973,552, 956,119 and 563,413 (792,933 with four takeovers in the last). Before this, 32 seats at twelve ran out of compute and the keeper halved its ranges down to one seat. A failed range changes nothing. The account-wide call (`liquidate_accounts_v4`, file 02 10.8) meters itself against the same budget by what it reads of each seat (`work_cost`): `RANGE_SKIP_UNITS` 400 for a reserved seat, the liquidator's own or one that is not open, of which it reads nothing past its open flag (measured at most 144 a seat over 1,875 seats no one holds, the call's own work included), `RANGE_PASS_UNITS` for an open seat with no position, and `seat_cost` of its markets for a seat it values; each attempt on a candidate market is counted once more.
- **Not measured on the local network**: the reconcile scan over 4,096 open seats (one call over the 2,048-seat table took 105,167, so a full one is far under the limit, but the cost per open seat is not separated) and its apply, a vault close with a full table of 64 (no story reaches an epoch past its cutoff), an inbox credit of the most of 8 records, `update_funding_v4` with a long catch-up (the clock would have to lag hours), and a liquidation of an isolated bucket (no story makes one). Section 8.2 items 15 and 16 stay open for these.
- **No SBF stack frame warning** in the program's own code on this build; the 16 warnings the build prints are all in third-party crates (`crypto_common` and `hybrid_array`).

The bots' bounds, derived from the table above (each is a setting; the default is the conservative figure):

- **Liquidation range on the next layout (`sweepRangeSeats`, `ops/upkeep.ts`).** Each perp market's trader seats are split once into `ORDER_KEYS` (4) ranges of `ceil((capacity - 2) / 4)` seats, sent four at a time, one on each order key, each followed from where its call ended; `KEEPER_RANGE` is not read there.
- **The pass on the next layout, measured (`tests/v4/bots.ts`).** 34 perp markets, 167 of 2,048 seats in use: 337 range calls, none halved, the costliest 990,853 and 1,009,550 units in two runs, 113 to 125 ms a call one after another, 40.1 to 43.9 s with the funding settles and trigger passes; at four calls in flight the liquidation part is about `337 * 0.125 / 4 = 10.5` s. A range of 512 seats that are mostly closed still costs two calls (`512 * 2,000` is over the budget), which is most of those 337. The bound: calls a pass `= sum over markets and ranges of ceil(cost of the range / 900,000)`, a seat at twelve about 50,800 by the model, and time `= calls * 0.125 / (4 * keepers)` s. At 2,048 seats in use, all at twelve, on the eleven launch perps: `ceil(512 * 50,800 / 900,000) = 29` calls a range, `29 * 4 * 11 = 1,276` calls, about 40 s for one keeper. That does not fit the 3 price steps the sizing check assumes (file 08 2.2; at `min_publish_gap` 1 s, 3 s), so on the next layout the keeper sends the account-wide sweep instead (next point).
- **The account-wide pass, measured (`tests/v4/bots.ts`, `make test-keeper-pass`).** `liquidate_accounts_v4` (file 02 10.8) values each seat once for all its markets, so a pass costs one walk of the table, not one a market. Over the story's table (34 perp markets, 167 of 2,048 seats in use) a pass was 42 calls where the sweep per market sent 337, the costliest 631,029 units, 113 ms a call, about 1.2 s at four in flight. Over a full table (`make test-keeper-pass`: every seat of the 2,048 in use, 1,874 of them new at twelve positions, four in their own slots and eight in the pool, on twelve perp markets of the 34 the exchange holds): **one keeper, four calls in flight, 124 calls in 4.75 s to 4.81 s** over two runs, 16.5 seats a call, 153 ms to 155 ms a call, the costliest 638,065 units; **two keepers splitting the table by seat range (`KEEPER_SHARD` 0/2 and 1/2), 60 and 63 calls in 2.05 s to 2.34 s**. Filling the table took 247 s and 331 s. One keeper therefore reaches about 1,280 seats at twelve positions within the 3 s of `keeper_steps` 3, and a full table of 2,048 does not fit one keeper: it needs two (file 08 2.2, `docs/LAUNCH.md`). The figures are an upper bound for the launch in one part: every call reads the row of every perp market, 34 here against the launch's eleven. A seat holds at most twelve positions, so twelve markets is the most a seat can be valued over. Calls end at about 16.5 seats because the budget of 900,000 charges a seat at twelve 50,800 while valuing it from the rows costs about 32,000 to 39,000 measured; the costliest call used 638,065 of the 1,400,000 a transaction may. A budget for this call measured from its own cost would carry about twice the seats a call and bring one keeper near 2.5 s; it is not built, and needs its own measurement with the takeovers' share kept.
- **Liquidation range on the current layout (`KEEPER_RANGE`, 64, the ceiling; `ops/keeper-pass.ts`).** The ranges with nothing to take fit a line: 8, 16 and 32 seats (7, 14 and 28 of them at twelve markets) cost 420,205, 712,494 and 1,297,072, so `(1,297,072 - 420,205) / (32 - 8) = 36,536` units a seat over a base of `420,205 - 8 * 36,536 = 127,917`; 16 seats with 4 takeovers cost 935,938, so `(935,938 - 712,494) / 4 = 55,861` a takeover. The keeper's range call has the 400,000 units of `extend_compute`, so on seats at twelve it fits `floor((400,000 - 127,917) / 36,536) = 7` seats with no takeover, `floor((272,083 - 2 * 55,861) / 36,536) = 4` with two, and `floor((272,083 - 4 * 55,861) / 36,536) = 1` with the four a call may make. A range that runs out is sent again in halves within the pass, and the next pass starts at half the smallest range that ran out (64, 32, 16 and 8 failing gives 4), so a dense table costs the halving once, not every pass; the size doubles again after 30 clean passes.
- **The pass (`KEEPER_PASS_SECONDS`, two thirds of the pass's deadline).** The deadline is the more of 180 s and 2 s for each round of four parallel ranges on each perp market, at most 3,600 s (`passDeadlineSeconds`; a round measured about 0.83 s). At 2,048 seats and eleven perps that is `2 * ceil(2,048 / (4 * 64)) * 11 = 176`, so 180 s and a 120 s budget with ranges of 64, and `2 * ceil(2,048 / (4 * 8)) * 11 = 1,408` s and a 938 s budget with ranges of 8. Past the budget the liquidation step stops at a market and seat, and the next pass starts there, so no market waits behind the others; the reconcile and the covers keep the last third. At ranges of 8 a full pass is about `64 * 11 * 0.83 = 584` s of round trips: one keeper does not visit every seat of eleven populated markets within a few price steps at that size, and more keepers over parts of the table are the way to shorten it.
- **Reconcile scan (`KEEPER_SCAN_SEATS`, 2,048).** One scan over the 2,048-seat table with 166 open seats took 105,167 units. Counting all of it against the open seats, `105,167 / 166 = 634` a seat, 2,048 open seats would take about 1,298,000, under the 1,400,000 a transaction may use, and 4,096 would not; a scan that runs out is sent again at half. A pass sends at most `ceil(capacity / (scan / 8)) + pages + 1` meter calls (19 at 4,096 seats and eleven perps on two pages); the sweep's cursor is on chain, so the next pass resumes it.
- **Reaps** stay at seven a transaction (`REAPS_PER_TRANSACTION`): `7 * 44,490 = 311,430` units at the costliest reap measured, and the keeper asks `MAX_COMPUTE_UNITS`; the bound of a reap that releases eight armed stale records of a pooled list at the deepest heap is 129,433 (derived and estimated, to measure), so seven are 906,031 of the 1,400,000. **Funding**: the crank settles each finished perp once a minute, one `update_funding_v4` (36,221 at most) a transaction. **Pool supply**: one `publish_pool_supply_v4` (34,309) a release cadence, 600 s.
- **Crank reopening grace (`CRANK_REOPEN_GRACE`, 1,800 s).** A gap at an open dislocates the market at the first print past `max_move_bps`, a same-side print at least `min_publish_gap` later settles it for `settle_window` (900 s at launch), and the first sync at or after the window's end turns it healthy (7.8 of file 05). `2 * 900` leaves room for a second gap inside the first window, which returns to settling until that window ends.
- **Session bot (`SESSIONS_EVERY` 15 s, `SESSIONS_ALERT_AFTER` 120 s).** A close or an open lands within a round of the calendar's minute; `set_session_v4` was not measured, and its work is constant (file 05, 8). A disagreement is alerted after eight rounds.
- **Float floor (`KEEPER_FLOAT_FLOOR_LAMPORTS`)** has no default: how fast views and ledger growth spend the float is not measured.
- **Release sweep on the next layout (`RELEASE_EVERY_MS` 600 s, `RELEASE_RANGE`).** The keeper sends `release_empty_seats_v4` over the table as it sends `release_empty_seats` on the current layout, since the next layout's ledger does not grow and a seat emptied by a liquidation or a cover stays taken until it is released; a withdrawal that empties a seat still releases it itself. Its cost was not measured on the next layout.
- **The keeper's health file** carries `signerLamports`, its signer's balance on the rollup, and `lastPassSeconds`, how long its last pass took, beside the duties, and for each wound-down market `settleSeatsLeft`, the seats of its run it has still to settle with `settle_wound_down_range_v4` (file 05 7.9); `lastPassSeconds` is the figure to hold against `keeper_steps` (file 08 2.2). **The crank's** carries each source's outcome, failing rounds and retry (`sources`), and each market's `fundingFailures`. **The session bot** reads `SESSIONS_OVERRIDE_FILE` at its start and whenever it changes (file 05 7.8).
- **Seats a wound-down market's range settlement passes over (`ops/keeper-wind-down.ts`).** `settle_wound_down_range_v4` passes over a seat whose own numbers it refuses and returns those seats in its return data (file 05 7.9). The keeper reads them from each range it sends and keeps them per market, so the range is not sent again for them and its walk goes on: the market's settlement is done but for those seats. Each pass it then sends every passed-over seat `settle_wound_down_v4` once, which is refused with the refusal's name; it logs the name when it is new for the seat, and drops a seat whose settlement alone lands. While any stands it prints `ALERT market <id> is wound down, but its range settlement passed over ...`, naming the seats and what each was refused with, again every three minutes, and a `RECOVERED` line once the last is settled; the alert holds back the ping. A range whose return data cannot be read (the transaction or its whole log is not shown) counts every seat of it as passed over, so each is settled alone. The health file carries, beside `settleSeatsLeft`, `settlePassedOver`: how many seats stand passed over (`count`) and the first eight (`first`).
- **Rollup fees (`ROLLUP_SPEND_ALERT_PER_HOUR`, lamports, unset: any spend alerts).** The bots skip preflight on the rollup and send again every round, which is sound only while the rollup charges nothing for their calls, so each bot checks it: the crank, the keeper, the session bot and the inbox crediting bot read their fee payer's balance on the rollup each round through one helper (`rollupFees`, `ops/upkeep.ts`), the crank on its health cadence (5 s) since its rounds come several a second. Each health file carries `rollupFees`: `lamports` as last read, `spentLamports` since the bot started, `spentLastHourLamports` and `alerting`; every fall of the balance counts as spent. An `ALERT` stands for an hour after the balance falls at all between two reads with only calls meant to be free sent between them, whatever the setting (every rollup call is meant to be free: the exchange pays every rent there; the one paid send is the inbox crediting bot's refund on Solana, whose fee may show in the rollup's copy of its key, and a fall across one does not count here), and while the last hour's spend is over the setting; a `RECOVERED` line when neither holds. Either holds back the ping. A read is given 10 s; a read that fails is said once until one works, and changes nothing. What the rollup charges, if anything, is not measured.
- **Inbox crediting bot (`ops/inbox-credit.ts`; `INBOX_CREDIT_EVERY` 2 s, `INBOX_CREDIT_ALERT_AFTER` 300 s, `INBOX_MARK_ALERT_AFTER` 21,600 s, `INBOX_CREDIT_DEADLINE` 60 s).** A round sends at most one rollup call, an `inbox_credit_v4` over up to `MAX_CREDITS_PER_CALL` (8) records, about 73,000 units at the most (derived from 33,725 and 44,985 above), or one `inbox_claim_v4`, which names the claim book (03 3.4), and at most one `refund_deposit` on Solana; a round whose send landed is followed at once, so a backlog of `n` records is credited in about `ceil(n / 8)` calls back to back. A record reaches a seat about `FINAL_SECONDS` (60) after its deposit, plus the inbox admin's mark, plus a round. The mark is the multisig's and is watched apart: the oldest record still unmarked is an `ALERT` `INBOX_MARK_ALERT_AFTER` (21,600 s) after its deposit, on the rollup clock, and a record the bot has read marked for credit is an `ALERT` 300 s after that read while it is still not credited. A failed credit is sent again at half its size, down to one record, which is then claimed, so a record whose credit keeps failing holds up the queue for at most four failed rounds (8, 4, 2, 1) and the claim; a claim the program refuses leaves the record in the queue and the alert names it; a failed refund is tried again after `REFUND_RETRY_MS` (60 s) and holds up nothing else, and the refunds of one record failing for 300 s are an `ALERT` naming `ACTION=inbox-refund`. Failed reads and sends back off doubling up to 60 s. Its health file (`INBOX_CREDIT_HEALTH_FILE`) carries `inbox`: `waiting`, `oldestWaitingSeconds` on the rollup clock, `waitingOn`, `markWaitSeconds` (the oldest unmarked record's age on the rollup clock), `occupancy` (the ring's records not yet released, an `ALERT` at 64, where the sweep policy sweeps), `refundFailing` (the oldest record whose refund keeps failing: its sequence number, depositor, seconds and error), `creditsSent`, `claimsMade`, `refundsSent`, `failures` and `alerting`, beside the duties `read`, `credit`, `claim` and `refund`, and `claimBook`, the book's `count`, capacity and free mark-budget slots, with an `ALERT` at 75 percent occupancy and when the book is missing while the route is open (file 03 5.9).

## 6. Storage and rent budget

All figures are lamports in the rollup, `(length + 60) * 32`, derived. They cover new accounts only; the ledger, the exchange and the existing market, book, tape and price accounts of SOL-PERP already exist. The pool page and the heap include their tails (file 01 4 and 7.1).

Per-account rents: Root4 10,112; Migration 20,352; meter 4,736; house 10,880; budget 6,016 each; MarketExt 10,112; risk page 27,520 (7 pages 192,640); Stats4 31,616; cursor 4,736; Vault 173,952; heap at cap 587 981,888 (cap 16,463, two entries a seat of 8,192 seats: 27,399,552, eleven perps 301,395,072; cap 68,991: 114,806,144); sidecar 8,393,600 at 2,048 seats and 141,284,224 at 34,492; pool page of 4,400 slots 18,028,416 (8 pages 144,227,328; each further 80 slots of one page 327,680). The claim book of the deposit inbox is 12,585,600 at 8,192 entries (03 3.4), returned by its close; it is made only for a network that opens the inbox route and is not in the totals below.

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
| No fill can increase exposure while a market is reduce-only, closed or paused, or its mark is stale. | In a reduce-only or closed market only reductions run; a paused market, or one whose mark is older than its `max_price_age`, takes no order at all. As built there is no reopening state and no stale funding clock (05 7.8): funding stops while a market is closed or paused, and it is a late crank, through the stale mark, that stops new exposure. | 07 R7, P8 to P10; 05 7.4, 7.6, 7.8 |
| One take profit and one stop loss per non-flat position are guaranteed wherever its places are held: the two places are claimed on the seat's home page with the market slot when the page has the room, no page check applies to setting them, and a heap of two entries per seat always has room for them. | The gate `attached_exits` must be set, the market must have a heap when the slot is claimed, and the mark must allow the call. A slot claimed while places were closed, or whose page could not give its places above the reserve, holds none until the seat's next order or takeover on the market claims them with the page's room: its exits are best effort meanwhile and can be refused. No order is refused for its places; an open can be refused with `PoolFull`, `PoolReserveOnly` or `PoolKindLimit` only when the home page cannot hold an overflow position's body; never for heap room. | 01 6.6 P1 to P7, 7.4, 9.1 to 9.4, 9.6; 07 3.4.1, 3.10 item 5 |
| An armed exit fires at its trigger. | Only when a keeper runs `fire_triggers_v4` (the contract has no on-chain scheduler), the market is not paused, a usable mark exists and the needed pages are named; a fire result is not stored, and an exit that cannot fill is marked unfillable and retried. | 01 12.4, 13 (waiting bound), 18 point 8; 06 3.2 |
| A liquidation always has a destination: a liquidator with the slot, else the insurance seat up to its room. | If the insurance seat cannot take (no room, collateral below zero, no valuation mark) the status is `NoDestination` and nothing changes; the market then goes reduce-only when insurance reaches its bound. A seat 1 loss is not absorbed automatically. | 02 10.2, 10.3, 10.5, 15.5 |
| A recorded shortfall is spread over the socialised-loss scan, and no atom is credited twice. | Withdrawals pause while any shortfall is recorded, any market oracle is unhealthy, or the insurance seat is in distress (`InsuranceDistress`, 235; as built not read, and 235 is `MarginModeLocked`, 02 13); they reopen after the unwind and recapitalisation. Collateral withdrawals and fee collection are held, not lost. | 02 4.6 item 1, 10.6, 10.7, 15.5 |
| A deposit through the route that ships (route T) credits your seat when `deposit_v4` returns. A record parked by the inbox route is refunded for the exact amount to the exact depositor. | The inbox route is off until its devnet experiments pass and gate bit 8 is set. A depositor with no view, a schema-0 view, a full seat table or a deposit below the seat minimum is parked, not credited. There is no unilateral exit for a record the rollup may already have credited. The base-chain payout of a withdrawal is the rollup operator's relay, outside this program. | 03 5.4, 6, 14, 16.6; E9 |
| A withdrawal is atomic in the program: the debit, the token transfer out and the meter write happen together or not at all. | A withdrawal is refused when the custody token account is below the amount (`UnsweptFunds`) until the sweep is acknowledged. | 03 6.3; 02 11 |
| The vault prices every deposit and withdrawal once per epoch at the vault seat's equity, with the arithmetic of the formal model. | At most 64 holders; a gated epoch returns all withdrawals when cash is short; no strike while a held market is closed or reopening (an impaired close returns everything after 24 hours); the table is public; the vault launches closed and only with its gate set. | 04 R10a, 15; 02 4.7 |
| Trades by the house maker and the vault bot carry a shared budget only on the house seat; a shared order is clipped so the seat's initial margin holds on every fill. | The maker must keep its budget funded; a budget stop ends a call with the fills so far (status 8), and 66 quotes exceed the 56-order shared budget. | 07 R5, 3.6; 02 6 |
| The migration is all or nothing until activation: an abort restores the old state exactly and activation cannot pass after an abort began. | The exchange is unavailable between the freeze and activation (the measured duration decides how long). After activation only forward repair applies. | 06 9.1, 9.4, 14.2 |
| A seat is released only when it holds nothing. | A blocked or pinned seat (house, vault, escrow, seat 1) is never released; an owner can hold only the seat its view names. | 01 3.5, 3.6; 07 10.2, 10.4, O16 |

### 7.1 Fuzz targets and bounded proofs of orders, exits and the vault

Beside the tests, these check the engine over random sequences or over every value in a bound. The fuzz targets, the proofs and the model comparison are not part of `make gate`; the check that bounds the model comparison's cases is.

| Check | Run | What it holds | Source |
| --- | --- | --- | --- |
| `crates/engine/fuzz/fuzz_targets/orders.rs` | `make fuzz-orders` | Orders of every class, post-only, reduce-only, under a stop and as shared quotes of the house seat, against books of many seats on five markets with cross and isolated positions: money conserved to the atom across every seat, the fee and insurance seats included; each market as long as it is short, its open interest the sum of its longs; each book side sorted by price then time and the book never crossed; each seat's resting orders agreeing with its counts and within `max_open_orders`, its position within the cap; every order at most 8 fills, the uniform bound, and its fills, removals and the orders it passed or held back within its step budget, each charged as the walk charges it; under a stop every order it held back stays on the book; a refused order changes nothing; a reduce-only order never grows or flips its seat. Every market charges a taker fee and funding at its cap, and time moves by seconds or by up to eight hours between orders | 07 3.6, 11 |
| `crates/engine/fuzz/fuzz_targets/exits.rs` | `make fuzz-exits` | Exits set, replaced and cancelled by handle (the seat's own, another seat's, one released since), cancelled all, listed, carried by orders, fired by moves of the mark and reaped, with seats given back and taken by new owners: each heap passes its audit, holds as many entries as records and two places a seat; each page counts its live exit slots; a seat lists at most 8 exits a position, only its own, as they were set; a replacement leaves exactly the new exit; an entry that left a heap never comes back; every exit is followed by its id through the whole run, and each fired order that fills is traced by its taker receipt to the one exit that placed it, on its market and seat, armed before the pass and not cancelled, firing at most once a pass and never again before its retry time; a fired order fills at most `FIRED_ORDER_FILLS` makers and never grows its seat; a seat that lists an exit is not given back, and one given back keeps none | 01 12 |
| `crates/engine/tests/exits_kani.rs` | `make kani` | An exit record's body reads back exactly as written, every field over its whole range (6 s); a stored handle and the handle it names are one to one (under 1 s); in every region a key and its value are one to one, and of any two different entries put into the region of an empty heap, in either order, the heap's own comparison puts on top the one that fires first, the better price and at one price the earlier tie, with its key, tie and owner as put in (100 s, 3.8 GB). That proof covers two entries and the peek. Pop order over more entries is what `cargo test` checks in `crates/engine/tests/trigger_heap_orderings.rs`, in every region over keys that share a price and keys that do not: up to 7 entries in every insertion order, up to 6 with any one cancelled, up to 5 with inserts and pops mixed, every stored position audited after every call | 01 12 |
| `crates/engine/tests/pool_kani.rs` | `make kani` | An induction over pools of four slots. An empty pool of any capacity, limits and reserve is sound: its counters agree with its slots and its free list runs through exactly the free slots (2 s). From any sound pool and any handle released before, each operation leaves the pool sound and the handle released: a claim takes a slot that was not live and makes it live as the kind asked (106 s, 3.3 GB); a release succeeds exactly when the handle resolves, and the handle then resolves as neither kind (138 s, 2.4 GB); a handle resolves as at most one kind, `resolve_mut` agrees and nothing changes (16 s); a grow sets the capacity asked, and new limits or a reserve change nothing else (24 s); a refusal changes no byte, and a claim or release never reports corruption. So every sequence of any length keeps the pool sound and no released handle resolves again. Over arbitrary bytes, headers included, a claim never takes a live slot (3 s) and release, resolve, grow and claim never panic (8 s) | 01 4 |
| `crates/engine/tests/pool_supply_kani.rs` | `make kani` | Pools of three slots, most of them after up to two claims or releases at any capacity, kind limits and reserve: the open supply is exactly the ordinary claims a page grants, and privileged claims after them take exactly the rest (209 s, 5.3 GB); `admits` changes nothing, a yes holds in either order of the claims and a no is a claim refused with the privileged ones first (264 s, 5.7 GB); `admits_both` changes nothing and says yes exactly when the privileged position claims, then the ordinary ones, then the exit claims are all granted (219 s, 2.8 GB); a claim is marked as taken from the reserve exactly when the reserve paid for it, the mark answers only to its own handle and the release clears it (115 s, 2.8 GB); at any generation a reissue moves the claim one generation up with the same body, owner and counts and retires the old handle, and is refused at the top generation (109 s, 2.9 GB); at any generation a released handle never resolves again and the slot returns only under a new generation, or is retired at the top one (55 s, 2.9 GB); a live slot resolves through `resolve_owned` for its own seat and no other (57 s, 4.0 GB); every seat has exactly one home page among the pages (under 1 s) | 01 4 |
| `crates/engine/src/book.rs` (`proofs`) | `make kani` | On either side, over up to four orders sorted as `insert_index` keeps them (worst first and, within a price, newest first), the parent search finds an order exactly when a scan of the side does, for any price, sequence, seat and time (17 s, 0.6 GB) | 01 12 |
| `crates/engine/src/math.rs` (`proofs`) | `make kani` | `bps_ceil` over every `u128` amount and every bps is refused, as `MathOverflow`, exactly when the amount times the bps, rounded up, passes `u128` (5 s); below 2^32 atoms its share is the exact share rounded up, against the payer, by less than one atom (69 s): the checker relates the division to a product, and at 2^36 atoms it does not finish in five minutes. `credit_signed` of any amount to any balance lands exactly within the balance cap, or is refused (`BalanceCapExceeded` past the cap, `MathOverflow` past `i128`) and changes nothing; two credits that both land end where one credit of their sum does (under 1 s each). All at 0.3 GB | RULES 1, 12 |
| `crates/engine/src/margin.rs` (`proofs`) | `make kani` | `settle_slot` on any position at any funding index moves the checkpoint to the index and changes nothing but `quote`: as the index rises a long pays and a short receives, as it falls the reverse, a flat slot or an unmoved index pays nothing, settling again at the same index changes nothing, and a quote past `i64` is refused as `MathOverflow` and changes nothing (31 s, 0.4 GB). The amount settled is exactly `base * (index - checkpoint)`, with no rounding, for longs and for shorts below 2^32 lots at any checkpoint, index and quote (247 s and 270 s, 0.3 GB); the open interest cap allows at most 2^24, and over all of `i64` the checker does not finish in minutes. `apply_trade` of any lots either way at any price, in cross or isolated margin, on any position: `base` moves by the lots, `quote` and the money it lands in (collateral, or the bucket's cash) together move by exactly `price * lots`, a position back at zero leaves all of it in the money and `quote` at zero, nothing else changes, and a refusal is `MathOverflow` or `BalanceCapExceeded` (76 s, 0.8 GB) | RULES 6, 7, 12 |
| `crates/engine/src/orders.rs` (`proofs`) | `make kani` | `split_fee` of any fee at any insurance share, spot or perp: the fee seat part and the insurance part add up to the fee exactly, a spot fee gives insurance nothing, and nothing panics; a refusal is `MathOverflow` or `InvariantBroken` (3 s). At a share of at most 10,000 bps, no fee below 2^32 atoms is refused, and its insurance part is the share rounded down by less than one atom, the fee seat keeping the remainder (228 s). Both at 0.3 GB | RULES 5, 12a |
| `crates/engine/src/liquidation.rs` (`proofs`) | `make kani` | `pay_shortfall` of any debt within the balance cap, with any amount insurable and fee and insurance seats of any collateral within the cap, open or not: insurance pays first, up to the insurable amount and its collateral above zero, then the fee seat up to its collateral above zero; the two payments and the uncovered rest add up to the debt, each seat's collateral moves by exactly its payment, and the debtor ends at minus the uncovered rest (16 s, 0.4 GB) | RULES 8.5 |
| `crates/engine/tests/lean_vault.rs` | `make lean` | The vault against the Lean model over 2,000 random cases of up to 40 operations, each case at most 6 seals over at most 4 holders drawn from ids 0 to 15: the model re-prices every holder through every earlier seal, so its work grows as the holders to the power of the seals, and the bound keeps a run near 20 s | 04 |

Times are each proof alone, or beside one other, on a 10-core machine with 32 GB; the `pool_supply_kani.rs` times are from a full `make kani` run. The arithmetic proofs whose checker must relate two 128-bit products, or a product and a division, run on the kissat solver that ships with Kani (`#[kani::solver(kissat)]`); the default solver does not finish them in minutes. `make kani` runs two proofs at a time, and since a proof whose `kani::cover!` is never reached still reports success, it fails unless every proof has covers and reached each of them.

## 8. Consolidated open points

Grouped by who can close them. Each carries its recommendation and where it comes from (file, section).

### 8.1 Needs the owner's decision

1. **Custody cap stages and soak.** `CAP_PILOT`, `CAP_WIDENED`, `CAP_OPEN` and every soak length. Recommendation: pilot cap at the booked sum plus the surplus plus a small margin named at step 5; widen only after a week of clean audits (06 18.1; 02 7.2; 07 16.1).
2. **Maker access on the live market.** The invite list ends at activation; anyone can rest orders once `core4` opens, protected by the custody cap, margin, the 32-order limit and heap room. Recommendation: confirm it is intended before activation; otherwise keep the market reduce-only until an access rule exists (06 18.5; 07 3.10, 16.1).
3. **Heap room is the bound on positions.** Each market slot costs two pool slots and two heap places, so a launch heap of 587 holds 293 positions per market and a 294th open is refused. Recommendation: accept; the operator grows the heap before the custody cap is raised past what 293 positions can hold; raise the heap maximum before the seat table passes 4,096 holders of one market (01 18 points 1 and 9; 07 3.10 item 5, 16.2).
4. **Exit limits and fire results.** `exit_limit` default 8, range 2 to 63, one stop entry per position; fire results are not stored. Recommendation: as written (01 18 points 7 and 8).
5. **`OI_CAP_CEILING` 2^17 lots.** Every live cap and open interest must be at most 2^17 or the migration refuses. Recommendation: 2^17; lower a live cap before migrating if needed (02 15.2; 06 C9).
6. **Isolated margin on overflow positions and isolated stop entries are cut.** A seat cannot hold isolated positions in more than four markets. Recommendation: confirm the cut (02 15.7; 07 0.3).
7. **Backstop and insurance.** The admin key operates `backstop_reduce_v4` (designed, not built: file 08 5.3 says what happens instead); no keeper incentive; an insurance seat below zero holds withdrawals until topped up by hand (the weaker guarantee in section 7); per-market attribution of debts unchanged; strict initial margin for shared fills. Recommendation: as written (02 15.4 to 15.6, 15.8, 15.10).
8. **Deposit economics.** Flat user fee 0.05 USDC; ring capacity 128; no unilateral exit for an undecided record; the meter's `unswept` field stays reserved; a second checker for acknowledgments. Recommendation: as written, review after 100 real deposits (03 16.3 to 16.8).
9. **Vault policy.** Keep the withdrawal gate (not pro-rata); `floor` 100,000 atoms and bootstrap 1,000,000 atoms (as built at most `VAULT_BOOT_EQUITY_MAX` 10,000,000 atoms, locked for ever; working capital goes in as an allowlisted deposit request, 04 R5); placeholder caps (total 1,000 USDC, holder 400, minimum 50); mode 1 for the pilot; a public holder table; crypto markets only at first with a 24-hour impair grace. Recommendation: as written (04 15.1, 15.4 to 15.8).
10. **Market policy.** Ids of the ten new markets are the lowest free ids in table order; session authority is the admin plus one keeper key at Root4 offset 96; stock thresholds start at the stated defaults; closed-market funding stays suspended; `FUNDING_GRACE` and `close_age_max` 900 s; stock leverage 5x only with a sized `open_interest_cap`; the vault stays stricter than ordinary seats in a closed market; the reopening valuation branch stays; a leverage change grandfathers existing positions and resting orders. Recommendation: as written (05 14.1, 14.3 to 14.10).
11. **Cutover policy.** Wait for the old funding interval and settle it before the pause (F1); keep the new funding rule on (it cannot be gated; as built it is bit 3, off by default, 05 6.9); keep 56 market ids; the same-transaction rule for a cap change and a feature change is tooling, not program; the pool size at the freeze (one home page carries at most 2,168 migrated positions at launch size). Recommendation: as written (06 18.4, 18.6, 18.9 to 18.11).
12. **Order details.** A zero trigger expiry on a stop entry must be valid in file 01, or `expiry` must be required non-zero for stop entries (07 16.4); `InsufficientMargin` 24 for a too-small isolated fund with 191 kept for an empty bucket (07 16.5; 02 4.1). Recommendation: confirm both with the owner files as written.
13. **Core gate latch.** Settled: `core4` is not latched. `set_features_v4` sets and clears it like any bit, clearing it stops admission and never an exit, and `set_paused` stays the second stop (06 3.2).

### 8.2 Needs a measurement on the local network

14. **Compute.** `RESOLVE` 450, `CLAIM` and `RELEASE` 700, `HEAP_OP` 4,000; the 33-order apply (about 500,000); the fire pass; reap of 32; the valuation cache and one fill with a 56-position taker; a liquidation with three valuations; a worst `place_order_v4` of 32 fills (950,000 estimated); allocator high water under a 32-maker placement (22,432 bytes assumed). Recommendation: measure with all eight pages at maximum size, then lower `MAX_LIST_VISITS`, `max_heap_ops` or `max_visits` if the total passes 1.4 million (01 18 points 3 and 4; 02 15.1; 07 16.9). As built, measured on the local network (5.1): the worst place is 1,367,183 at 16 fills of makers at twelve positions, and the fills a call makes are bounded at 16 on the next layout because 32 passed 1.4 million; the worst fire pass is 1,152,987; the allocator high water is still not measured.
15. **Batch sizes.** `SCAN_SEATS_PER_CALL` 4,096 and `COVER_RANGE_MAX` 64 with every seat a debtor; `SEATS_PER_CALL` 256 and `TRIGGERS_PER_CALL` 32 at half of the measured limit; the frozen duration at 2,048 and at 34,492 seats (about 178 and 686 calls); about 440 pool grow calls to provision; `release_empty_seats_v4` at 2,048 seats per call (819,200 estimated; lower the constant to 1,024 if over 700,000) (02 15.3; 06 18.2, 18.3, R6, R7; 01 18.6; 07 16.6).
16. **Vault close compute** with 64 entries and a 56-position vault seat; lower the table capacity if it passes 700,000 units (04 15.2).
17. **House maker and vault bot quoting load.** 77 transactions per full refresh at 11 markets and 3 levels per side, each a single-writer slot. Recommendation: measure a resting-only place; quote two levels per side and refresh only markets whose mark moved if the sustained rate is too high (07 6, 16.7).
18. **Which new kinds are sealed** (pool page, heap, MarketExt, vault) and so need a permission account in the create calls; no limit is near (W 5 against 37) (01 18 point 10).

### 8.3 Needs a measurement on devnet

19. **Deposit inbox experiments E0 to E12:** does the rollup read a fresh base account and at what commitment, can the deposit authority sign the sweep, fees, freshness, skew (`FINAL_SECONDS` 60), the 8-view credit at 34,492 seats, sweep and restore, and the claim book at its largest (its size, rent and compute). Recommendation: launch route T only; switch route 1 on only when E1 and E4b pass and the preconditions hold (03 16.1, 16.2, 16.4, 14.1).
20. **Oracle freeze behaviour for stock feeds:** if the timestamp carries the Friday price forward with a fresh time, only a keeper close protects the market. Recommendation: do not open stock markets before the recorder's week of prices is read (05 14.2).
21. **Mark age at the vault strike:** twice the measured oracle publish interval, never above 120 s (04 15.3).
22. **Pool growth trigger:** the operator grows a page at 80 percent used, alarmed at 70; 16 growth calls at 56 markets (01 18 points 2 and 5).
23. **Oversize messages.** A call with two or more exits is 1,245 bytes and up and needs the hosted rollup to accept messages over 1,232 bytes (measured on the local rollup only). Recommendation: confirm on the hosted rollup; if refused, attaching a take profit and stop loss stays possible with `set_trigger_v4` (909 bytes) and `exits_len` on an order is limited to 1 (07 3.2, 16.3).

### 8.4 Unresolved inside the set

- The migrated tie uses `entry = seat * 2 + which` (two records per seat in the old trigger book, code `crates/engine/src/triggers.rs:96`). The old book's per-entry stride was not re-derived; the rehearsal checks the count of records per seat against the old book length (06 section 14).
- The compute figures of file 07 (950,000 for `place_order_v4`, 819,200 for `release_empty_seats_v4`) were estimates; both are now measured (5.1): `place_order_v4` up to 1,325,233 at the step limit, `release_empty_seats_v4` 576,290 over 2,048 seats, under 700,000, so `RELEASE_SEATS_PER_CALL` stays 2,048.
