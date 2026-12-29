# 06. Cutover, gates, the settings record and the instruction index

Purpose, in three lines. This file says how the live exchange (layout NWX3) becomes the next one (NWX4) without a way back to the old executable, and which feature is allowed to run at which moment. It owns the root settings record, the one-field freeze and activation, every migration instruction, the growth and setter instructions, and the index of every instruction, account tag and error code of the whole layout. Everything is exact enough to build and to test, and nothing in it is a launch promise.

Scope of the migration, stated once. It converts **one live perp market and every seat of the ledger**. Nothing here supports a second market: the manifest refuses an exchange with any other market count, and no per-market array exists in the Migration record. A second market is created after activation with `create_market_v4`.

Mark of every number: (code) with file and line, (derived) with the arithmetic, (measured) from the local wire test, (proposed) as a setting to be tuned or confirmed by the owner. Sibling files are named by their file name; where a sibling's number or name disagrees with another, section 13 says which one wins.

---

## 0. Depends on

| # | Need | From | Exact field or rule |
| --- | --- | --- | --- |
| D1 | Sidecar prefix (96 bytes: `capacity` at 16, `rows_ready` at 20, the rest reserved zero), row byte layout (128 bytes; `taker_mask` at 104, `incarnation` at 112, bytes 116 to 119 reserved zero, `flags` at 122), bucket layout (four buckets of 24 bytes; `cash` i64 at 0, `exit_head` at 8, `exit_count` at 16, `mode` at 17, `bflags` at 18) and the null handle (all zero) | file 01, 3.2 and 3.3 | Section 7.1 builds rows from these. A zero row is a free row with null handles, so free rows need no initialisation; the migration writes the prefix and every open seat's row |
| D2 | Pool slot format, the inline slot (`slot_markets[i]`), the home page of a seat, `home_page(seat)` = `1 + seat mod 8`, and the rule that a position of seat 1 is pinned | file 01, sections 4 and 5; file 02 4.4 | Section 7.3 creates one flat overflow position for seat 1 where no inline slot exists |
| D3 | Exit record body (file 01 6.2), the `tie` field (u64), `where` (1 exit above, 2 exit below, 3 stop above, 4 stop below, 5 retry), `exit_kind`, `share_bps`, `cum_opening_fills`, `executed_lots`, `parent_seq`, `key_epoch`, `economic_gen`, `secret` (16 bytes), and the flag bits 0 WHOLE, 1 BELOW, 4 PARENT_IS_STOP, 5 PARENT_DONE, 6 UNFILLABLE, 7 BLOCKED | file 01, 6.2, 7.2 | Section 7.4 maps old records onto it. File 01 stores no LONG bit (the closing side is the opposite of the position sign), so LONG is checked at count (C5) and then dropped; WHOLE, BELOW, UNFILLABLE and BLOCKED map to bits 0, 1, 6 and 7 |
| D4 | `TIE_NEW_BASE` = 2^50 | file 01, 7.2 and 15 | Every tie issued after activation is at least 2^50. Migrated ties are below 2^50 (section 7.4). The heap is a min-heap on the tie (file 01 7.2), so at equal price **a migrated record is served before a new one** (smaller tie first), and the order between two migrated records is the old order. File 01 7.2 states the same |
| D5 | The window-reset rule of file 05, 6.4 | file 05 | Section 7.6 (F4): `funding_touch = 0` means "not started"; the first touch is a window reset |
| D6 | The risk row writer used by `sync_price_v4` and the defaults of 5.2 of file 05 | file 05 | Section 7.5 writes risk rows and `MarketExt` with the same defaults. The verifier does NOT call these writers (section 5.5) |
| D7 | `CustodyMeter` layout (88 bytes), `baseline` at 64, `stage` at 84; `set_custody_cap_v4` rules | file 02 | Section 7.7 writes `booked = baseline = S`, `cap` = pilot cap, `stage` 0 |
| D8 | House registry (280 bytes) entry 0 is seat 1 with its incarnation | file 02 | `init_root4_v4` writes it; section 7.1 gives seat 1 incarnation 1 |
| D9 | `OI_CAP_CEILING` (2^17 lots), `BOOKED_CEILING` (2^50) | file 02 | The count pass and `begin` refuse values above them (C9, C11) |
| D10 | The cursor (88 bytes, tag `nwcursor`, seed `["inbox-cursor"]`) and its initial bytes | file 03 | `init_root4_v4` creates it (file 03 depends on that) |
| D11 | Base-chain instructions read no `Exchange.layout` and no rollup account | file 03 | Section 3.4 puts them in gate class `Free` |
| D12 | The view loader accepts schema 0 and schema 1 views for the exits of section 8 | file 01, file 02, file 07 | Section 8 |
| D13 | Pool, heap and book growth instructions exist with the account formats of their owners | file 01 (`add_pool_page_v4`, `grow_pool_page_v4`, `add_heap_v4`, `grow_heap_v4`); file 05 (`grow_book_v4`) | Section 9 lists argument and account shapes only |

## 0.1 Provides

| Name | Value | Mark |
| --- | --- | --- |
| `LAYOUT_V3` | bytes `NWX3` (live) | (code) `programs/noirwire-orderbook/src/state.rs:522` |
| `LAYOUT_M4` | bytes `NWM4`: frozen, being migrated | (proposed) |
| `LAYOUT_V4` | bytes `NWX4` | (proposed) |
| `MIGRATION_LEN` | 576; as built 16 + 168 = 184, beside a sealed census of 16 + 200 (9.6) | (derived, 4.3) |
| `SEATS_PER_CALL` (count, convert, verify) | 256 examined and at most 256 converted | (proposed, measure) |
| `SCAN_ENTRIES_PER_CALL` | 2,048 old trigger entries examined (1,024 slots) | (proposed, measure) |
| `TRIGGERS_PER_CALL` | 16 records converted or verified | (proposed, measure) |
| `CREATES_PER_TX`, `GROWS_PER_TX`, `CLOSES_PER_TX` | 2, 4, 4 | (proposed). A transaction may grow four DIFFERENT targets; one target grows at most twice per transaction until measured (R6) |
| Gate bits | section 3.2 | |
| Error block | 296 to 313 (migration, settings), ranges for every part in section 12.3; as built the migration's are 280 to 293 (9.6) | (proposed) |
| Instruction index with discriminators | section 11 | (derived: first 8 bytes of sha256 of `global:<name>`) |
| Account tags and seeds | section 4.4 | |
| Cutover invariants | C1 to C18 (section 10) | |

There is no market count constant and no per-market array: the migration covers one market.

---

## 1. The facts the cutover rests on

1. The live program is an executable format that cannot be deployed again. The new build is a newer format. **There is no second deploy of the old program.** Rollback therefore means exactly this: until the single activation write, the old accounts are exactly what they were at the freeze and the new program serves the old layout; after the activation write, repair is forward only (section 9.4).
2. Intended live state (code `docs/LAUNCH.md:5`): one perp market, SOL-PERP, id 0, layout NWX3 active, open interest 0, not paused. That file states the launch intent, not the current state: the current state is read by `make mainnet-status` and by `begin_migration_v4`, which refuses unless the exchange holds exactly one perp market and no spot market. The number six in older notes is the code maximum `MAX_PERP_MARKETS = 6` (code `programs/noirwire-orderbook/src/state.rs:526`).
3. Old accounts, from the code: ledger header 32 bytes, seats 304 bytes each, `ledger_len(34,492) = 10,485,616` (code `state.rs`). The trigger book `["trigger", id]` is created for the **maximum** seat table whatever the ledger holds today (code `crates/engine/src/triggers.rs` module comment, `programs/noirwire-orderbook/src/instructions/setup.rs:489-515`, loader `loader.rs:299-304` which requires `seat_capacity == MAX_SEATS` for a perp): account length `16 + 40 + 208 * 34,492 = 7,174,392` (account header 16, engine header 40, slots `192 * n`, heaps `4n + 4n + 8n`; code `triggers.rs:44-49,383-387` and `state.rs:138-141`). It does not depend on the number of ledger rows. Rent is `(bytes + 60) * 32` lamports in the rollup (code `programs/noirwire-orderbook/src/ephemeral.rs`), so the trigger book holds 229,582,464 lamports (derived: (7,174,392 + 60) * 32).
4. A new account is created at the smaller of its full length and `GROWTH_STEP` 10,240 bytes and grows by at most 10,240 per call (code `state.rs:55`, `ephemeral.rs`). A sealed account needs a permission account. The sponsor of every rent payment is the Exchange account; a close returns rent to it.
5. Measured locally (`tests/wire-limits.test.ts`): at most 37 writable accounts per transaction including the fee payer; loaded account data caps at 64 MiB = 67,108,864 bytes; assumed 1.4 million compute units and the default 32 KiB heap. **Loading is by account, not by field:** an account in a transaction's list is loaded whole, so a "header read" costs the full account. Every loaded-byte figure below counts whole accounts.
6. Every handler opens with `require_gate!` against the table `INSTRUCTION_GATES` (code `programs/noirwire-orderbook/src/layout.rs`, 101 rows as built, including the eight test-oracle handlers; a test requires the first statement of every handler to be its own row), and the two ledger loaders `load_ledger` and `load_ledger_mut` (code `loader.rs:225-262`) call `require_layout(Gate::ActiveOnly)` (code `layout.rs:160-172`). Both read `Exchange.layout`. An unknown layout value refuses everything, even a `Both` instruction. Migration instructions read old accounts through **raw read loaders** that check owner, address, tag and length only and never call `require_layout`; the ordinary loaders keep their writer checks.

---

## 2. The freeze is the `Exchange.layout` field

The exchange is frozen through an account every existing writer already checks, without adding an account to any old instruction. That account is the Exchange, through the field of fact 6. There is no new freeze account and no old instruction changes its account list.

| Layout value | Name | Meaning |
| --- | --- | --- |
| `NWX3` | live | Old instructions run. `_v4` trading instructions refuse with `LayoutNotActive` (175). Migration preparation instructions run. |
| `NWM4` | frozen | Every old instruction and every `_v4` instruction except the migration instructions of the frozen stages refuses with `MigrationActive` (218). Because no handler writes anything before its gate check, no old account changes. |
| `NWX4` | active | `_v4` instructions run. Every old-layout instruction refuses with `LayoutAlreadyActive` (176). |

Freeze is one write of `Exchange.layout` from `NWX3` to `NWM4`, made by `freeze_v4`. Activation is one write of the same field from `NWM4` to `NWX4`, made by `activate_layout_v4`. Abort restores `NWX3` as the **last** write of the abort (9.1). These three are the only writes any migration instruction makes to an old account other than `retire_v4` (section 9.3), which runs after activation and only closes accounts.

The old accounts (ledger, market, book, tape, price, trigger book, stats, exchange) are listed read-only in every migration instruction (the Exchange is writable only for the layout field and for rent bookkeeping, 9.1), so the runtime itself refuses a write to the others. Under `NWM4` the admin instructions that were callable before also refuse, since each opens with its own gate row; `set_paused` therefore cannot unpause a frozen exchange, which is intended.

New code in `layout.rs`: `LAYOUT_M4`; a gate class per row (section 3.1); `require_layout` maps `NWM4` to `MigrationActive`. `scan_seat_layout`, `activate_layout`, `LAYOUT_V2` and the `NWX2` branch are removed from the new build: the new build treats `NWX2` as unknown, which refuses everything.

**No fresh NWX4 exchange at launch (cut).** The only way to reach `NWX4` is this migration. `initialize_exchange` keeps stamping `NWX3`, so a local rehearsal or a test net creates a normal exchange and migrates it, which is also the rehearsal path. Room left: the layout value and the `Setup` class; a fresh path needs a sidecar-aware ledger setup (the old `create_ledger` initialises the old reserved rows, `setup.rs:128-132`) and is a separate piece of work.

---

## 3. Gate classes, feature gates, and what each stage allows

### 3.1 Gate classes (the table `INSTRUCTION_GATES`)

| Class | Runs when `layout` is | Refusal otherwise |
| --- | --- | --- |
| `Old` | `NWX3` | `NWM4`: 218; `NWX4`: 176 |
| `Free` | `NWX3` or `NWX4` | `NWM4`: 218. The base-chain instructions of file 03 are the one subclass that reads no layout and so run under all three values (section 3.4) |
| `New` | `NWX4`, Root4 present, and `Root4.gates` bit 0 (`core4`) set, plus any feature bit the row names | `NWX3`: 175; `NWM4`: 218; clear bit: `FeatureGateClosed` (194) |
| `Exit` | `NWX4` and Root4 present (`Migration.step` 5, 6 or 7). Reads **no** feature bit, including `core4` | `NWX3`: 175; `NWM4`: 218. Paused behaviour in 3.2 |
| `Prepare` | `NWX3` and the migration record at step 1 | wrong step: `MigrationStep` |
| `Frozen` | `NWM4` and the migration record at the step the instruction names | wrong layout: 175 or 176; wrong step: `MigrationStep` |
| `Retire` | `NWX4` and the migration record at step 5, 6 or 7 | otherwise `MigrationStep` |
| `Setup` | `NWX3` and the migration record at step 1 (`init_root4_v4` only) | otherwise `MigrationStep` |

An instruction in class `Old` does not change its ABI. The unsuffixed old name of a changed instruction is class `Old`; its `_v4` name is `New` or `Exit`.

### 3.2 Feature gates (`Root4.gates`, u32) and the one gate matrix

A bit set means the feature is enabled. No bit is set by the migration. **Readiness and admission are separate:** `Exit` instructions need only that the migration reached activation (Root4 exists); `core4` and the feature bits only admit new activity.

| Bit | Name | Enables | Set by |
| --- | --- | --- | --- |
| 0 | `core4` | admission of every `New` instruction not listed below: opening seats, deposits, orders, markets, the vault's deposit side, `_v4` admin setters | `set_features_v4` after activation |
| 1 | `new_claims` | any instruction that claims a pool slot. As built it is read, as 3.2's note says, by every order that may claim a market slot, inline or in the pool (`order_may_claim`): `place_order_v4`, `place_shared_order_v4`, `vault_place_v4`; and by `set_margin_mode_v4` when it claims an inline slot. A liquidation takeover claims the slot it needs without reading it, by design: clearing a gate never blocks a liquidation | owner |
| 2 | `attached_exits` | conditional records attached to an order or a position | owner |
| 3 | `new_funding` | as built (`NEW_FUNDING`): the funding clock of file 05 6.9 charges every market with an extension; `attach_market_ext_v4` and `update_market_ext_v4` need bit 3 or bit 9; no prerequisite. Stop and stop-limit orders have no bit | owner |
| 4 | `isolated_margin` | opening a new isolated position or funding a bucket; existing isolated positions can always be reduced, closed, liquidated and withdrawn from. As built: `set_margin_mode_v4` to isolated, `move_isolated_v4` inflow other than a repayment, and every `place_order_v4` that is not reduce-only on a market the seat holds isolated (file 02 4.9 items 1, 4 and 10) | owner |
| 5 | unused | as built, no bit 5: shared budgets are bit 7 | |
| 6 | `vault` | `vault_init_v4` and `vault_request_deposit_v4` only (file 04; as built `VAULT`, `programs/noirwire-orderbook/src/v4.rs`) | owner |
| 7 | `shared_budget` | as built: `enable_shared_budget_v4` and `place_shared_order_v4` only (file 02 6; `SHARED_BUDGET`). A clear bit never stops a cancel, a fill or `close_budget_v4`. The stock-market gate is not bit 7 | owner |
| 8 | `inbox_credit` | `inbox_credit_v4`, `inbox_claim_v4` and `credit_claim_v4` (file 03). `inbox_skip_v4`, `acknowledge_sweep_v4`, `set_inbox_mode_v4` and `refund_claim_v4` are class `Exit` and are never gated; `add_claim_book_v4`, `grow_claim_book_v4` and `close_claim_book_v4` are next-layout admin calls behind no bit | owner |
| 9 | `sessions` | as built (`SESSIONS`): closing a stock or metal market with `set_session_v4` (file 05 7.8); opening is never gated; `attach_market_ext_v4` and `update_market_ext_v4` need bit 3 or bit 9; no prerequisite | owner |
| 10 | `sizing` | as built (`SIZING`): the sizing check of file 08 2.4 at `create_market_v4`, `update_market_v4`, `attach_market_ext_v4` and `update_market_ext_v4`; no prerequisite; set only while the stored sizing settings are within their bounds (`SizingSettingsInvalid`) | owner |
| 11 | `group_caps` | as built (`GROUP_CAPS`): a liquidation's insurance spend capped by its group's room, a fresh settling mark liquidated on, a dislocated market holding only its own group's withdrawals (file 08 3 and 6); needs bit 10 | owner |
| 12 | `profit_wait` | as built (`PROFIT_WAIT`): the profit wait replaces the withdrawal hold, reading the principal every payment keeps in the sidecar once the pool is on, whatever this bit says (file 08 4.1); needs bit 11, and is set only once the pool is on (`LossSettingsInvalid`) | owner |
| 13 | `house_first` | as built (`HOUSE_FIRST`): the house seat takes a bankrupt position over before any liquidator (file 08 5); no prerequisite | owner |
| 14 | `wind_down` | as built (`WIND_DOWN`): `start_wind_down_v4` alone reads it, with `Root4.dead_after`; the settlements are admitted by the market's own wind-down record, so clearing the bit stops new starts and never a wind-down already started (file 05 7.9); setting it is refused `LossSettingsInvalid` while `Root4.dead_after` is 0 | owner |
| 15 | `group_wait` | as built (`GROUP_WAIT`): the profit wait of bit 12 is scoped by market group (file 08 4.2); needs bit 12, and with it 11 and 10; a change that opens it is refused `GroupWaitUnsettled` while profit waits across the exchange; clearing it goes back to the exchange-wide wait | owner |
| 16 to 31 | reserved | must be zero | |

**Dependent bits are checked at use.** `gate_open(root4, bit)` is true only when the bit is set **and every prerequisite bit is set now**: bit 1 needs 0; 2 needs 1; 3 needs 2 (as built none); 4 needs 1 (as built 0 only: a bucket lives in an inline slot and claims no pool slot; `set_margin_mode_v4` reads bit 1 beside it when it takes a slot, file 02 4.9 item 1); 6 needs 0 and 1; 7 needs 0 and 1 (as built); 8 needs 0; 9 none; 10 none. Clearing a prerequisite therefore closes its dependents at once without touching their stored bits. Every `_v4` handler reads the field only through `gate_open`.

**The gate matrix (one table; the index of 11.4 uses these names).**

| Group | Instructions | `core4` clear | A feature bit clear | Exchange paused |
| --- | --- | --- | --- | --- |
| Exit | `withdraw_v4`, `withdraw_by_key_v4`, `cancel_order_v4`, `cancel_all_v4`, `cancel_trigger_v4`, `reap_exits_v4`, `audit_heap_v4`, `release_empty_seats_v4`, `close_trader_v4`, `cancel_exits_v4`, `list_exits_v4`, `set_order_keys_v4`, `set_order_keys_signed_v4`, `upgrade_view_v4`, `sync_view_v4`, `close_budget_v4`, `liquidate_v4`, `liquidate_range_v4`, `liquidate_accounts_v4`, `cover_shortfall_v4`, `cover_shortfall_range_v4`, `reconcile_scan_v4`, `reconcile_apply_v4`, `fund_insurance_v4`, `move_fees_to_insurance_v4`, `collect_fees_v4`, `sync_price_v4`, `set_session_v4`, `restrict_market_v4`, `vault_cancel_deposit_v4`, `vault_request_withdraw_v4`, `vault_close_epoch_v4`, `vault_claim_v4`, `vault_cancel_v4`, `acknowledge_sweep_v4`, `set_inbox_mode_v4`, `inbox_skip_v4`, `refund_claim_v4`, `set_features_v4` (clearing only), `set_custody_cap_v4` | run | run | run |
| Exit, stops when paused | `fire_triggers_v4`, `update_funding_v4` | run | run | refused (`ExchangePaused`): the old rule that a pause stops funding (code `instructions/exchange.rs:86`). As built, `fire_triggers_v4` does nothing and succeeds while paused, as NWX3 `fire_triggers` does, so a scheduler never sees a failure for a pause; and `update_funding_v4` on a market whose funding clock runs settles while paused, charging no paused second (file 05 6.9): only the current rule is refused |
| Admission | every other `New` row of 11.4: orders, `deposit_v4`, `open_trader*`, `transfer_between_balances_v4`, `move_isolated_v4` inflow, `set_trigger_v4`, `replace_trigger_v4`, markets and setters, `vault_init_v4`, `vault_bootstrap_v4`, `vault_request_deposit_v4`, `vault_place_v4`, `inbox_credit_v4`, `inbox_claim_v4`, `credit_claim_v4`, `enable_shared_budget_v4` | refused (194) | refused (195) if its bit or a prerequisite is clear | refused (`ExchangePaused`) |

`set_trigger_v4` is the one Admission row that runs while the exchange is paused, as NWX3 `set_trigger` does (RULES 12c): it moves no money and claims nothing the owner cannot give back, a pause stops trading, and an exit set under it waits for the fire, which the pause stops. As built `replace_trigger_v4` runs while paused for the same reason. `list_exits_v4` is an Exit row: it only writes the owner's own view, so it reads no feature bit, and an owner reads its exits under any stop. As built, too, the admin's market calls and setters read no pause and run while the exchange is paused, `create_market_v4` among them, so a market can be created and set during a window; `update_market_v4` refuses only a rise of maintenance while paused (`MarginRiseWhilePaused`, 326), since a paused seat could neither add margin nor reduce before it is taken over; a rise is announced and lands only when sent again a full day later in which neither the exchange nor the market was paused (`MarginRiseNotDue`, 327; file 05 5.3). What the pause refuses as built is every call that admits a user's money or risk: an order that is not reduce-only (own, shared or vault), `open_trader_v4`, `open_trader_signed_v4`, `deposit_v4`, `transfer_between_balances_v4`, `set_margin_mode_v4` and a `move_isolated_v4` inflow (`require_isolated_admission`), `vault_init_v4`, `vault_bootstrap_v4` and `vault_request_deposit_v4`, `inbox_credit_v4`, `inbox_claim_v4` and `credit_claim_v4`. A liquidation only lowers risk, so it runs while the exchange is paused (file 02 10.2 item 1), and so do the wind-down's settlements, which only close positions at the settlement price and pay debts as a liquidation does (file 05 7.9). So does a reduce-only order: the Admission refusals of `place_order_v4`, a clear `core4` and the pause, hold only an order that is not reduce-only (file 07 P2). The treasury calls keep the live rules (`instructions/treasury.rs`, `instructions/trader.rs`): admin only, and neither the pause nor `core4` stops them, so the operator can stock insurance and cover a shortfall while new activity is shut.

A reduction, a cancel, a withdrawal and a claim never test a feature bit. A withdrawal that needs a fresh mark still needs one; that is margin, not a gate.

Files 02 to 05 use these bits and no others, and file 08 uses bit 10 (file 05 names no gate of its own: market creation and the new funding rule for a crypto market are `core4`; stock, index and metal classes are bit 7). The new funding rule replaces the old one at activation and cannot be gated off. As built, no bit is read per asset class, and the rule is gated: bit 3 (`new_funding`) turns the clock on for the markets with an extension, and `attach_market_ext_v4` and `update_market_ext_v4` need bit 3 or bit 9 (file 05 6.9 and 7.8). The refusal for a clear bit is `FeatureGateClosed` (194).

`set_features_v4(gates u32)`:

1. Signer is `exchange.admin`. Accounts: admin (s, w), exchange (r), root4 (w), migration (r). W = 2, keys 5 (derived).
2. Clearing any bit, `core4` included, is always allowed, in any number, in one call. `core4` is not latched: clearing it refuses every admission row at once and leaves every `Exit` row running, beside `set_paused` (the gate matrix above: every admission row is refused while paused).
3. Setting a bit: at most one new bit per call (`FeatureOrder` otherwise); bit 5 and bits 10 to 31 stay zero (`SettingOutOfRange`).
4. Prerequisites for the new bit, all refused with `FeatureOrder`: `core4` needs `Migration.step` 5, 6 or 7 (activation happened; **retirement is not a prerequisite**, 9.3); the other bits need the prerequisites of the dependency list above to be set.
5. A call that sets a bit may not be in the same transaction as `set_custody_cap_v4` (a cap change and a feature change are never atomic). The program checks only that the setting call changes nothing but `gates`; the same-transaction rule is enforced by listing neither the meter nor the cursor in this instruction, so the owner's tool refuses to build it (a tooling rule, not a program rule).

As built (`instructions/v4_features.rs`, `v4.rs`): bits 0 `core4`, 1 `new_claims`, 2 `attached_exits`, 3 `new_funding`, 4 `isolated_margin`, 6 `vault`, 7 `shared_budget`, 8 `inbox_credit`, 9 `sessions`, 10 `sizing`, 11 `group_caps`, 12 `profit_wait`, 13 `house_first`, 14 `wind_down` and 15 `group_wait` are defined (`FEATURES`; the prerequisites as `with_prerequisites` gives them: 1, 4 and 8 need 0, 2 needs 1 and 0, 6 and 7 need 1 and 0, 11 needs 10, 12 needs 11 and 10, 15 needs 12, 11 and 10; 3, 9, 10, 13 and 14 need none, except that a call newly setting bit 14 is refused `LossSettingsInvalid` while `Root4.dead_after` is 0), bit 5 is unused, all are clear on a new Root4, and a call naming any other bit is refused with `InvalidSettings`; the accounts are admin (s), exchange (r) and root4 (w), with no migration record, the next layout itself being the proof of activation; a call that opens the group wait also names, read only, the risk pages of every perp market the root record names, by rising page number, and is refused `GroupWaitUnsettled` (410) while profit waits across the exchange (file 08 4.2). Items 2 to 4 hold with `InvalidSettings` in place of `FeatureOrder` and `SettingOutOfRange`: clearing is always allowed; a call that newly sets more than one bit is refused; a newly set bit is refused unless the value written also sets its prerequisites (bit 1 needs 0, bit 2 needs 1 and so 0); there is no `Migration.step` to check. A call that newly sets bit 2 is also refused with `HeapShort` (207) unless every created perp market's heap, as `Root4.heap_steps` publishes it, holds at least two entries for each ledger seat (`Exchange.seat_capacity`; file 01 7.4); a market with no heap holds none. A call that keeps bit 2 set or clears it reads no heap. Bits are read at use through `Root4Data::require_open(bit)`, true only while the bit and every prerequisite are set, so clearing `core4` closes bits 1 and 2 at once and leaves them stored. Only `place_order_v4` (for an order that is not reduce-only), `create_market_v4`, `open_trader_v4`, `open_trader_signed_v4`, `deposit_v4` and `transfer_between_balances_v4` read `core4` (`Root4Data::require_core`), and only `set_trigger_v4`, and `place_order_v4` for an order that carries exits (file 01 12.3a), read bit 2 (`attached_exits`, so bits 0 and 1 too, `FeatureGateClosed` otherwise) to refuse, while `place_order_v4` and `liquidate_v4` read it the same way, refusing nothing, to know whether a market slot they bring into use claims its protection places (file 01 6.6); every other `_v4` instruction of the build, the price calls, the admin setters, `add_heap_v4`, `grow_heap_v4`, `fire_triggers_v4`, `cancel_trigger_v4` and `reap_exits_v4` included, reads no feature bit. Bit 1 (`new_claims`) is read as the prerequisite of bit 2 and by `place_order_v4` for an order that may claim a slot (file 07 3.4.1 (a): not reduce-only, and the seat holds neither an inline slot nor a pool position in the market; (b) and (c) are not built), decided by the engine's `order_may_claim` (`crates/engine/src/claims.rs`) before the order changes anything; an order from a seat that holds the slot, and every reduce-only order, never reads it. `place_shared_order_v4` and `vault_place_v4` read it the same way, and `set_margin_mode_v4` reads it when the change claims an inline slot (`instructions/v4_margin.rs`). A liquidation that moves a position onto the liquidator or the insurance seat claims the slot it needs whatever bit 1 says: a takeover is a protection, never an admission, and clearing a gate never blocks a liquidation (file 02 M18). Bit 8 (`inbox_credit`, which needs bit 0) is read by `inbox_credit_v4`, `inbox_claim_v4` and `credit_claim_v4` alone. Firing reads no gate, so clearing a bit never strands an armed exit; it reads `core4` only to run its reduce-only order under the stop rule, as a reduce-only `place_order_v4` does while `core4` is clear. Beyond bits 0 to 2 and 8, each bit is read by the calls its row of the table above names: 3 and 9 by the funding and session calls, 4 by `set_margin_mode_v4` and `move_isolated_v4`, 6 by `vault_init_v4` and `vault_request_deposit_v4`, 7 by `enable_shared_budget_v4` and `place_shared_order_v4`, 10 to 13 and 15 where file 08 says, and 14 by `start_wind_down_v4` alone: a wind-down's settlements read its record, not the bit, so clearing bit 14 never strands a market already wound down.

### 3.3 Which old instructions stay callable, by stage

Stages are named in section 5.1. S0 live, S1 prepared, S2 frozen and counting, S3 converting, S4 verified, A0 activated, A1 opening. S8 is the exclusive abort state.

| Instruction group (old names) | S0 | S1 | S2 to S4, S8 | A0 | A1 |
| --- | --- | --- | --- | --- | --- |
| Trading and money: `open_trader*`, `close_trader`, `set_order_keys*`, `deposit`, `withdraw`, `withdraw_by_key`, `place_order`, `cancel_order`, `cancel_all`, `sync_view`, `set_trigger`, `cancel_trigger`, `fire_triggers`, `transfer_between_balances`, `liquidate*`, `cover_shortfall*`, `reconcile_shortfall`, `release_empty_seats`, `collect_fees`, `fund_insurance`, `move_fees_to_insurance` | yes | yes | no (218) | no (176) | no (176) |
| Price and funding: `sync_price`, `update_funding`, `schedule_funding`, `sync_quote` | yes | yes | no | no | no, except `sync_quote` (class `Free`, section 3.4) |
| Admin structural: `extend_ledger`, `create_market_v2`, `update_market_v2`, `set_price_source_v2`, `resume_market`, `restrict_market`, `set_market_access`, `set_seat_access`, `register_token`, `create_trigger_book`, `finalize_trigger_book`, `sweep_triggers` | yes, but see below | yes, but see below | no | no | no |
| Unchanged `Free`: `initialize_exchange` (stamps `NWX3`), `update_exchange`, `set_paused`, `propose_admin`, `accept_admin`, `delegate_exchange`, `undelegate_exchange`, `withdraw_exchange`, `create_ledger`, `finalize_ledger`, `finalize_market`, `set_quote_source_v2`, `sync_quote`, `extend_compute`, `close_unused_trader`, `grow_account` | yes | yes | no (218), `set_paused` too; base-chain ones yes | yes | yes |
| Migration instructions | none | `begin`, `shadow_create`, `grow_shadow`, `init_root4`, `freeze`, `abort` | `count`, `convert_*`, `verify`, `activate`, `abort`; `grow_shadow` at steps 2 and 3 for pool pages and the heap only | `retire`, `set_features` | `retire`, `set_features`, growth and setter instructions |
| `_v4` Exit class | no (175) | no (175) | no (218) | yes | yes |
| `_v4` Admission class | no (175) | no (175) | no (218) | no, `core4` clear (194) | per feature gates |

The admin structural instructions marked "yes, but" are not blocked by the program during S1 (that would need an account added to the old instructions, which is what the freeze avoids). The operator steps forbid them (section 14), and `freeze_v4` recomputes the structural manifest (5.2) and refuses with `MigrationManifest` if its commitment differs from the one `begin` wrote. The owner may repeat any of them in S1 and then call `begin_migration_v4` again (step 1 refresh, 9.1), which recomputes the commitment and revalidates the shadow set; it never closes anything.

### 3.4 What is `Free`

`Free` is the set of instructions whose ABI and effect do not differ between the two layouts. Two subclasses.

Base-chain (read no layout, run under all three values): `init_inbox`, `configure_inbox`, `base_deposit`, `ack_inbox`, `sweep_inbox`, `refund_deposit` (file 03). They write the base-chain inbox only, which no rollup instruction of the old layout reads.

Exchange-level (run under `NWX3` and `NWX4`, refuse under `NWM4` with 218, because each opens with its own gate row): `initialize_exchange`, `update_exchange`, `propose_admin`, `accept_admin`, `delegate_exchange`, `undelegate_exchange`, `withdraw_exchange`, `create_ledger`, `finalize_ledger`, `finalize_market`, `sync_quote`, `set_quote_source_v2`, `extend_compute`, `close_unused_trader` (its loader accepts view schemas 0 and 1), `grow_account` and `set_paused`. `grow_account` refuses the trigger-book kind under `NWX4` (`LayoutAlreadyActive`). As built, under `NWX4` `set_paused` records each change of the flag, and a resume names, read only after the admin and the exchange, the root record and then the extension of every market the record lists with one, in market order, and is refused with `PauseNotSettled` (306) while a running funding clock has not settled since the pause (file 05 6.9, Pause); a pause names nothing more and is never refused for it, and the current layout reads none of it. Decided once: `register_token`, `schedule_funding` and `move_fees_to_insurance` are **class `Old`** (`move_fees_to_insurance` moves balance from the fee seat to the insurance seat, seat data the old ledger loader writes, `instructions/treasury.rs`) (the token table is fixed for life by the manifest, and `schedule_funding` cannot inspect a `MarketExt` in its existing accounts and would schedule the retired update, `instructions/funding.rs:59-108`). Until the new funding rule is built, `schedule_funding` and `move_fees_to_insurance` each have a `_v4` successor (11.2): `schedule_funding_v4` schedules `update_funding_v4`, which applies the live rule and writes the market's risk row, and `move_fees_to_insurance_v4` writes the next ledger; `set_quote_source_v2` stays `Free` (it writes the exchange's quote guard, which the new layout also reads, same ABI).

---

## 4. Accounts

### 4.1 Header conventions (3.0)

All headers of accounts this layout creates are 16 bytes: tag at 0..8 (ASCII), **`ready` at 8, `market_id` at 9, `bump` at 10 exactly as the existing header** (code `programs/noirwire-orderbook/src/state.rs:80-88`), **schema byte at 11**, **auxiliary u32 at 12..16**. The old header's bytes 11..16 are padding and are zero, so a retained old account reads as schema 0; a view is the one retained account whose schema changes (section 8). `ready` is 1 on every account of this layout once it has its full length and header; a zero `ready` fails every loader. Every field of 8 bytes (u64, i64) sits at an offset that is a multiple of 8; there is no implicit padding under `repr(C)` Pod rules; padding is spelled out as a field. 16-byte integers are `[u8; 16]` little endian and need no alignment. A loader refuses a wrong tag, a wrong length, a wrong schema byte or a non-zero reserved byte with `SchemaUnknown` (215).

### 4.2 Root4 (seed `["root4"]`, tag `nwroot4_`, schema 1, length 256, rollup only)

Public read, written by admin instructions only, but for `pool_supply`, which `publish_pool_supply_v4` (anyone, file 01 12.9) writes and nothing else writes; the hot path reads it and never writes it. Rent (256 + 60) * 32 = 10,112 lamports (derived).

| Offset | Size | Type | Field | Value or meaning |
| --- | --- | --- | --- | --- |
| 0 | 16 | header | | tag `nwroot4_`, `ready` 1, `market_id` 0, `bump`, schema 1, aux 0 |
| 16 | 8 | u64 | created_mask | bit m set when market m exists |
| 24 | 8 | u64 | perp_mask | bit m set when market m is a perp |
| 32 | 4 | u32 | gates | feature bits (3.2) |
| 36 | 1 | u8 | home_pages | 8, fixed at creation. As built: 0 (the pool is off and every remaining account of a call is a risk page) until `dev_sidecar_v4` completes the sidecar, then 8 (file 01 4.1) |
| 37 | 1 | u8 | risk_pages | 7 |
| 38 | 1 | u8 | exit_limit_max | 63 (file 01 6.4: the exit count is stored in 6 bits) |
| 39 | 1 | u8 | exit_limit_default | 8 |
| 40 | 1 | u8 | max_resting | 32. As built: bytes 40 to 43 are `house_seat` u32, the house seat's index plus one, 0 for none (file 05 6.9), written by `enable_shared_budget_v4` and `close_budget_v4` only; no field of 37 to 63 of this table is built |
| 41 | 1 | u8 | max_tx_pages | 8 |
| 42 | 1 | u8 | max_heap_ops | 64 (file 01 7.6) |
| 43 | 1 | u8 | leverage_default | 5 |
| 44 | 1 | u8 | max_markets | 56. As built: bytes 44 to 63 are `house_owner`, the first 20 bytes of the owner the house seat's budget was given to |
| 45 | 3 | | pad | 0 |
| 48 | 8 | u64 | min_resting_notional | 1,000,000 (1 USDC) |
| 56 | 8 | u64 | shared_show_cap | 600,000,000 (600 USDC) |
| 64 | 8 | u64 | reserved | 0 (file 04 has no holder bond). As built: `market_ext_mask`, bit m set when market m has an extension (file 05 6.9), written by `attach_market_ext_v4` and `migrate_market_ext_v4` |
| 72 | 4 | u32 | funding_step | 3,600. As built, bytes 72 to 85 are the sizing settings of file 08 2.1 (`keeper_steps` u8 at 72, a zero byte, `gap_bps` [u16; 3] at 74, `share_bps` [u16; 3] at 80), written by `set_sizing_v4` only; 86 to 95 are zero |
| 76 | 4 | u32 | backstop_seat | 1 (code `crates/engine/src/state.rs:19`) |
| 80 | 2 | u16 | book_capacity_default | 256 |
| 82 | 2 | u16 | max_visits | 1,024 |
| 84 | 4 | u32 | max_page_slots | 32,768. As built: not written; the program's constant 32,768 bounds `grow_pool_page_v4` (file 01 4.1) |
| 88 | 4 | u32 | pool_reserve | 64. As built: not written; the pool's reserve is 0 unless the test seam `dev_pool_reserve_v4` sets a page's (4.4, file 01 4.1) |
| 92 | 4 | | reserved | 0 (file 01 D2) |
| 96 | 32 | [u8; 32] | session_authority | key allowed to call `set_session_v4` besides the admin (file 05, open point 3); all zero means none. As built, set by `set_session_authority_v4` (admin), not `set_root_v4` (file 05 7.8) |
| 128 | 64 | [PageSupply; 8] | pool_supply | per pool page `p`, at `128 + 8 * (p - 1)`: `capacity` (u32), then at `+4` `low` (u8), 1 while the page runs low, under 30 percent of its slots free above its reserve at a publish since it last grew, then 3 reserved bytes, all as of the last `publish_pool_supply_v4` (file 01 12.9); all zero until the first. No count of free slots is published. Taken from the reserved bytes that follow `session_authority` |
| 192 | 56 | [u8; 56] | heap_steps | market `m`'s trigger heap at `192 + m`, in growth steps: 0 while it has none, 1 as `add_heap_v4` creates it (195 entries), one more a `grow_heap_v4` (196 entries each); capacity = 195 + 196 * (steps - 1), at most `HEAP_MAX_STEPS` 352 steps (`HEAP_MAX_ENTRIES` 68,991 entries, two a seat of the largest ledger, 34,492 seats). This byte holds the low eight bits of the steps; the ninth is market `m`'s bit of `heap_steps_high` at 248. Written by those two calls and `migrate_heap_v4` only, from the heap each has just written, and read through `published_steps` alone; read by `set_features_v4` (file 01 7.4) and by anyone, since the heap is sealed. A heap created before this field existed reads 0 until its next growth. Taken from the reserved bytes at 192 |
| 248 | 8 | u64 | heap_steps_high | bit `m` is the ninth bit of market `m`'s `heap_steps` (256 steps and more; 8,192 seats need 84 steps, 34,492 need 352). Written and read with `heap_steps` alone. Taken from the reserved bytes at 248 |

Total 256 (derived: 128 + 64 + 56 + 8). Every u64 is at a multiple of 8 (16, 24, 48, 56, 64).

The migration writes: `created_mask` and `perp_mask` from `Exchange.perp_markets` (u8) and the one migrating market, `gates` = 0, every other field its value above.

**What can change after creation, and by what.** `set_root_v4` (admin; accounts admin (s, w), exchange (r), root4 (w); W 2; argument: a field id u8 and a value of that field's width) may change exactly these fields, each within a bound, each refused with `SettingOutOfRange` (311) outside it: `min_resting_notional` (1 to 1,000,000,000), `shared_show_cap` (up to `BALANCE_CAP`), `max_visits` (128 to 1,024), `max_heap_ops` (16 to 64), `book_capacity_default` (1 to 1,024), `exit_limit_default` (2 to `exit_limit_max`, which is 63), `leverage_default` (1 to 20), `session_authority`. The floors on `max_visits` and `max_heap_ops` are those of file 07 3.6 step 2 and file 01 7.6. `core4` is set and cleared by `set_features_v4` only and is never a `set_root_v4` field. **Cut:** `pool_reserve` and `max_page_slots` are immutable after `init_root4_v4`: a Root4-only setter cannot see the pages to keep both in step (page limits change only through file 01's growth instructions, which validate the page). Everything else is immutable: `home_pages`, `risk_pages`, `exit_limit_max`, `max_resting`, `max_tx_pages`, `max_markets`, `funding_step`, `backstop_seat`, `pool_reserve`, `max_page_slots`. `created_mask` and `perp_mask` change only inside `create_market_v4`. `gates` changes only through `set_features_v4`. While a migration is at steps 1 to 8 no `_v4` setter runs (class `New` needs `NWX4`), so these values are fixed from the moment `init_root4_v4` writes them to activation.

### 4.3 Migration (seed `["migration"]`, tag `nwmigrat`, schema 1, length 576, rollup only, public read)

Written only by the migration instructions. Rent (576 + 60) * 32 = 20,352 lamports (derived). The account is created once at the first `begin` and is **never closed**: it is the permanent record that the migration happened (`set_features_v4` reads it) and, after an abort, it is reused (step 0) with an incremented nonce. Every field is little endian. All u64 and i64 sit at multiples of 8.

| Offset | Size | Type | Field | Meaning |
| --- | --- | --- | --- | --- |
| 0 | 16 | header | | tag `nwmigrat`, `ready` 1, `market_id` 0, `bump`, schema 1, aux 0 |
| 16 | 1 | u8 | step | 0 none (before the first begin, or after an abort), 1 prepared, 2 counting, 3 converting, 4 verifying, 5 active (retire pending), 6 retiring, 7 retired, 8 aborting |
| 17 | 1 | u8 | pass | verify passes completed (0, 1, 2) |
| 18 | 1 | u8 | reserved | 0 |
| 19 | 1 | u8 | market | the one migrating market id |
| 20 | 4 | u32 | nonce | restart nonce: every migration instruction takes it as an argument and refuses a different value (`MigrationNonce`); only the completion of an abort increments it |
| 24 | 4 | u32 | seat_rows | ledger seat rows in use (every row, free, reserved or open) at begin and freeze |
| 28 | 4 | u32 | seat_capacity | ledger seat capacity at begin |
| 32 | 8 | u64 | begun_slot | |
| 40 | 8 | u64 | frozen_slot | |
| 48 | 8 | u64 | verified_slot | slot of the last completed verify pass; the next pass must start at a strictly larger slot |
| 56 | 8 | i64 | begun_time | |
| 64 | 8 | i64 | frozen_time | the cutoff time the funding rule, the expiry test and the conversion refer to |
| 72 | 8 | u64 | pilot_cap | the custody cap written at activation, chosen by the owner at begin; at most `BOOKED_CEILING` |
| 80 | 8 | u64 | rent_created | exchange lamport delta summed over every shadow creation, permission accounts included (each create is checked, 9.2) |
| 88 | 8 | u64 | rent_grown | exchange lamport delta summed over every growth |
| 96 | 8 | u64 | rent_retire_expected | sum of `retire_expected` below |
| 104 | 8 | u64 | rent_retired | lamports actually received by the closes of `retire_v4` |
| 112 | 8 | u64 | rent_aborted | lamports actually received by the closes of `abort_migration_v4` |
| 120 | 8 | u64 | baseline_custody | custody token balance read by the count at the freeze; informational, activation re-reads it |
| 128 | 16 | [u8; 16] | baseline_booked | i128 LE, the **reference** sum of seat book values, written once at the end of the count |
| 144 | 16 | [u8; 16] | work_booked | i128 LE, the **working** sum of the current pass |
| 160 | 32 | [u8; 32] | manifest_hash | the structural commitment of 5.2 |
| 192 | 32 | [u8; 32] | ref_seat_digest | **reference** seat digest, written once at the end of the count |
| 224 | 32 | [u8; 32] | ref_record_digest | **reference** record digest, written once at the end of the count |
| 256 | 32 | [u8; 32] | work_seat_digest | working seat digest of the current pass |
| 288 | 32 | [u8; 32] | work_record_digest | working record digest of the current pass |
| 320 | 4 | u32 | count_seat | next seat row for the count |
| 324 | 4 | u32 | count_entry | next old trigger entry (`slot * 2 + which`) for the count |
| 328 | 4 | u32 | convert_seat | next seat row for conversion |
| 332 | 4 | u32 | convert_entry | next old trigger entry for conversion |
| 336 | 4 | u32 | verify_seat | next seat row for the current verify pass |
| 340 | 4 | u32 | verify_entry | next old trigger entry for the current verify pass |
| 344 | 4 | u32 | live | reference: valid records |
| 348 | 4 | u32 | stale | reference: stale records, counted and dropped |
| 352 | 4 | u32 | orders_total | reference: resting orders, `bid_count + ask_count` of the book |
| 356 | 4 | u32 | converted | records converted (must equal `live` at the end of conversion) |
| 360 | 4 | u32 | work_live | working count of the current pass |
| 364 | 4 | u32 | work_stale | working count of the current pass |
| 368 | 4 | u32 | work_orders | working order tally of the current pass |
| 372 | 4 | u32 | work_verified | records verified in the current pass |
| 376 | 8 | | reserved | 0 |
| 384 | 32 | [u32; 8] | page_need | pool slots the conversion claims per home page (records plus one backstop slot), from the count |
| 416 | 4 | u32 | done_bits | bit 0 count done, 1 seats converted, 2 records converted, 3 globals converted, 4 reserved, 5 reserved, 6 reserved, 7 reserved |
| 420 | 4 | u32 | part_bits | `convert_globals_v4` parts done (section 9.3), bit per part 0 to 5 |
| 424 | 4 | u32 | shadow_created | bit per shadow id (table 5.0): the account **exists**, at any length |
| 428 | 4 | u32 | shadow_full | bit per shadow id: the account is at full length and `ready` |
| 432 | 4 | u32 | shadow_perm | bit per shadow id: a permission account exists for it |
| 436 | 4 | u32 | abort_closed | bit per shadow id closed during the current abort |
| 440 | 4 | u32 | retire_bits | bit 0 trigger book closed, 1 old stats closed, 2 layout-scan closed or absent |
| 444 | 4 | u32 | sealed_bits | verification kinds that completed the current pass cleanly: bit 0 seats, 1 records, 2 globals |
| 448 | 16 | [u8; 16] | work_base_sum | i128 LE: working sum of position bases over every seat, which must end at 0 |
| 464 | 8 | u64 | work_long | working sum of positive bases, which must end equal to the book's `open_interest` |
| 472 | 24 | [u64; 3] | retire_expected | lamports inventoried at the freeze for the trigger book, the old stats and the layout-scan, each with its permission account; 0 for an absent account |
| 496 | 16 | | reserved | 0 |
| 512 | 32 | [u32; 8] | page_capacity | slots of pool page p + 1, written by the create or grow that brings the page to full length |
| 544 | 32 | | reserved | 0 |

Total 576 (derived: 544 + 32). Alignment: 464 = 58 * 8, 472 = 59 * 8, 496 = 62 * 8; every u64 offset above is a multiple of 8 (32 to 120, 464, 472). Two sets of numbers exist on purpose: **reference** fields (`baseline_booked`, `ref_seat_digest`, `ref_record_digest`, `live`, `stale`, `orders_total`, `page_need`) are written once and never touched again; **working** fields (`work_*`, `verify_*`, `sealed_bits`) are reset at the start of every pass and compared against the reference at its end. Overwriting one with the other is impossible by construction because they are different bytes.

**Digest.** For a seat the item is sha256 of the 4-byte seat row index followed by the 304 old seat bytes (the owner is inside them). For an old trigger entry (every entry of every slot, active or not, over the **full** slot range including the unused tail) the item is sha256 of the 1-byte market id, the 4-byte entry index, the **32-byte slot owner** and the 80 record bytes; the owner decides whether a record is valid (code `crates/engine/src/triggers/rules.rs:122-149`), so omitting it would let a rewritten owner pass. The digest is the **lane sum**: the 32-byte hash read as four u64 little-endian lanes (lane 0 is bytes 0..8), added lane by lane with wrapping to the running value. A lane sum is independent of the order and the partition of the batches, so a resumed pass or a different batch size gives the same value. Cost about 240 compute units per item (proposed, measure).

### 4.4 Tags, seeds, sizes, rent, owner of the format

(Rent in lamports is `(length + 60) * 32`, derived. Rollup-only unless said. "Owner" is the file that specifies the bytes.)

| Account | Tag | Seed | Length | Rent | Owner |
| --- | --- | --- | --- | --- | --- |
| Exchange | none (`Account<Exchange>`) | `["exchange"]` | unchanged | unchanged | this file (layout value only) |
| Root4 | `nwroot4_` | `["root4"]` | 256 | 10,112 | this file |
| Migration | `nwmigrat` | `["migration"]` | 576 | 20,352 | this file |
| CustodyMeter | `nwmeter_` | `["meter"]` | 88 | 4,736 | file 02 |
| House registry | `nwhouse_` | `["house"]` | 280 | 10,880 | file 02 |
| Maker budget | `nwbudget` | `["budget", seat]` | 64 as built (128 designed) | 3,968 as built: `(64 + 60) * 32` | file 02 6.2 |
| MarketExt | `nwmktext` | `["market-ext", id]` | 256 | 10,112 | file 05 |
| Risk page | `nwrisk__` | `["risk", page]`, page 0 to 6 | 800 | 27,520 | file 05 |
| Sidecar | `nwside__` | `["sidecar"]` | 96 + 128 * seats (262,240 at 2,048; 4,415,072 at 34,492) | 8,393,600 at 2,048; 141,284,224 at 34,492 | file 01 |
| Pool page | `nwpool__` | `["pool", page u32 LE]`, page 1 to 8 | 64 + 128 * slots (563,328 at 4,400 with the 64-byte tail; 4,194,432 at 32,768) | 18,028,416 at 4,400 slots | file 01 |
| Trigger heap | `nwheap__` | `["heap", market u8]` | 64 + 52 * cap + tail (30,588 at 587; 30,624 with the 36-byte tail) | 981,888 at 587 | file 01 |
| Stats4 | `nwstats4` | `["stats4"]` | 928 | 31,616 | this file with file 05 (56 market columns) |
| Vault | `nwvault_` | `["vault"]` | 5,376 | 173,952 | file 04 |
| Inbox (base chain) | `nwinbox_` | `["inbox"]` | 6,368 | not rollup rent | file 03 |
| Inbox cursor | `nwcursor` | `["inbox-cursor"]` | 88 | 4,736 | file 03 |
| Deposit authority | none | `["deposit-authority"]` | none | | file 03 |

Retired by this layout: `["trigger", id]` (old trigger book), `["stats"]` (old stats), `["layout-scan"]` (old scan cursor, exists only if a scan ever ran). File 04 keeps holder entries inside the Vault account. Tag collision test: the 8-byte tags above are pairwise distinct (derived by inspection) and a test asserts it. Risk pages are addressed by index 0 to 6: page p holds market ids `8p .. 8p + 7`, so the SOL market (id 0) is row 0 of page 0 and the last page is 6 (file 05 4.2). Any cursor over risk pages is zero-based (file 02 names a risk page by its physical id 0 to 6).

As built, before the migration exists, a test network's `dev_activate_v4` (test oracle builds only) creates Root4, risk page 0 and Stats4 (`orders`, `fills`, then `volume` and `open_interest` for each of the 56 ids, after the 16-byte header, whose auxiliary u32 at bytes 12..16 nothing writes: it once counted the `fire_triggers_v4` passes that may have left work, which told anyone that a market had a stop due, so it was dropped, file 01 12.4 as built), and next-layout trading and liquidation count in Stats4, not in `["stats"]`. The client reads the statistics of the exchange's layout (`statsAccountOf`, `sdk/src/marketReader.ts`): `MarketReader.stats()`, its subscription, which follows both accounts since only the active layout's changes, and the launch check of `ops/network.ts`. `dev_create_risk_page_v4(page u8)` (test oracle builds only, `Gate::NextOnly`, discriminator `6ace52f31fb16c04`) creates one of pages 1 to 6, empty: admin (s), exchange (w, sponsor), the page (w), rent vault (w), magic program, so W 4 and keys 6. Page 0 and any page past 6 are `RiskPageMismatch`, a page that exists `AccountExists`. Each page costs the exchange 27,520 lamports (measured, `tests/v4/many-markets.ts`), 165,120 for pages 1 to 6 (derived); Stats4's columns for ids 8 to 55 are 2 * 48 * 8 = 768 of its 928 bytes, 24,576 lamports of its 31,616 (derived).

As built, the sidecar is created the same way, by `dev_sidecar_v4` (test oracle builds only, `Gate::NextOnly`, discriminator `7814bc314fd044b9`, no argument): admin (s), exchange (w, sponsor), root4 (w), ledger (r), sidecar (w), sidecar permission (w), permission program, rent vault (w), magic program, then the pool pages as remaining accounts, each writable (the program loads every page through `ready_page`, `programs/noirwire-orderbook/src/pool.rs`, which refuses a read-only page with `ConstraintMut`, though this call writes none of them); W 6 and keys 10 without the pages, W 14 and keys 18 with the eight. The first call creates `min(96 + 128 * seats, 10,240)` bytes for the ledger's seats at that moment and seals it; each later call grows it by one step of 10,240 bytes and zeroes them; the call that reaches the full length must name the eight ready pool pages, distinct (`PoolPageMismatch` otherwise), writes `capacity` and `rows_ready` = seats and sets `Root4.home_pages` to 8, which turns the pool on (file 01 4.1); a call after that is `AlreadyReady`. At 2,048 seats that is 262,240 bytes in 26 calls, `(262,240 + 60) * 32` = 8,393,600 lamports (derived) plus 4,096 for the permission, 68 bytes (measured, `tests/v4/pool.ts`). The migration's `shadow_create_v4` and `convert_seats_v4` replace it.

As built, `pool_reserve` is not written, so a page's reserve is 0; a test network gives one page a reserve with `dev_pool_reserve_v4(page u32, reserve u32)` (test oracle builds only, `Gate::NextOnly`, discriminator `bcc20a8f41451d90`): admin (s), exchange, the ready pool page (w); W 2 and keys 4. It writes the page's `PoolHeader.reserve` and nothing else; a page number outside 1 to 8 or a page that is not ready is refused as `grow_pool_page_v4` refuses it, and a reserve above the page's `capacity` is `InvalidSettings`. The pool's admission check weighs the reserve only for an ordinary claim and reads a reserve plus claims past `u32::MAX` as past every slot, so no reserve value turns a takeover's claim into `MathOverflow` (`Pool::admits`, `crates/engine/src/pool.rs`). Only a liquidation takeover's claim may use the reserve, one slot per seat at a time (file 01 9.6).

---

## 5. Migration: stages, account matrix, manifest, rules

### 5.0 The account matrix (every account the migration touches)

Shadow ids index the bit fields of the Migration record. A shadow is created by `shadow_create_v4` (ids 0 to 10) or by `init_root4_v4` (ids 11 to 22).

| Shadow id | Account | Created by | Full length | Needs a permission account |
| --- | --- | --- | --- | --- |
| 0 | Sidecar | `shadow_create_v4` kind 0 | `96 + 128 * seat_capacity` | yes (sealed kinds, measured at R6) |
| 1 to 8 | Pool page 1 to 8 | `shadow_create_v4` kind 1, index = page | `64 + 128 * slots` from the plan | as above |
| 9 | MarketExt of the market | `shadow_create_v4` kind 2 | 256 | as above |
| 10 | Trigger heap of the market | `shadow_create_v4` kind 3 | `64 + 52 * cap`, cap at least `live` | as above |
| 11 to 17 | Risk pages 0 to 6 | `init_root4_v4` | 800 each | no |
| 18 | Root4 | `init_root4_v4` | 256 | no |
| 19 | CustodyMeter | `init_root4_v4` | 88 | no |
| 20 | House registry | `init_root4_v4` | 280 | no |
| 21 | Stats4 | `init_root4_v4` | 928 | no |
| 22 | Inbox cursor | `init_root4_v4` | 88 | no |

As built, before the migration exists, the sidecar (shadow 0) is created only by the test networks' `dev_sidecar_v4` (4.4), which a mainnet build does not carry (`ops/mainnet-build.ts` refuses it), and the pool pages (shadows 1 to 8) by the admin's `add_pool_page_v4` and `grow_pool_page_v4`, with the pool turned on only by that same test seam. So the real migration must create the sidecar and the eight pages itself, sealed and paid by the exchange, and turn the pool on; nothing on a mainnet build does it today. A later growth of the ledger must grow the sidecar by the same rows in the same instruction: every call that names the sidecar checks its length exactly against the ledger's seats (`ready_sidecar`, `programs/noirwire-orderbook/src/pool.rs`: `96 + 128 * seats`, else `WrongSize`), so a ledger grown alone stops every call that names the pool. On the next layout nothing grows the ledger today: `extend_ledger` is `Gate::ActiveOnly` and `extend_ledger_v4` (11.5) is not built.

There are exactly 23 shadows plus the Migration account. Old accounts read by the migration: Exchange (596), Ledger, Market of the market (160, holds the parameters and the price), Book (131,160), Trigger book (7,174,392), old Stats (160), layout-scan (32, optional), the custody token account (165). Old accounts closed at retire: trigger book, old stats, layout-scan. Which instruction lists which account is the "Accounts" column of 9.1 and 9.3 and the loaded-byte figures of section 6; no migration instruction reads an account that is not in its list.

### 5.1 Stages

| Stage | Layout | Migration step | What is true |
| --- | --- | --- | --- |
| S0 live | `NWX3` | no account, or step 0 after an abort | Old program served by the new executable. No shadow exists |
| S1 prepared | `NWX3` | 1 | `begin` ran. Shadow accounts are created and grown. Everything old still works, including trading, which changes the ledger and the books |
| S2 counting | `NWM4` | 2 | `freeze_v4` ran. Exchange paused. The count pass runs; the old accounts are now immutable |
| S3 converting | `NWM4` | 3 | count done and accepted. Seats, then records, then globals are converted, in that order |
| S4 verifying | `NWM4` | 4 | converted. Two verify passes at distinct slots; no shadow can change |
| activation | `NWM4` to `NWX4` | 4 to 5 | one write of one field |
| S8 aborting | `NWM4` or `NWX3` | 8 | the exclusive abort state (9.1): activation is impossible in it |
| A0 activated | `NWX4` | 5, 6, 7 | paused. Exits run (class `Exit`); admission is off (`core4` clear). Retirement may run at any time |
| A1 opening | `NWX4` | 5 to 7 | features are opened one at a time (section 15) |

The two points of no return of the earlier upgrade (activation and the first user action on the new layout) become one: **activation**. Before it, abort restores service in a bounded number of calls, and no old byte has changed since the freeze but the take profits and stop losses the clearing step dropped (9.6), which stay dropped. After it, only forward repair exists.

### 5.2 The manifest (`begin_migration_v4`, `freeze_v4`)

The manifest is a **structural commitment**, not a copy of live values. `begin_migration_v4` computes `manifest_hash` = sha256 over this canonical byte string and stores it; `freeze_v4` recomputes it from the actual accounts and refuses (`MigrationManifest`) on any difference:

`"nwmanif1"` || `Exchange.admin` (32) || `Exchange.collateral_token` (1) || the raw `Exchange.tokens` table || `Exchange.perp_markets` (1) || `Exchange.seat_capacity` (4 LE) || the ledger account length (8 LE) || the market's `market_id`, `kind`, `base_token`, `quote_token` (4 bytes), `tick`, `base_lot`, `min_size`, `min_notional` (4 * 8 LE) || the trigger book's `version` (4 LE), `seat_capacity` (4 LE) and account length (8 LE) || the custody token account address (32) and its mint (32).

Excluded on purpose, because normal operation in S1 changes them or the conversion reads them at the freeze: every balance, seat, order and price; fee, margin and band settings; `status`, `oracle_health`, `paused`, `seats_opened`, `seats_day`, telemetry. The commitment binds the **final** structure only: a structural change in S1 that is later reversed is harmless because the shadows were sized for the final structure; history is not part of the guarantee.

`begin_migration_v4` also records `seat_rows`, `seat_capacity`, `pilot_cap`, `begun_slot`, `begun_time` and the single migrating market, and refuses (`MigrationManifest`) unless the exchange is on `NWX3` and holds exactly one perp market and no spot market, and (`MigrationMeter`) unless `1 <= pilot_cap <= BOOKED_CEILING`. Whether `pilot_cap` is at least the booked sum **cannot** be known before the freeze: the definitive check is the end of the count (C11), where the owner restarts at step 1 with a higher cap (file 02 7.4 states the same). Sponsor lamports are **not** compared: the exchange's balance legitimately changes with every rent payment, so rent is checked per create, per grow and per close (9.2), never as a manifest equality.

### 5.3 Rules (numbered, testable)

M1. Every migration instruction takes `nonce u32` and refuses a value different from `Migration.nonce` (`MigrationNonce`). Only the call that completes an abort increments it.
M2. Every migration instruction is signed by `exchange.admin` and refuses otherwise (`NotAdmin`).
M3. Every migration instruction is atomic and cursor-checked: it names the cursor it expects, refuses a different one with `MigrationCursor` (217), does its work, and advances the cursor and every working sum **in the same instruction**. A call whose response was lost is detected by the cursor having moved; the client re-reads the record and resumes. A failed instruction changes nothing. A call that finds its work already done changes nothing and succeeds only when its named cursor equals the record's.
M4. **Order.** The only order is: count (step 2) then seats then records then globals (step 3, each part gated on the previous `done_bits` bit, else `MigrationIncomplete`) then verify (step 4). `convert_seats_v4` refuses once bit 2 is set; `convert_triggers_v4` needs bit 1; `convert_globals_v4` needs bits 1 and 2 and runs its six parts strictly in order 0 to 5 (`part_bits` bit p needs bits 0 to p - 1). The call that finishes part 5 sets `done_bits` bit 3, sets `step = 4`, and resets every working field, in one write. There is no other transition into step 4.
M5. No migration instruction before activation writes an old account other than `Exchange.layout` (freeze, abort), the exchange's lamports for rent, and, as built, the trigger books, from which `clear_triggers_v4` drops every take profit and stop loss (9.6). The other old accounts are read-only in every account list. An abort does not bring a dropped record back: it gives back the seats, the markets, custody and the pause exactly as the freeze found them, and a trigger book holds only records it held at the freeze, so a trader whose take profit or stop loss was dropped sets it again.
M6. `freeze_v4` requires: `exchange.paused` (`MigrationNotPaused`); ledger header `reconcile_cursor == 0` (`MigrationUnexpected`); the recomputed manifest equal to `manifest_hash` (`MigrationManifest`); the shadow set complete from the **Migration bits only** (`shadow_full` bits 0 to 22 all set, `shadow_perm` consistent with the matrix, `page_capacity` nonzero for pages 1 to 8; every create and grow call set its bit only after reading that account's tag, `ready`, owner and exact length itself, so the freeze needs none of the 23 accounts in its list); the funding rule of 7.6 for the market; and it inventories, from the actual lamports of the listed old accounts and their permission accounts, `retire_expected` (an absent account is 0). It writes `Exchange.layout = NWM4`, `step = 2`, `frozen_slot`, `frozen_time`, and nothing else on any old account.
M7. `count_v4` runs at step 2. It is read-only on every old account and writes only the Migration account. It refuses every condition of section 5.4 before the first conversion; on the first refusal it writes nothing further and the owner chooses abort or a fix. It ends by copying the working sums into the reference fields (`baseline_booked`, `ref_seat_digest`, `ref_record_digest`) and setting `done_bits` bit 0 and `step = 3`; it first requires `work_base_sum == 0` and `work_long == book.open_interest` (the marks-cancel argument of 7.7 holds only then).
M8. `convert_*` and `grow_shadow_v4` follow M4. `grow_shadow_v4` is callable at steps 2 and 3 for pool pages and the heap only, and refuses at step 4 so that nothing under verification can change.
M9. **Verification** (section 5.5): `verify_v4` runs at step 4 in three kinds (seats, records, globals). A pass is complete when all three kinds finished clean (`sealed_bits == 7`) and the working digests equal the reference digests; the completing call increments `pass`, writes `verified_slot`, clears `sealed_bits` and every `work_*` and `verify_*` field. The second pass must start at a slot strictly greater than `verified_slot` (`MigrationBatch`). A mismatch anywhere refuses the call and changes nothing.
M10. `activate_layout_v4` requires: `step == 4` (so never in step 8), `pass == 2`, `sealed_bits == 0`, `done_bits` bits 0 to 3 all set, every `shadow_full` bit set and no shadow bit missing, the custody token balance read now **at least** `baseline_booked` (`MigrationMeter`; it may be higher, because a plain token transfer into custody during the freeze is surplus, never an error), the meter in its list equal to the values 7.7 writes, and the exchange paused. It writes `Exchange.layout = NWX4`, sets `step = 5`, and nothing else on any old account.
M11. After activation the migration record is the only thing that remembers the migration. `retire_v4` closes the old accounts one per call and records its receipts. Retirement is **not** a precondition of `core4` or of any exit (3.2): a failed or skipped close can never lock the exchange.
M12. Abort is allowed at steps 1 to 4 and never after activation (`MigrationStep`). It is exclusive with activation through step 8 (9.1).
M13. A migration instruction after activation other than `retire_v4` is `LayoutAlreadyActive` (176); before `begin`, `MigrationStep`.
M14. Count, convert and verify never read a view or an order-key account. Views are upgraded after activation (section 8).
M15. Streaming. No migration instruction copies a seat row, a record or a page out of account data: seat and record work uses borrowed slices and streams its hashes and sums, because 256 seats are 77,824 bytes and 4,096 records are 327,680 bytes, each more than the 32 KiB heap. A local tally array is at most 256 bytes.

### 5.4 What cannot migrate

The count pass refuses with the named error and writes nothing further (a refusal is a stop):

C1. Any spot market, or more or fewer than one perp market (`MigrationSpotMarket`, `MigrationManifest`). Also any seat with a **non-collateral** token balance: for every token index other than `Exchange.collateral_token`, `spot[t].available` and `spot[t].locked` must be 0 on every seat (`MigrationUnexpected`). The old `deposit` could credit a spot balance of any registered asset (code `instructions/trader.rs:505-535`), and the new layout withdraws collateral only, so such a balance must be drained before the freeze. **As built this rule is not needed and not applied** (9.6 wins): spot markets stay, and the next layout holds and pays out a balance of any registered token. The seat is read in place, so its `spot` balances cross the switch untouched; `deposit_v4`, `withdraw_v4` and `withdraw_by_key_v4` take any asset, as the live calls do, and book only the collateral token to the meter (file 02 7.3); `cancel_order_v4` and `cancel_all_v4` cancel on any market, so a spot order's lock is released after the switch as before it. The census therefore reads only the collateral token's balance and neither refuses nor books another (`crates/engine/tests/migration.rs`, `a_balance_of_another_token_is_read_past_and_left_out_of_the_booked_sum`); the move's story deposits one before the freeze and withdraws it after the switch, custody of that mint falling by the amount and the meter unchanged (`tests/v4/migration.ts`).
C2. The market is not finalized or not ready, or its `oracle_health` is not healthy, or it has an incident hold, or `uncovered_shortfall` greater than zero without being mirrored (`MigrationMarketNotHealthy`). Mirrored shortfall is allowed (7.5). In addition the **flat debt** must reconcile: the sum over seats that hold no position in any market of `max(0, -collateral)` must equal the market's recorded `uncovered_shortfall` (`MigrationUnexpected` otherwise).
C3. The old trigger book is not exactly the shape the loader requires: `version == 2`, `seat_capacity == MAX_SEATS` (34,492), account length 7,174,392, and each heap's stored length consistent with the active records carrying that heap tag (`MigrationUnexpected`). The **ledger's** row count is not compared with the book's capacity (the book is always maximum); the count distinguishes the active rows (`seat_rows`) from the allocated capacity: every slot at index `seat_rows` or above must have a zero owner and two zero records, and no heap entry may name such a slot (the unused tail is scanned and digested like the rest).
C4. An active record with `heap == 0`, with a heap tag above 3, with a flag bit outside `ACTIVE|BELOW|WHOLE|LONG|UNFILLABLE|BLOCKED` (63), or with `perp_slot >= 4`, or `size` above `u32::MAX`, or `generation > GENERATION_MAX`. **Direction is tested only against the price heaps:** heap tag 1 (above) requires `BELOW` clear, heap tag 2 (below) requires `BELOW` set, heap tag 3 (the time heap) accepts either, because a retry keeps its direction flag (code `triggers/heap.rs:375-395`). The old engine keeps every active record in a heap, so a record without one is corrupt and is never silently repaired.
C5. A valid record whose `LONG` flag does not equal the sign of the position base in its slot.
C6. A seat whose identity bytes are out of range: `generation > GENERATION_MAX` (code `crates/engine/src/state.rs:187`), `next_free > MAX_FREE_LINK` (34,493, code `state.rs:190`), or `slot_orders > 32`.
C7. **Order counts, per seat and per market.** The count walks the book once per 256-seat batch and tallies, in a 256-byte local array, the resting orders of each seat in the batch (every order's seat index, side and slot checked); the tally must equal that seat's `slot_orders` for the market's slot, and a seat with orders must be open and tagged for the market. The batches' tallies sum to `orders_total = bid_count + ask_count`, and a book order naming a seat at or above `seat_rows` refuses. A pair of seats reporting 1 and 2 whose actual counts are 2 and 1 therefore refuses even though the sums agree.
C8. **Capacity, from persisted numbers.** The count computes `page_need[p]` (the pool slots the converted records and positions take on page p + 1, plus one backstop slot where 7.3 applies, with the two protection places of file 01 6.6 P1 for every converted position), reading `page_capacity[p]` and `Root4.pool_reserve` from the record and Root4. It refuses `MigrationCapacity` unless `page_need[p] <= page_capacity[p] - pool_reserve` for every page (file 01 9.1), and unless the heap needs fit: live records are at most the heap's created capacity (at most 8,192; a place takes no heap entry, file 01 6.6). No valid record is dropped to make it fit. The owner sizes the pages from the plan output before the freeze and may re-grow a page at step 2 (M8).
C9. The market's `open_interest_cap` or live open interest exceeds `OI_CAP_CEILING`, or `position_cap > open_interest_cap` (`MigrationOpenInterest`), per file 02 H2.
C10. The funding rule (7.6) at freeze.
C11. The meter: `baseline_booked` negative or greater than the custody token balance, or greater than `BOOKED_CEILING` or greater than `pilot_cap` (`MigrationMeter`). `pilot_cap` was bounded above at `begin`; this is the definitive lower-bound check.
C12. The base arithmetic: `work_base_sum == 0` and `work_long == book.open_interest` (M7), else `MigrationUnexpected`.

Stale records are not a refusal. A record is **stale** when its identity no longer matches (code `triggers/rules.rs:122-149`): the seat is not open, the seat owner differs from the slot owner, the seat has no slot for the market or its base is zero (flat), the physical slot differs, `seat_epoch` or `generation` differs, or the side differs; or it is **expired**: `expiry != 0 && frozen_time > expiry`. The old engine never fires a stale record either, so it is counted in `stale`, dropped, and reported in the verification output. It is distinguished from a **corrupt** record (C4, C6), which refuses.

### 5.5 Verification is independent of conversion

The verifier does not call the writer functions of `convert_*`. It rebuilds the expected value of each field from the **old** accounts with its own field-by-field builders written from the tables of section 7 (a second implementation, tested to disagree with a deliberately corrupted converter), and compares the stored new bytes to them. Each kind lists its own accounts (section 6 matrix) and compares:

- **Seats (kind 0)**, per seat row from `verify_seat`: the whole sidecar row byte for byte; every bucket; the overflow chain (seat 1: one flat pinned slot); and the **per-seat valuation** of 7.7 under the old rules (old seat bytes and the Book's `funding_index`) against the new `seat_equity` and `seat_initial_margin` computed from the converted state and the risk row of the market, at the one frozen mark; raw values are compared even if a mark would have aged out during the pass (staleness is not a verification failure). While walking it accumulates `work_booked`, `work_base_sum`, `work_long`, `work_seat_digest` and the order tally of C7.
- **Records (kind 1)**, per old entry from `verify_entry`: validity under the identity rules; for a valid record the exact new exit body at the handle stored in the sidecar (every field of 7.4), the bucket's `exit_count` and list order, the heap entry (its `where` region, its tie) and the pool slot's claim; for a stale record, that nothing was converted for it. It accumulates `work_record_digest`, `work_live`, `work_stale`, `work_verified`. At the end: heap audit (every entry names a live record whose `where` equals its region, lengths add up to `records`, no free slot is referenced) and the pool accounting (every slot of every page is free, in a chain, or in a heap entry).
- **Globals (kind 2)**, once per pass: Root4 masks and every default; `MarketExt`; the risk row of the market against its sources (the Market's price and parameters, and the Book's `funding_index`, copied exactly); Stats4 columns against the old Stats (`dev_activate_v4` creates Stats4 with zero open interest; the real migration must copy open interest per market); the meter equal to `baseline_booked`, `cap` = `pilot_cap`, `stage` 0; the house registry entry 0; the cursor bytes of file 03 3.2; the backstop slot; the sidecar prefix (`capacity` and `rows_ready` against the record, every other prefix byte zero). It checks that each market's base sum is zero and its long sum equals `Book.open_interest` and Stats `open_interest`, so that the "marks cancel" argument of 7.7 is proved, not assumed.

Per-seat comparison, not totals: two seats exchanging value fail it. At the end of a kind the working digests are compared to the reference digests (`MigrationDigest`); a kind that passes sets its `sealed_bits` bit, and the pass completes as in M9. Activation checks the sealed results, since it cannot hash accounts it does not list.

---

## 6. Batch bounds and the cost of each call

All figures are derived from the account sizes below and the measured limits of fact 5. Compute is not measured: every batch size is (proposed) and the rehearsal must measure it (section 14, R6). Loaded bytes count whole accounts (fact 5).

Sizes (derived): ledger 10,485,616 at 34,492 seats; sidecar `96 + 128 * 34,492 = 4,415,072` (262,240 at 2,048 seats); ledger plus sidecar 14,900,688; old trigger book 7,174,392; old book 131,160; market 160; pool page at 4,400 slots 563,328 (with its 64-byte tail, file 01 4), eight pages 4,506,624 (at the 32,768-slot maximum 4,194,432 each, 33,555,456 for eight); heap at cap 587 30,588 (cap 16,463, two entries a seat of 8,192 seats: 856,140; cap 68,991, two a seat of 34,492: 3,587,596); exchange 596; Migration 576; Root4 256; custody token account 165.

| Instruction | Per call | Writable (incl. fee payer) | Keys | Loaded bytes, worst (derived) | Work bound |
| --- | --- | --- | --- | --- | --- |
| `begin_migration_v4` | once | 4 (admin, exchange, migration, rent vault) | 11 | exchange 596 + migration 576 + market 160 + ledger 10,485,616 + trigger book 7,174,392 + custody 165 = **17,661,505** | constant |
| `shadow_create_v4` | one target (two instructions per transaction) | 6 (admin, exchange, rent vault, migration, target, permission) | 10 | small | constant |
| `grow_shadow_v4` | one grow of at most 10,240 bytes | 5 (admin, exchange, rent vault, migration, target) | 7 | small | constant |
| `init_root4_v4` | once | 16 (admin, exchange, migration, rent vault, root4, meter, house, stats4, cursor, 7 risk pages) | 19 | 596 + 576 + 256 + 88 + 280 + 928 + 88 + 5,600 = 8,412 | constant |
| `freeze_v4` | once | 3 (admin, exchange, migration) | 14 | exchange 596 + migration 576 + ledger 10,485,616 + market 160 + book 131,160 + trigger book 7,174,392 + old stats 160 + layout-scan 32 + custody 165 = **17,792,857**, plus the (small) permission accounts of the three closable old accounts | constant |
| `count_v4` seats | 256 seats | 2 | 8 | ledger + market + book + exchange + migration + root4 = **10,618,364** | 256 seats * about 700 compute units, plus one book walk of at most 4,096 orders * about 100 (both proposed) |
| `count_v4` records | 2,048 entries examined | 2 | 7 | ledger + trigger book + market + exchange + migration = **17,661,340** | 2,048 entries * about 150 |
| `convert_seats_v4` | 256 seats | 3 (admin, migration, sidecar) | 7 | ledger + sidecar + exchange + migration + root4 = **14,902,116** | 256 * about 1,800 |
| `convert_triggers_v4` | at most 2,048 entries examined and at most 16 records converted | up to 12 (admin, migration, sidecar, heap, up to 8 pool pages) | 18 | ledger 10,485,616 + sidecar 4,415,072 + trigger book 7,174,392 + heap 30,588 + 8 pages 4,506,624 + market 160 + exchange 596 + migration 576 + root4 256 = **26,613,880** (25.4 MiB); with maximum pages and heap cap 8,192: **56,058,172** (below 67,108,864) | 2,048 * about 150 + 16 * about 20,000 = about 627,200 |
| `convert_globals_v4` | one part per call | 17 (admin, migration, sidecar, pool page 2, stats4, root4, meter, house, cursor, market ext, 7 risk pages) | 23 | ledger + sidecar + pool page 2 + market + book + old stats + stats4 + root4 + meter + house + cursor + ext + 7 risk pages + exchange + migration = **15,604,164**, or **19,235,268** with page 2 at 32,768 slots | constant |
| `verify_v4` seats | 256 seats | 2 | 11 | ledger + sidecar + exchange + migration + market + book + risk page 0 + root4 + pool page 2 = **15,597,564**, or **19,228,668** with the maximum page | 256 * about 2,500 |
| `verify_v4` records | 2,048 entries examined, at most 16 records verified | 2 | 18 | as `convert_triggers_v4`: **26,613,880** / **56,058,172** | about 627,200 |
| `verify_v4` globals | once per pass | 2 | 23 | as `convert_globals_v4`: **15,604,164** / **19,235,268** | constant |
| `activate_layout_v4` | once | 3 (admin, exchange, migration) | 6 | exchange + migration + meter + custody = 1,425 | constant |
| `retire_v4` | one old account | 5 (admin, exchange, migration, target, permission) | 9 | the target (trigger book 7,174,392, or 160, or 32) | constant |
| `abort_migration_v4` | up to 4 shadows | up to 12 | 14 | small (the shadows are not loaded: only their lamports and keys are read) | constant |

Two limits are never exceeded: 17 writable accounts (the largest, `convert_globals_v4`; `init_root4_v4` has 16) against 37, and 56.1 MB loaded against 64 MiB (both derived from the account lists; the 37-writable and 64 MiB limits themselves were measured on the local rollup). Every figure above is for **one** market; with a second market the freeze and the globals calls would exceed the loaded limit, which is why the migration is restricted to one (section 17). The fee payer is counted.

**Call counts (derived).** Seats: at 2,048 seats, 8 calls per pass; at 34,492 seats, 135 calls per pass (34,492 / 256 = 134.7). The seat work is four passes (count, convert, verify twice): 32 calls at 2,048 seats and 540 at 34,492. Records: the book has `34,492` slots of two entries, 68,984 entries, scanned in full every pass (the unused tail included); at 2,048 entries per call that is 34 calls per pass (68,984 / 2,048 = 33.7), and a pass also needs at least `ceil(live / 16)` calls to convert or verify its records. At launch (few or no live records: the live market has open interest 0) the four record passes cost 4 * 34 = 136 calls. At the heap maximum of 8,192 live records one conversion pass needs 512 calls and each verify pass 512: 34 + 512 + 2 * 512 = 1,570. Globals: 6 convert calls and 2 verify calls (one per pass). **Frozen total at launch size** (2,048 rows, few records): 32 seat calls + 136 record calls + 8 globals + freeze + activate = about 178 calls; at 34,492 rows about 686; with 8,192 live records about 1,610. Each count above is at most the per-call compute bound of its row at half the measured limit (R6), and a dense and a sparse trace are both rehearsed (R3). Creates: the sidecar at 2,048 seats is `262,240` bytes, 25 grows after the first 10,240 (derived: (262,240 - 10,240) / 10,240 = 24.6); a pool page of 4,400 slots (563,328 bytes) is one create plus 54 grows of 80 slots after the first 79 (derived: (4,400 - 79) / 80 = 54.01), so eight pages need 440 grows; the heap at cap 587 needs 2 grows. With four different targets per transaction, the 440 + 25 + 2 grows are at least 117 transactions (467 / 4), and 110 of them are page growth. The sidecar at 34,492 seats needs 430 grows.

---

## 7. Field-by-field mapping, old to new

### 7.1 Seats and sidecar rows

For every ledger seat row i (free, reserved or open, `0 <= i < seat_rows`) `convert_seats_v4` writes sidecar row i. The ledger is not written.

| Sidecar field | Value |
| --- | --- |
| buckets 0 to 3 | zeroed; exit handle null (D1), `exit_count` 0, `cash` 0, `mode` 0 (cross), `bflags` 0 |
| `overflow_head` (96), `overflow_count` (120) | null, 0 |
| `incarnation` (112) | 1 if the seat status is open (`SEAT_OPEN` 1), reserved seats 0 and 1 included; 0 if free (`SEAT_FREE` 0) |
| `taker_mask` (104) | the old seat byte 120 (`taker_markets`) as u64 |
| bytes 116 to 119 | zero (reserved) |
| maker mask | old byte 112 is not read by `_v4` (see 7.5 for the access rule) |
| `shared_count` (121) | 0 |
| `flags` (122) | seat 1 (insurance): bit 0 house; every other seat 0. Fee seat 0 has no flag |
| everything else | zero |

The same pass writes the sidecar prefix once (`capacity` = seat capacity, `rows_ready` = `seat_rows`, every other prefix byte zero; file 01 3.2).

Old seat bytes 112 and 120 are left in place and never read by a `_v4` instruction. **Cut:** the earlier plan to zero them at retire is dropped, because nothing reads them and a bulk write to the ledger after activation buys nothing. Seat bytes 113..119 and 121 carry the generation extension and stay.

Two requirements: `take_seat` increments `incarnation` of the existing row, so a free seat's row is zero (incarnation 0) and needs no initialisation (D1); and seat 1's incarnation is 1 so that `init_root4_v4`'s house entry 0 `(seat 1, incarnation 1)` matches (D8).

### 7.2 The old stats record

`["stats"]` holds `orders`, `fills`, `volume[8]`, `open_interest[8]` (code `state.rs`, 160 bytes). `convert_globals_v4(part = 3)` copies them into the matching columns 0..7 of Stats4 (columns 8 to 55 start zero). Old `["stats"]` is closed at retire.

### 7.3 Insurance seat backstop slot

If the migrating market has no inline tagged slot on seat 1, `convert_globals_v4(part = 4)` claims one pool slot on seat 1's home page (page 2) and writes a flat overflow position (zero base, zero quote, checkpoint equal to the market's current `funding_index`), pinned (D2). No old ledger byte is written. `house_net_lots` in `MarketExt` is the base of the seat's slot (zero when flat). A market whose slot cannot be claimed refuses at count (C8, `page_need`). The claim is deterministic (the lowest free slot of the page's free list) and the part is guarded by its `part_bits` bit, so a replayed call finds the bit set and allocates nothing.

### 7.4 Trigger records

The old record has 80 bytes (code `crates/engine/src/triggers.rs`): `trigger_price` at 0, `worst_price` 8, `size` 16, `expiry` 24, `next_attempt` 32, `seat_epoch` 40 (u32), `generation` 44 (u32), `record_version` 48 (u32), `pos` 52 (u32), `sequence` 56 (u32), `flags` 60, `perp_slot` 61, `heap` 62, padding 63, `secret` 64 (16 bytes). Flags: ACTIVE 1, BELOW 2, WHOLE 4, LONG 8, UNFILLABLE 16, BLOCKED 32. `heap`: 0 none, otherwise heap index plus one (ABOVE 0, BELOW 1, TIME 2, so values 1, 2, 3).

**Where a record is in the account (code `triggers.rs:241-274,319-327`).** Account offset of slot `i` is `56 + 192 * i` (16 account header, 40 engine header). Within a slot the 32-byte owner is first, the take profit follows at `+32` and the stop loss at `+112`. The record of `(seat, which)` is at `56 + 192 * seat + 32 + 80 * which`. The entry index is `seat * 2 + which`. The three heaps follow the slots, `4n + 4n + 8n` bytes.

Conversion of every valid record (live, not stale, not expired at `frozen_time`, ACTIVE):

| New field | From |
| --- | --- |
| `trigger_price`, `worst_price`, `size`, `expiry`, `next_attempt` | copied |
| `key_epoch` | `seat_epoch` |
| `economic_gen` | `generation` |
| `secret` | copied (16 bytes) |
| `tie` | `(sequence << 18) \| entry`, with `entry = seat * 2 + which` (which: 0 take profit, 1 stop loss) |
| `flags` bit 0 WHOLE | WHOLE |
| `flags` bit 1 BELOW | BELOW |
| `flags` bits 6 and 7 | UNFILLABLE (bit 6), BLOCKED (bit 7) |
| LONG | no bit: count check C5 requires LONG to equal the sign of the position base, then the bit is dropped (file 01 6.2) |
| `where` | old `heap` 1 (above) gives 1, `heap` 2 (below) gives 2, `heap` 3 (time) gives 5 (retry). A stop entry (3, 4) does not exist before activation |
| status | none stored: a record in `where` 5 is retrying, any other is armed |
| `exit_kind` | take profit 1, stop loss 2 |
| `share_bps` | 0 (standalone: the record carries its own `size`) |
| `cum_opening_fills`, `executed_lots`, `parent_seq` | 0 |
| placement | one bucket per `perp_slot`; list order take profit then stop loss; `exit_count` of the bucket 0 to 2 |
| every position | inline (no overflow) |

Dropped: `record_version`, `pos` (the heap position is rebuilt), the header's `next_sequence`, `sweep_cursor`, `fair_cursor`.

**The scan cursor.** `convert_triggers_v4` and `count_v4`/`verify_v4` records walk entries in ascending order. A call examines at most 2,048 entries and converts at most 16 records; it stops at whichever bound it meets first and sets the cursor to the entry **after the last one it examined**, so the cursor can pass stale or empty entries between live ones but never skips a live unconverted entry (it stops after the 16th live conversion even if the 2,048 examined are not used up). A call that finds no live entry in its window still advances the cursor by the window. Conversion needs the seats converted first (M4), so the bucket of a seat has its zero state before its first record lands.

Retry priority is preserved: the retry heap key is `next_attempt`, ties break on the new `tie`, which keeps the old order `(sequence, entry)`.

**Tie packing is exact (derived).** `entry < 2^18` because `34,492 * 2 + 1 = 68,985 < 262,144` (the largest entry is 68,983). `sequence` is a u32, so the largest tie is `(2^32 - 1) * 2^18 + 68,983 = 1,125,899,906,649,463`, which is below `TIE_NEW_BASE = 2^50 = 1,125,899,906,842,624`; the margin is 193,161. Every later tie is at least `2^50`.

Heap build: the converted entries are inserted by the new heap's own insert, in order of the old scan (entry index ascending), never by copying heap arrays. The pool slot is claimed on the owner's home page, lowest free slot first. At the end of the pass the new heap passes its own audit or `verify_v4` refuses `HeapCorrupt` (185).

### 7.5 Markets and the root

| New | From |
| --- | --- |
| `Root4.created_mask`, `Root4.perp_mask` | the one market's bit and `Exchange.perp_markets` (u8 to u64) |
| `MarketExt[m]` | as `create_market_v4` writes it for a crypto market with session open (file 05, 5.2 defaults): asset_class 0, `exit_limit` = `Root4.exit_limit_default`, interest, skew, multiplier and scale from the defaults, `funding_touch` 0 (not started, D5), `house_net_lots` from 7.3 |
| risk row of market m (page `m / 8`, row `m % 8`, so page 0 row 0 for SOL) | `mark`, `publish_time` (from the Market's price), `shortfall` (mirror of `MarketParams.uncovered_shortfall`, never cleared), `funding_index` (copied from the Book, exactly), `max_age`, `im_bps`, `mm_bps`, `close_guard_bps`, `status`, `oracle_health`, `effective_session` open, `kind`; the page's `present` bit 0 set |
| `Book` | retained, including `funding_index` and `funding_carry`; `traded_premium` and `traded_size` are not read by `_v4` and are left as they are |
| `Market`, `Tape`, `Price`, ledger, `Exchange` | retained |
| `MarketParams.access` bit 0 (makers listed) and each seat's maker byte | ignored by `_v4` from activation: any seat may rest orders (owner open point 5, section 18). Staged opening (section 15) keeps the pool-claim, exit and shared-budget bits off, so the only resting capacity a stranger can take at activation is the book itself; the rehearsal fills it (R9). The value is recorded in the plan output; bit 1 (takers listed) is kept |
| resting orders and `slot_orders` | unchanged and grandfathered; an order below the new minimum notional keeps resting until it fills or is cancelled (file 07 permits it) |
| `Stats` | 7.2 |

### 7.6 The funding rule at freeze

The old funding step runs only when `elapsed >= funding_interval`, the price is healthy and fresh; its raw step depends on `traded_premium` P (code `crates/engine/src/funding.rs:53-89`). The old step also **refuses a paused exchange** (code `funding.rs:65-82`), so an overdue step cannot be run after the pause. The rule is therefore:

F1. The freeze refuses with `MigrationFundingPending` if `P != 0`. The owner runs the old `update_funding` (callable in S1) **before** pausing, in the same transaction as `set_paused` where the tooling allows it, and the freeze rechecks `P == 0` under the pause. With `P == 0` and `traded_size == 0` the raw step is zero and the carry is unchanged (code `funding.rs:35-48,89-120`): a due zero-premium step would only reset the size and the time, which `_v4` never reads, so nothing needs to run and nothing is lost.
F2. **Cut:** the earlier "accept a partial interval and drop it" option, its mask argument and its three record fields. Waiting for or running the old step is the only path.
F3. `Book.funding_index` and `funding_carry` are copied by retention and copied exactly into the risk row.
F4. The new accumulator starts as a **window reset** of file 05 6.4, performed at the first touch (the first `update_funding_v4` or the first call that touches the accumulator): `funding_window_start = now`, `funding_touch = now`, `funding_integral = 0`, `funding_due = ceil_to_hour(now + 3600)` with `ceil_to_hour(t) = floor((t + 3599) / 3600) * 3600`. It does not move the index. A first touch at 12:59:59 (second 46,799 of the day) gives `funding_due = floor((46,799 + 3,600 + 3,599) / 3,600) * 3,600 = floor(53,998 / 3,600) * 3,600 = 50,400`, which is 14:00:00, so the first window is 3,601 seconds, not an hour plus one second of charge after a 12:00 start. `update_funding_v4` before that moment answers "not due", which is the expected healthy result of the first call after unpausing (section 15, step 2). As built (file 05 6.9) none of this is built: there is no `funding_touch`, no `ceil_to_hour` and no "not due" answer. The clock starts at the attach while `new_funding` is set, or at the first call after the bit is set; steps end at the multiples of the market's `funding_interval`; and a call before a step ends succeeds and writes nothing.

### 7.7 The custody meter

Define for every seat the book value (file 02, I1'): `collateral + spot[collateral_token].available + spot[collateral_token].locked + sum over its position slots of (quote - base * (F_m - checkpoint))`, with `F_m` the market's `funding_index`. Because the bases of all seats sum to zero in every market (C12, checked, not assumed), marks cancel. `count_v4` and `convert_seats_v4` accumulate the sum of this quantity over every seat (free and reserved seats contribute zero or their stored balance, insurance and fee included) into `work_booked` as a 16-byte integer; `count_v4` copies the final value to `baseline_booked` and reads the custody token balance into `baseline_custody`.

Required (C11): `0 <= baseline_booked <= custody balance`, `baseline_booked <= BOOKED_CEILING`, `baseline_booked <= pilot_cap`. The difference `custody balance - baseline_booked` is the surplus; it is reported to the owner, never credited.

`convert_globals_v4(part = 5)` writes `booked = baseline = baseline_booked`, `cap = pilot_cap`, `high_water = booked`, `inflow_total = outflow_total = 0`, `stage = 0`, and the cursor's `unswept` stays 0 (file 03: no credit existed before). `activate_layout_v4` re-reads the custody balance once more (M10).

---

## 8. The view upgrade

Old view (`ViewData`, code `programs/noirwire-orderbook/src/state.rs:353-368`, 3,736 bytes): owner at 16 (32 bytes), order keys at 48 (4 keys of 32 = 128), seat at 176 (u32), owner nonce at 180 (u32), **results written at 184 (u64, 8 bytes)**, results at 192 (16 results of 64 = 1,024, so to 1,216), snapshot at 1,216 (2,512), `used` at 3,728 (8 bytes), total 3,736. New view: the snapshot is 3,632 bytes (file 02 and file 07), so `used` moves to 4,848 and the account is 4,856 bytes (derived: 1,216 + 3,632 + 8). A zeroed snapshot decodes as "not synced yet" until the first `sync_view_v4` writes it (file 07 7: `flags` bit 0 clear and `captured_at` 0).

`upgrade_view_v4` (class `Exit`): signer is the view's owner or one of its order keys, authenticated **against the view's own bytes** (owner at 16, keys at 48); accounts view (w), exchange (w, sponsor), rent vault (w), magic program, signer (w); W = 4 (view, exchange, vault, signer), keys 5. There is **no ledger** in the list, so the upgrade never depends on the seat. Argument: none. Rules:

U1. The view exists, is at length 3,736 and schema byte 0 with the view tag, and the signer matches its owner or an order key. **No seat is required:** a view whose seat was swept off, a used view with no seat, and a view of an open leveraged seat are all upgradable. Anything else is `SchemaUnknown` (215).
U2. Read `used` from offset 3,728. Resize to 4,856 in one growth step (1,120 bytes, below 10,240). Zero bytes 1,216 to 4,848. Write `used` at 4,848. Set schema byte to 1.
U3. Preserved byte for byte: owner (16), order keys (48), seat (176), owner nonce (180), results written (184, **all eight bytes**), results (192 to 1,216). A test sets `results_written` above 2^32 and checks it survives.
U4. Idempotent: schema 1 refuses (`SchemaUnknown`). No expiry or replacement argument is needed.
U5. **What a schema-0 view may do without an upgrade** (so that nobody pays a fee to get their money out or to protect a position): `withdraw_v4` and `set_order_keys_v4` / `set_order_keys_signed_v4` (owner-signed, touching only bytes below 1,216), `cancel_order_v4` and `cancel_all_v4` signed by an order key or the owner (they read the keys and the seat index below 1,216, write their result into the results ring below 1,216 and skip the snapshot), `vault_cancel_v4` (it reads no view at all), `close_unused_trader` (its loader accepts both schemas, D12) and `upgrade_view_v4`. Every other order-key `_v4` instruction and every deposit or credit refuses a schema-0 view with `ViewUpgradeRequired` (225) before any other effect; a depositor with an unseated schema-0 view upgrades first (U1 allows it). The inbox of file 03 treats a schema-0 canonical view as a view with no usable seat: a record bound for credit waits (file 03 5.4 rule 1), and the operator marks such a depositor's records refundable (file 03 4.4); it never fails the call.
U6. Cost: 1,120 added bytes, `1,120 * 32 = 35,840` lamports per view, paid by the exchange sponsor and refundable at close (derived: (4,856 + 60) * 32 - (3,736 + 60) * 32).

Worst-case: 2,048 views upgraded is 73,400,320 lamports (derived: 2,048 * 35,840).

---

## 9. Migration instructions

As built, 9.6 replaces 9.1 to 9.3. All are signed by `exchange.admin` (s, w, fee payer). Every one takes `nonce u32` first. `X` = exchange. All old accounts are listed read-only (the exchange is writable where a table says so). W counts writable accounts including the fee payer. Argument widths are in bytes after the 8-byte discriminator. "Keys" means total account keys including the program.

### 9.1 Preparation, freeze and abort (class `Prepare`, `Setup`, `Frozen`)

| Instruction | Accounts, in order | Arguments | W | Effect |
| --- | --- | --- | --- | --- |
| `begin_migration_v4` | admin (s, w), X (w, sponsor), migration (w; created here or existing), rent vault (w), magic program, system, ledger, market, trigger book, custody token account | nonce u32, `pilot_cap` u64 | 4 | **Three branches.** (a) the Migration account is absent: nonce must be 0; creates it, writes the manifest (5.2), sets `step` 1. (b) it exists at step 0 (after an abort): nonce must equal the stored one; reinitialises every field except `nonce` and the permanent record, writes the manifest, sets `step` 1. (c) it exists at step 1 (refresh): recomputes the manifest, then for every shadow whose required full length changed clears its `shadow_full` bit, and resets no cursor; it never closes anything and refuses if the exchange is not on `NWX3`. Any other step: `MigrationStep` |
| `shadow_create_v4` | admin (s, w), X (w, sponsor), rent vault (w), migration (w), target (w), target permission (w, sealed kinds), permission program, magic program, system | nonce, `kind` u8 (0 sidecar, 1 pool page, 2 market ext, 3 heap), `index` u16 (page id or market id) | 6 | creates one account at `min(full, 10,240)`, sets `shadow_created` (and `shadow_perm`), adds the exchange's lamport delta to `rent_created`; if the account reached full length in this call it sets `shadow_full` (and writes `page_capacity` for a page) after reading the account's tag, `ready`, owner and length |
| `grow_shadow_v4` | admin (s, w), X (w, sponsor), rent vault (w), migration (w), target (w), magic program | nonce, `kind`, `index`, `new_len` u32 (at most the current plus 10,240; at most the full length) | 5 | grows one account, adds the exact lamport delta to `rent_grown`, sets `shadow_full` (and `page_capacity`) when it reaches full length; callable at steps 1, 2 and 3 for the kinds M8 allows |
| `init_root4_v4` | admin (s, w), X (w, sponsor), migration (w), rent vault (w), root4, meter, house, stats4, cursor, risk pages 0 to 6 (all w, new), magic program, system | nonce, `Root4` settings (the writable fields of 4.2) | 16 | `Setup` class, **step 1 only**. Creates and initialises every global (D7, D8, D10) at full length, sets `shadow_created` and `shadow_full` bits 11 to 22, adds the lamport delta to `rent_created`, writes the cursor bytes of file 03 3.2. Keys 19 (16 writable plus the magic program, system and the program) |
| `freeze_v4` | admin (s, w), X (w), migration (w), ledger, market, book, trigger book, old stats, layout-scan (or its empty address), the permission accounts of the three closable old accounts (or their empty addresses), custody token account | nonce, `expected_slot` u64 | 3 | M6; writes `Exchange.layout = NWM4`; `step` 2, `frozen_slot`, `frozen_time`, `retire_expected`; the funding rule of 7.6. Keys 14 |
| `abort_migration_v4` | admin (s, w), X (w), migration (w), rent vault (w), up to 4 shadow targets (w) with their permissions (w), permission program, magic | nonce, `count` u8 (at most 4), `ids` [u8; 4] | up to 12 | **Exclusive abort**, below |

**The abort, exactly.** It is allowed at steps 1 to 4 and 8, never at 5 to 7 (`MigrationStep`), and it is the only instruction that runs at step 8.

1. **Enter.** The first call (step 1 to 4) sets `step = 8` and, **in the same instruction**, clears `pass`, `sealed_bits` and `done_bits`, so no verification result survives and `activate_layout_v4` (which needs `step == 4`) can no longer succeed. Every other migration instruction now refuses with `MigrationStep`.
2. **Close, one shadow at a time, by exact address.** For each of up to four `ids` (a shadow id of 5.0 whose `shadow_created` bit is set and `abort_closed` bit is clear), the call checks that the supplied target is the canonical PDA of that id and, when `shadow_perm` is set, that the supplied permission account is the one derived for it; closes both; adds the lamports **actually received** by the exchange to `rent_aborted`; and in the same instruction clears the id's `shadow_created`, `shadow_full` and `shadow_perm` bits and sets `abort_closed`. A partially grown account has `shadow_created` set (creation sets it before any growth), so it is inventoried and closed like a full one; no close test depends on a full-length bit. Progress is cleared only by a successful close; a failed close changes nothing.
3. **Finish, layout last.** The call that leaves `shadow_created == 0` then, in order: writes `Exchange.layout = NWX3` if it reads `NWM4`; clears every cursor, sum, count and bit of the record (`step` 0, `pass` 0, `abort_closed` 0); and increments `nonce`. A zero-shadow abort (nothing was created) enters and finishes in one call. The Migration account is kept; the next `begin` takes branch (b) with the incremented nonce, so a stale request (an old nonce) is refused `MigrationNonce`.
4. The abort never unpauses the exchange: after the layout reads `NWX3` the owner calls `set_paused(false)` as usual.

### 9.2 Rent proof

Rent is checked where it moves, never as a manifest equality (the exchange's balance changes with ordinary operation).

- **Create.** `shadow_create_v4` and `init_root4_v4` compare the exchange's lamport delta of each created account to `(length + 60) * 32` of the created length (the permission account's delta is recorded and is measured at R6, since its size belongs to the permission program), refuse `MigrationRent` on any difference, and add the total to `rent_created`.
- **Grow.** `grow_shadow_v4` requires the delta to equal `(new_len - old_len) * 32` exactly and adds it to `rent_grown`. Creation and growth are therefore separate totals: an account of 20,480 bytes built from a 10,240-byte create and one grow holds `(20,480 + 60) * 32 = 657,280` lamports = `329,600` (create) + `327,680` (grow).
- **Close (abort or retire).** The close refunds whatever the account and its permission **actually hold**: the call reads the lamports before and after, adds the real receipt to `rent_aborted` or `rent_retired`, and requires it to be **at least** the expected amount (`(length + 60) * 32` for a shadow; the inventoried `retire_expected[i]` for an old account). **An excess is accepted and reported:** one extra lamport in an account (a top-up from outside) is refunded and does not defeat the close. A receipt **below** the expectation fails that one call (`MigrationRent`) and changes nothing; because abort and retire are cleanup of independent accounts and neither is a precondition of an exit (M11), no discrepancy can lock the exchange.
- **End of abort.** `rent_aborted` is compared with `rent_created + rent_grown` and the difference is logged, not enforced. **End of retire:** `rent_retired >= rent_retire_expected`, logged.

Worked vector (derived): the live exchange closes one trigger book of 7,174,392 bytes, refund 229,582,464 lamports; the old stats account of 160 bytes refunds `(160 + 60) * 32 = 7,040`; a layout-scan account of 32 bytes (when it exists) refunds `(32 + 60) * 32 = 2,944`. Their permission accounts add what they hold.

### 9.3 Conversion, verification, activation, retirement (class `Frozen`, `Retire`)

| Instruction | Accounts, in order | Arguments | W | Effect |
| --- | --- | --- | --- | --- |
| `count_v4` | admin (s, w), X, migration (w), ledger, market, then for `kind` 0: book, root4; for `kind` 1: old trigger book | nonce, `kind` u8 (0 seats, 1 records), `cursor` u32 | 2 | counts (section 5.4 refusals), accumulates `work_booked`, `work_base_sum`, `work_long`, `work_seat_digest`, `work_record_digest`, `work_live`, `work_stale`, `work_orders`, `page_need`; when both kinds finish it first checks C11 and C12, then copies the working sums into the reference fields, sets `done_bits` bit 0 and `step` 3. Keys 8 (seats) or 7 (records) |
| `convert_seats_v4` | admin (s, w), X, migration (w), ledger (r), sidecar (w), root4 | nonce, `cursor` u32, `count` u16 (at most 256) | 3 | writes sidecar rows and the prefix (7.1); sets `done_bits` bit 1 when the last row is done. Keys 7 |
| `convert_triggers_v4` | admin (s, w), X, migration (w), ledger (r), sidecar (w), market, old trigger book (r), heap (w), pool pages 1 to 8 (w), root4 | nonce, `cursor` u32, `max` u8 (at most 16) | up to 12 | converts records (7.4), rebuilds the heap, advances `convert_entry` over the full 68,984 entries, adds to `converted`, sets `done_bits` bit 2 when the scan ends and `converted == live`. Keys 18 |
| `convert_globals_v4` | admin (s, w), X, migration (w), ledger (r), sidecar (w), pool page 2 (w), market, book, old stats (r), stats4 (w), root4 (w), meter (w), house (w), cursor (w), market ext (w), risk pages 0 to 6 (w) | nonce, `part` u8 (0 root masks, 1 market ext, 2 risk row, 3 stats, 4 backstop slot, 5 meter) | up to 17 | 7.5, 7.2, 7.3, 7.7, one part per call in order (M4); part 5 sets `done_bits` bit 3, `step = 4`. Keys 23 |
| `verify_v4` | admin (s, w), X, migration (w), then by `kind`: seats: ledger, sidecar, market, book, risk page 0, root4, pool page 2; records: ledger, sidecar, market, old trigger book, heap, pool pages 1 to 8, root4; globals: the list of `convert_globals_v4` | nonce, `kind` u8 (0 seats, 1 records, 2 globals), `cursor` u32, `count` u16 | 2 | recomputes and compares (5.5); when all three kinds are sealed and the digests match, completes the pass (M9). Keys 11, 18, 23 |
| `activate_layout_v4` | admin (s, w), X (w), migration (w), meter (r), custody token account (r) | nonce | 3 | M10. Keys 6 |
| `retire_v4` | admin (s, w), X (w, receives the refund), migration (w), target (w), target permission (w, or its empty address), permission program, rent vault, magic | nonce, `what` u8 (0 trigger book, 1 old stats, 2 layout-scan) | 5 | class `Retire`. Closes **one** old account by exact address (an absent layout-scan is recorded as done without a close), checks the real receipt (9.2), sets its `retire_bits` bit; `step` 6 on the first close and 7 when all three bits are set. Keys 9 |

**Cut from retirement:** zeroing the dead seat bytes and zeroing the Book's premium fields. Nothing in `_v4` reads them, so a bulk write to the live ledger and book after activation was risk without a reader. Retirement is three closes.

`verify_v4` per-seat claims: for each seat it recomputes, from the old seat and the old trigger entries, the expected sidecar row, its buckets and every exit body, compares byte for byte, and checks that `seat_equity` and `seat_initial_margin` (file 02) computed from the converted state equal the same quantities computed from the old state with the same marks. It compares per-seat claims and not totals: a pass that matches in total but moves value between seats is refused (`MigrationDigest` or `SidecarMismatch` (222)).

### 9.4 After activation: what repair means

There is no executable to go back to. The tools are: `set_paused` (admin) stops new admission at any time; clearing `core4` stops every admission instruction while every `Exit` instruction (withdraw, cancel, claim, upgrade, key rotation) keeps working under any gate value (file 02, M18; section 3.2); a wrong converted record is repaired only through the ordinary exit instructions (cancel by the owner or by an admin reap). A wrong sidecar row cannot be rewritten by an instruction; this is why the verification compares everything before activation and why activation is a single write behind two passes at different slots.

### 9.5 `make test-upgrade` and the build check

`make test-upgrade` currently redeploys the earlier build to abort; that is impossible now. The abort test becomes: run to each of S1, S2, S3 and S4, call `abort_migration_v4` until the layout reads `NWX3` and `step` 0, and compare **old accounts to the snapshot taken at the freeze** byte for byte (`tests/upgrade/snapshot.ts`), the `paused` flag included (the freeze requires it set and the abort leaves it set), except the trigger books: as built (9.6) every record a trigger book holds after the abort it held at the freeze, unchanged, and a take profit or stop loss the clearing step dropped before the abort stays dropped. As built the test is the abort step of `tests/v4/migration.ts`, which clears part of a trigger book before it aborts, and `an_abort_gives_back_every_account_as_frozen_but_the_trigger_records_already_dropped` (`migration_v4_tests.rs`). An abort at S1 is compared to the snapshot taken immediately before the abort's first call, because old instructions legitimately changed the ledger between `begin` and the freeze. The activation test runs the full migration on a copy of mainnet state and compares per seat (section 14, R3). `ops/mainnet-build.ts` forbids `publish_price` (`750d06ab1dcc0b01`) and `reset_price` (`beb978269a07e6f7`) by name and discriminator today; it must also forbid `publish_price_v4` (`769f917ed070da22`) and `reset_price_v4` (`58b1e6fbc9fa6ab6`). As built it forbids those four and every other instruction a test network's build alone carries: `dev_activate_v4` (`e5de175f177c1404`), `dev_create_risk_page_v4` (`6ace52f31fb16c04`), `dev_sidecar_v4` (`7814bc314fd044b9`), `dev_pool_reserve_v4` (`bcc20a8f41451d90`), `dev_meter_v4` (`dfb4ded2cd1f7831`) and `dev_cursor_v4` (`123aa08e2cec429b`), each in the interface file or the binary (`tests/ops.test.ts`, "what the mainnet build check refuses").

### 9.6 As built

As built the move is the one below (`programs/noirwire-orderbook/src/instructions/v4_migration.rs`; every money rule in `crates/engine/src/migration.rs`), and it wins over 9.1 to 9.3, section 2's refusal codes, 14.2 and the design's sizes, call counts and heap limit in sections 5, 6 and 16 where they differ; `docs/LAUNCH.md` ("Moving the exchange to the next layout") is the operator's runbook. It is shorter than the design above for one reason: a seat of the current layout is already a seat of the next (file 01 7.1), so nothing is converted. The ledger, books, markets, prices, tapes, custody and the old statistics are read in place and never written; the only writes to old accounts are the Exchange's `layout` field (and its lamports, as the rent sponsor) and the trigger books. Resting orders stay where they rest. Old trigger records are not carried: once frozen, and after every step that creates an account but the meter's, `clear_triggers_v4` drops every one, and the census then refuses a seat that still holds one. An abort gives back the seats, the markets, custody and the pause exactly as the freeze found them, but not the records the clearing step dropped before it: a trigger book holds only records it held at the freeze, and a trader sets a dropped take profit or stop loss again (the operator announces it before the pause, `docs/LAUNCH.md` "Before the window" step 6). The switch carries none either: the next layout's heaps start empty, and its exits are set on it after bit 2 opens. No instruction a user can call sets a trigger or changes a seat while frozen. A stranger can still delay the move from outside the program: a transfer on Solana to an address a step is about to create makes the rollup refuse that step (file 03 5.8; the permission address of a sealed account can be expected to behave the same, not probed). The abort then undoes the move and no money is lost, but the exchange stays paused until the cleanup and the unpause. Every step that creates an account but the meter's runs before the clearing, so a refused one is aborted with every take profit and stop loss still in place; only a refused meter step leaves the ones the clearing dropped dropped. The move tool (`ops/next-layout.ts`) reads every address the move creates, on Solana and in the rollup, the permission address of each sealed account included, before it asks for the pause or sends the freeze, and the meter step's two again just before it sends that step, and stops, naming each, while any holds lamports or data.

There is no byte-for-byte verify pass (the design's `verify_v4` and its digests are not built), because nothing is converted to check. The seat, market, book and statistics records of the current layout are the next layout's own: the next layout gave meaning only to bytes the current one kept reserved and always zero (seat bytes 122 and 123 became `overflow_count` and `isolated`, which the census refuses when nonzero; the Exchange's reserved bytes became the pause record; a market's padding byte 119 became `margin_risen`). What the move writes is checked at the switch by counts, sums, sizes and step bits: the census over every seat, each perp's long and short lots against its book's open interest, the meter against the booked sum, the cursor, and each heap's capacity. A later build that converts bytes needs a verify pass back.

**Principal at the switch.** Each seat's principal (file 08, 4.1) is its collateral, or zero when the seat owes (`max(collateral, 0)`, `count_seats_v4`). Collateral-token spot balances and unrealised profit are not principal: they are booked in the meter's sum but not protected as principal, which matters only while a market is unsettled or within the profit wait (`loss.rs`, `check_hold`); a trader whose collateral sits as a spot balance may then be held a little longer. By design: it is the most principal the rules after the switch ever leave a seat at that collateral (`principal_after_deposit` and `principal_after_withdrawal` never leave it above the collateral), so a seat starts as if its whole collateral had just been paid in.

**Gate class `Frozen`.** Runs only while `Exchange.layout` reads `NWM4` (`LAYOUT_M4`, the u32 `0x344d574e`); under any other value it refuses `LayoutNotActive` (175). Under `NWM4` every other row refuses `LayoutNotActive` (175), `set_paused`, `propose_admin`, `accept_admin`, `delegate_exchange` and `undelegate_exchange` included (their `Always` gate is the current, earlier and next layouts, not the frozen one), so no trader, keeper or admin call changes anything while frozen and the exchange cannot be undelegated; `MigrationActive` (218) is not used. A test walks every row of `INSTRUCTION_GATES` under `NWM4` (`migration_v4_tests.rs`), so a new instruction cannot be left out.

**The record.** Seed `["migration"]`, tag `nwmigrat`, 16 + 168 = 184 bytes, rollup, public, created by the first `freeze_v4` and kept. Fields in order: `freezes` u32, `seats` u32, `perps` u8 (bit per perp market id 0 to 7, the eight market slots of a seat), `steps` u8 (root record 1, statistics 2, cursor 4, sidecar 8, meter 16), `risk_pages` u8 (bits 0 to 6), `heaps` u8, `exts` u8, `markets` u8, `pool_pages` u16 (bits 1 to 8), `sidecar_rows` u32, `counted` u32 (the next seat the census reads), `booked` u64, `heap_capacity` [u32; 8], `page_capacity` [u32; 8], `page_reserve` [u32; 8], `cleared_to` [u32; 8] (per market id, the next seat the clearing step reads), `cleared` u8 (bit per perp cleared), `finished` u8 and 6 reserved. Every freeze clears all of it but `freezes`, which it raises by one, so a freeze after an abort clears and verifies everything again. The record holds nothing the sealed ledger hides: `booked` is the meter's own figure, which the meter shows anyway, and every other field is a count of seats, steps or capacity.

**The census.** Seed `["census"]`, tag `nwcensus`, 16 + 200 = 216 bytes, rollup, sealed like the ledger (a permission with no members), created by the first `freeze_v4` and written anew by each: `owed` i128, `collateral` i128, `fees` i64, `insurance` i64, `long` [u64; 8], `short` [u64; 8], `cursor` u32, `seats` u32, `open_seats` u32, `positions` u32, `orders` u32, `finished` u32. Its sums (the fee and insurance balances, the total collateral, the lots each side) stay as private as the seats they come from; the public record says only how far the census has read and whether it ended. A count call refuses a census whose `seats` or `cursor` is not the record's (`MigrationStepOrder`).

**Seat limit.** None the heap sets. A heap is created at 195 entries and grows by 196, at most `HEAP_MAX_STEPS` 352 steps, `195 + 196 * 351 = 68,991` entries, two a seat of the largest ledger the program allows (34,492 seats, `MAX_SEATS`; 351 steps would be 68,795, short of 68,984). The build fails unless that holds. A ledger of 8,192 seats needs 84 steps, 16,463 entries, 856,176 bytes with the tail and 27,399,552 lamports of rent a perp market (eleven perps 301,395,072, about 0.30 SOL); the largest needs 3,587,632 bytes and 114,806,144 lamports a market. Ids are u32 and the heap's index math works in u32 and usize, so 68,991 entries need no wider field; the steps past 255 take the ninth bit at Root4 248. `freeze_v4` therefore takes a ledger of any size the program allows, and `migrate_heap_v4` grows each perp heap to two entries a seat of it. The move's tool reads the same check before it asks for the pause (`make next-layout-preflight`, `docs/LAUNCH.md`).

Every instruction is signed by `exchange.admin` (`has_one = admin`, else `NotAdmin`) and lists the exchange at its seeds; accounts the program creates are at their canonical seeds (Anchor `seeds` constraints), and the exchange pays their rent through the rent vault and magic program. In order:

| Instruction | Gate | Arguments | Effect and refusals |
| --- | --- | --- | --- |
| `freeze_v4` | `ActiveOnly` (`NWX3`) | none | Lists the ledger, then the census with its permission, the permission program, the rent vault and the magic program. Refuses unless paused (`MigrationNotPaused`), no reconcile sweep is under way (`MigrationLedgerBusy`), and the ledger is finished at its capacity (`MigrationMarketMismatch`); a ledger of any size the program allows is taken. Creates or clears the record with the ledger's seats and the exchange's perp markets, creates the sealed census on the first freeze and writes it empty for the ledger's seats; writes `NWM4`. |
| `abort_migration_v4` | `Frozen` | none | Lists the exchange only and reads no record, so it runs whatever a later build makes of the record; writes `NWX3`. The exchange stays paused; every account the steps created is kept (with its rent) and taken up again by the next freeze's steps, which are idempotent, unless `close_moved_account_v4` closes it (next row). The take profits and stop losses the clearing step dropped stay dropped: every other old byte is as the freeze found it, and their owners set them again once trading reopens. |
| `close_moved_account_v4` (53cc66795fb5c3d1) | `ActiveOnly` (`NWX3`), so after an abort | `kind` u8, `id` u8 | Lists the admin, the exchange (w), the account (w), its permission (at the permission program's address for it; writable for a sealed kind, read-only otherwise, since the rollup refuses a missing account named writable), the permission program, the rent vault and the magic program. Closes one account the steps created, by `kind`: 0 the record, 1 the census, 2 Root4, 3 Stats4, 4 risk page `id`, 5 the meter, 6 the deposit cursor, 7 the sidecar, 8 pool page `id`, 9 market `id`'s heap, 10 market `id`'s extension; another `kind` is `InvalidSettings`. The account must carry its kind's tag at the address its kind's seeds and its stored bump derive (`WrongDerivation`). A sealed kind (census, sidecar, pool page, heap) has its permission closed first; the rent of both goes back to the exchange. The current layout reads none of them, and the next freeze creates each again (`migration_v4_tests.rs`, `the_moves_accounts_close_for_the_admin_alone_on_the_current_layout_and_only_at_their_kinds_address`, which also checks every kind the steps create has a close; the migration story closes eight kinds after an abort and freezes again). `make mainnet-next-layout CLOSE=yes` lists and, with `APPLY=yes`, closes every one the rollup holds. |
| `clear_triggers_v4` | `Frozen` | `market_id` u8 | Lists the exchange, the record (w) and the trigger book of a perp of the freeze (w, at `["triggers", market_id]`; another market is `MigrationMarketMismatch`). Drops every take profit and stop loss, live or dead, of the next 32 seats from `cleared_to` (fixed windows, so the calls say nothing of where the records are), each as its owner's cancel drops it: out of the heap, the record zeroed and its version moved on; nothing a seat holds changes. At most 64 heap removals a call, the sweep's bound. A book with no account, or one never finalised, holds no record and is cleared in one call. Marks the perp cleared at the last seat; a call after that changes nothing. |
| `migrate_root_v4` | `Frozen` | none; remaining: for each id 0 to 7 the market, book and price of a created market, else the empty market address | Requires the perps named to be the exchange's (`MigrationMarketMismatch`) and the old statistics' open interest to equal each book's (`MigrationSumMismatch`). Creates Root4 (every feature bit off), Stats4 (the old figures carried) and risk page 0, and writes every market's row from its accounts. |
| `migrate_risk_page_v4` | `Frozen` | `page` u8 | Pages 1 to 6 (`RiskPageMismatch`); creates the page, which must hold no row (`MigrationMarketMismatch`). |
| `migrate_pool_page_v4` | `Frozen` | `page` u32 | Takes the page to a slot for each seat homed on it, at least 1: creates the sealed page at 79 slots or grows it by up to 80; the call that finds it there sets the page's reserve to the seats homed on it (one takeover slot a seat, file 01 4.1) and records the page. A page that already holds more keeps them. The slots ordinary claims use are grown after the switch with `grow_pool_page_v4`, which leaves the reserve as it is. |
| `migrate_sidecar_v4` | `Frozen` | none; remaining: the eight pool pages | After the root record (`MigrationStepOrder`). Creates or grows the sealed sidecar by one step, the new bytes zeroed. The call that reaches a row per seat needs every pool page recorded (`MigrationStepOrder`) and named once each (`PoolPageMismatch`), and turns the pool on (`Root4.home_pages`). |
| `migrate_heap_v4` | `Frozen` | `market_id` u8 | After the root record, for a perp (`MigrationMarketMismatch`). Creates the sealed heap at 195 entries or grows it by 196 until it holds two entries a seat (at most 68,991, 352 steps); writes `Root4.heap_steps` with its ninth bit in `heap_steps_high` and records the capacity. |
| `migrate_market_ext_v4` | `Frozen` | `market_id` u8, `MarketExtSettings` | After the root record, for a perp; the settings pass the bounds of the attach, file 05 6.9 (`check_ext_settings`, against the market's `funding_cap_bps`; `FundingSettingsInvalid`). Creates the extension with the book's funding index and an idle clock, every bit off; rewrites the row. |
| `count_seats_v4` | `Frozen` | `count` u16 (1 to 1,024, `MigrationCountRange`) | After every perp is cleared and the root record step has run since the freeze, whose list of markets the census reads (`MigrationStepOrder`). Lists the record (w) and the census (w), then the ledger and the sidecar (w), which must be complete (its reader's refusal otherwise); each seat read gets its collateral, or zero when it owes, as its principal (file 08, 4.1); remaining: the book and the trigger book of every perp, by rising id (a missing pair `MigrationMarketMismatch`; an absent trigger book at its address, else `WrongDerivation`; the loader opens the trigger book for writing and the census leaves it as it is). Reads the next `count` seats from the census cursor: a seat with overflow or isolated bytes set, or a position on a market id that is not a perp, is `MigrationSeatUnconvertible`, one with a trigger record set `MigrationTriggersLive`; a slot a spot order tagged and left with no position is read as no position, its resting orders counted. A slot tagged with a market id at which the root record step found no market is `MigrationSeatUnconvertible`, even with nothing on it. After the last seat (`MigrationStepOrder` past it) it requires each perp's long and short lots to equal the book's open interest (`MigrationSumMismatch`) and records the booked sum: collateral, plus collateral-token spot available and locked, plus each position's `quote - base * (index - checkpoint)`. The record's `counted` is the first seat of a refused call, so a call of one seat from there names the seat. |
| `migrate_meter_v4` | `Frozen` | `cap` u64 | After the census (`MigrationStepOrder`). Lists the meter (w), the deposit cursor (w), the deposit inbox at `["inbox"]` (the base chain's account as the rollup holds it; an account of another mint `InboxWrongAccount`), then the custody account. Refuses `cap` below the booked sum (`MigrationCapBelowBooked`) and a custody balance below it (`MigrationCustodyShort`). Writes the meter: `booked`, `baseline` and `high_water` at the sum, flows 0, no sweep; writes the deposit cursor, with or without an inbox account: zero totals, mode 0, no disposition, at `next_seq` 1, or at the ring's window when the ring lapped and every record that left it was refunded (`Cursor::starting_at`), so it still decides every record the inbox marked before it that is owed to a seat (file 03 5.7). No sweep or refund refuses it; a record bound for credit that left the ring before it is passed after the switch by `inbox_skip_v4` (file 03 5.5). Sent again, it writes them again from what it reads then. After the switch only `set_custody_cap_v4` changes the cap (file 02 7.2). |
| `activate_layout_v4` | `Frozen` | none | Lists the root record, meter, old statistics, Stats4, the custody account, the deposit cursor and the deposit inbox, each at its address (a missing one is refused by its loader). Refuses, in order: Stats4 not the old statistics (`MigrationSumMismatch`); not paused (`MigrationNotPaused`); seats, perps, masks or published heap capacities not the frozen ones (`MigrationMarketMismatch`); any step missing (among them a perp with no heap capacity recorded since the freeze), any perp not cleared, the census not ended or any feature bit set (`MigrationIncomplete`); a heap the step has grown but not yet to two entries a seat (`MigrationHeapShort`); a page reserve not its homed seats or a capacity below it (`MigrationReserveShort`); a meter not exactly the census's (`MigrationSumMismatch`); custody below the sum (`MigrationCustodyShort`); a cursor that is not the one the meter step would write for the inbox as it stands (`MigrationInboxMoved`: the ring lapped since the meter step; that step is sent again, which the move's tool does). No sweep or refund of the inbox stops the meter step or the switch (file 03 5.7). Then writes `NWX4`. **This write is the point of no return:** after it every `Frozen` row refuses `LayoutNotActive`, there is no abort, and repair is forward only (9.4). |

Errors 280 to 293: 280 `MigrationNotPaused`, 281 `MigrationStepOrder`, 282 `MigrationIncomplete`, 283 `MigrationSeatUnconvertible`, 284 `MigrationTriggersLive`, 285 `MigrationSumMismatch`, 286 `MigrationCustodyShort`, 287 `MigrationHeapShort`, 288 `MigrationReserveShort`, 289 `MigrationLedgerBusy`, 290 `MigrationMarketMismatch`, 291 `MigrationCapBelowBooked`, 292 `MigrationCountRange` (engine and program alike), 293 `MigrationInboxMoved` (program only); 294 spare. The codes of 12.2 are not used. What the operator does for each is in `docs/LAUNCH.md`.

**A seat the census refuses.** The census stops on a seat only with 283 or 284, and neither can occur on a ledger the current layout's instructions wrote. 284: the clearing step drops every record before the census may start, and no instruction that runs while frozen sets one (the gate test above). 283: the overflow and isolated bytes are written only through the overflow store and the margin mode, which only `NextOnly` instructions reach (`migration_v4_tests.rs` checks the sources); every slot tag is a market id below 8 plus one, of a market that exists, so the root step records it: a tag is written only where a seat claims a slot, with the id of the market the call loaded; `create_market_v2` takes ids below 8 and is refused while frozen, no instruction of the current layout closes a market, and the root step reads every id below 8 (`every_tag_a_current_layout_seat_holds_names_a_market_the_root_step_records`, `migration_v4_tests.rs`, checks the sources). A perp position is written only on a perp's slot (the engine's property test runs the census over random trading, funding, spot asks and cancels and finds no refusal, `crates/engine/tests/migration.rs`). If either is seen anyway, abort: the exchange is the current layout again, still paused, and the seat named is the one to look at.

**Order and size at launch** (one perp, 2,048 seats): `set_paused(true)`, then `freeze_v4` 1 call, `migrate_root_v4` 1, `migrate_risk_page_v4` 6, `migrate_pool_page_v4` 4 a page (256 slots, 32 calls), `migrate_sidecar_v4` 26 (after the pages), `migrate_heap_v4` 21 (4,115 entries), `migrate_market_ext_v4` 1, `clear_triggers_v4` 64 (2,048 seats at 32; one call for a perp whose trigger book has no account), `count_seats_v4` 2, `migrate_meter_v4` 1, `activate_layout_v4` 1: 156 frozen calls (derived; `migrationCalls`, `sdk/src/v4/migration.ts`), where taking the pages to 4,400 slots while frozen took 508. After the switch, `grow_pool_page_v4` takes each page from 256 to 4,400 slots in 52 calls of 80 slots, 416 calls, while the exchange is still paused. Rent, `(len + 60) * 32` (derived): Root4 10,112; seven risk pages 192,640; Stats4 31,616; meter 4,736; cursor 4,736; the record 7,808; the census 8,832; sidecar of 262,240 bytes 8,393,600; eight pages of 32,896 bytes 8,436,736; the heap of 214,080 bytes 6,852,480; the extension 10,112; total 23,953,408 lamports while frozen, and 135,790,592 more for the pages' growth to 563,328 bytes each after the switch, 159,744,000 in all, before the permission accounts of the census, the sidecar, the pages and the heap, whose size the permission program sets.

**Growth after the switch.** No instruction grows the ledger under `NWX4` (`v4_tests.rs`, `no_instruction_grows_the_ledger_under_the_next_layout`). A growth path added later must, in the instruction that adds seats, refuse unless every perp's heap holds two entries a seat of the new count (`require_heaps_hold`, `instructions/v4_triggers.rs`) and, read from the heap itself, its best-effort records still fit beside them, `best_effort <= cap - 2 * new_seats` (`HeapReader::holds_ledger_of`, `crates/engine/src/trigger_heap.rs`; file 01 7.4: two entries a seat alone lets best-effort records reserved beside the smaller ledger take a new seat's entries), raise each pool page's reserve to its new homed count with the page grown past it, and grow the sidecar by a row a seat before any new seat opens; the switch's checks 4 and 5 are the same rules at the frozen count.

**After the switch** the exchange is paused with every feature bit off. Opening and the launch markets follow section 15 and file 05 3.4.

---

## 10. Cutover invariants (numbered, testable)

C1. `Exchange.layout` is one of `NWX3`, `NWM4`, `NWX4`; any other value refuses every instruction.
C2. Under `NWM4` no instruction other than the frozen-stage migration instructions changes any account **of this program in the rollup** (test: snapshot hash of every old and new rollup account before and after each refused call). The statement does not cover the base-chain inbox (class `Free`, a different chain) or plain token transfers into the custody token account, which anyone may make; a transfer into custody during the freeze is surplus (M10).
C3. Between the freeze and activation every old account is byte for byte equal to its value at the freeze, except `Exchange.layout` and the trigger books, from which the clearing step drops every take profit and stop loss (9.6). After an abort the same holds with the layout back at `NWX3`: a trigger book holds a subset of the records it held at the freeze, each unchanged, and a dropped record stays dropped. Between `begin` and the freeze the old program serves normally and old accounts change; the structural commitment (5.2) is the only thing carried across that interval.
C4. After `abort_migration_v4` completes, `layout == NWX3`, no shadow exists, `Migration.step == 0` and `nonce` rose by one; the Migration account still exists.
C5. `activate_layout_v4` writes exactly one field of one old account (`Exchange.layout`).
C6. Both digest pairs computed at `verify_v4` pass 2 equal the reference digests of the count, over the full slot range and seat range.
C7. For every seat, `book_value` computed from the old state equals the one from the new state; the sum equals `baseline_booked`; `baseline_booked <= custody balance`.
C8. For every migrated record there is exactly one converted exit body, its `tie` is below `2^50`, and `converted + stale` equals the old active record count.
C9. `Root4.gates == 0` at activation; only `set_features_v4` changes it afterwards; no bit above 8 is ever set.
C10. `Root4.created_mask` equals the market's bit; the market has a MarketExt, a risk row with `present` set and a heap.
C11. Each close of abort or retire recorded a receipt at least its expectation; at `step == 7`, `rent_retired >= rent_retire_expected`.
C12. No `_v4` instruction reads a schema-0 view except the exits of section 8 (U5).
C13. A frozen exchange has no keeper effect: `sync_price`, `update_funding`, `fire_triggers` refuse (218).
C14. `abort` is refused after activation, and `activate_layout_v4` is refused after an abort began (step 8).
C15. Each shadow account's rent is accounted exactly once: creation in `rent_created`, growth in `rent_grown`.
C16. No instruction of class `Old` runs under `NWX4` and none of class `New` or `Exit` under `NWX3`.
C17. The structural commitment recomputed at the freeze equals the one written at `begin`.
C18. After step 4 is entered no shadow account changes until activation or abort (no instruction that writes one is callable at step 4).

---

## 11. The instruction index

Owner label is the file that specifies the instruction. W and accounts for trading, vault, deposit and market instructions are quoted from the sibling that wrote them. Discriminator is the first 8 bytes of sha256 of `global:<name>` (derived, computed). Gate is a class (3.1) plus a feature bit.

### 11.1 Unchanged (class `Free`; ABI as the live program)

`initialize_exchange` e06974a6e4cf6013 (stamps NWX3), `update_exchange` fd7d2b49911beac2, `set_paused` 5b3c7dc0b0e1a6da, `propose_admin` 79d6c7d4572775ea, `accept_admin` 702a2d5a74b50daa, `delegate_exchange` 21f4eed0a9c99977, `undelegate_exchange` 09557a18f2ae94b1, `withdraw_exchange` df42cde00dd354e2, `create_ledger` 5a282047376c18d8, `finalize_ledger` 6cfeb265c1246010, `finalize_market` 10e1261cd5d901f7 (as built, on the next layout a perp's call also names Root4 and the risk page of its row, read-only, and is refused unless `create_market_v4` made it: file 05 3.1), `sync_quote` 76a8983df50ec4af, `set_quote_source_v2` 8d46b77f0cbbb760, `extend_compute` 285f621c5ddcbe1f, `close_unused_trader` 38d0580ef6818e4e (loader accepts view schemas 0 and 1), `grow_account` 3df666915bc25eed (trigger kind refused under NWX4).

`register_token` 209224f050b72454, `schedule_funding` e843a43d5802234f and `move_fees_to_insurance` c5f9f751e5cf3e06 are class `Old` (section 3.4); `register_token` has no `_v4` successor, and the other two are listed in 11.2 with theirs.

### 11.2 Old, replaced by a `_v4` name (class `Old`: NWX3 only; NWM4 refuses 218; NWX4 refuses 176)

The Owner column names the file that specifies the new instruction. Instructions of the order, cancel, seat and trader calls are file 07's (section numbers in 11.4); `set_trigger_v4`, `cancel_trigger_v4` and `fire_triggers_v4` are file 01's. `register_token` has no successor: the token table is fixed for life by the manifest.

| Old name (discriminator) | New name (discriminator) | Owner |
| --- | --- | --- |
| `release_empty_seats` 2354fdd91ff00579 | `release_empty_seats_v4` 3adda14c01effb90 | file 07 (10.4) |
| `extend_ledger` ea00c1934a6a0a7b | `extend_ledger_v4` 0ab68b72045a6881 | this file (11.5) |
| `open_trader` df9b9b1797a7aae5 | `open_trader_v4` bf31a3c7e4954f36 | file 07 (10.1) |
| `open_trader_signed` 7dbd418b18dfc0ba | `open_trader_signed_v4` 9d650d0ccdca1e79 | file 07 (10.1) |
| `set_order_keys` 1db7fe12fe6e4b5a | `set_order_keys_v4` 6d676c4fd5858923 | file 07 (10.3) |
| `set_order_keys_signed` 713c79b3d25788ac | `set_order_keys_signed_v4` d1b4d368dee04b59 | file 07 (10.3) |
| `close_trader` 1a0c3868d40cbacd | `close_trader_v4` eb7a0cf2c89e6e41 | file 07 (10.2) |
| `deposit` f223c68952e1f2b6 | `deposit_v4` 67dcf249a6a7c637 | file 03, file 02 |
| `withdraw` b712469c946da122 | `withdraw_v4` 096755788225b994 | file 02 |
| `withdraw_by_key` 6ea91e10cb8e0784 | `withdraw_by_key_v4` 3aebd1f47e4c6ce6 | file 02 |
| `place_order` 33c29baf6d82606a | `place_order_v4` f3f8d58fb84f2949 | file 07 (3) |
| `cancel_order` 5f81edf00831df84 | `cancel_order_v4` 93021250c8db82a7 | file 07 (4) |
| `cancel_all` 62bf4bdc732847ed | `cancel_all_v4` 4f339e3afeaf06a2 | file 07 (5) |
| `sync_view` 369b0f2b0fa12327 | `sync_view_v4` 4e2e3b8fcef72889 | file 07 (7) |
| `liquidate` dfb3e27d302e274a | `liquidate_v4` 3ddb65608334c6c3 | file 02 |
| `liquidate_range` f0efdaae5ab75882 | `liquidate_range_v4` f6bf4171cac8caca | file 02 |
| `set_trigger` 88a37b23f1818f5f | `set_trigger_v4` 7f5f572fbda9e89a | file 01 (12.3) |
| `cancel_trigger` d08bf934f72139df | `cancel_trigger_v4` 15c515ee5d099a6e | file 01 (12.5) |
| `fire_triggers` e2f6058b8ee2783c | `fire_triggers_v4` 01950540b81e7f9d | file 01 (12.4) |
| `sync_price` ac4ffa7c03060c20 | `sync_price_v4` b0677fd9f0c6f183 | file 05 |
| `set_price_source_v2` 57eba368e95dd3d9 | `set_price_source_v4` 599c97bb15dec3f3 | file 05 |
| `publish_price` 750d06ab1dcc0b01 (test oracle builds only) | `publish_price_v4` 769f917ed070da22 (test oracle builds only) | file 05 |
| `reset_price` beb978269a07e6f7 (test oracle builds only) | `reset_price_v4` 58b1e6fbc9fa6ab6 (test oracle builds only) | file 05 |
| `cover_shortfall` ca258823928bacef | `cover_shortfall_v4` 0f142f4cc079c7e0 | file 02 |
| `cover_shortfall_range` 9b73d1eb0fc86b92 | `cover_shortfall_range_v4` 28cd4099ea67da17 | file 02 |
| `reconcile_shortfall` f7980161a7780525 | `reconcile_scan_v4` 77d7915ae9b94776 and `reconcile_apply_v4` cf186ea64ecc3fa0; as built, before the meter exists, `reconcile_shortfall_v4` 28f66c80bc872e30 and its range form `reconcile_shortfall_range_v4` fb6110cc72f93838 (file 02 11) | file 02 |
| `transfer_between_balances` f41cdb162ba39be6 | `transfer_between_balances_v4` cfb8d7be6ec0be9c | file 02 |
| `collect_fees` a498cf631eba13b6 | `collect_fees_v4` e71a630e10f1dd0b | file 02 |
| `update_funding` e04209464b515e58 | `update_funding_v4` 9a0fd65f325950f2 | file 05 |
| `schedule_funding` e843a43d5802234f | `schedule_funding_v4` 064fd5f225051b66 | this file (3.4) |
| `fund_insurance` 3ad825a2c9321442 | `fund_insurance_v4` d9cabd6670274971 | file 02 |
| `move_fees_to_insurance` c5f9f751e5cf3e06 | `move_fees_to_insurance_v4` 71230efcc7038085 | file 02 |
| `set_market_access` f3f96c0615106343 | `set_market_access_v4` f04f11aa05d854aa | file 07 (10.6) |
| `set_seat_access` 2ed0506f3c3ceb8d | `set_seat_access_v4` 94d2e49720be834c | file 07 (10.5) |
| `resume_market` c67868572c676c8f | `resume_market_v4` 231150265a227632 | file 05 |
| `restrict_market` 50cae698011e139a | `restrict_market_v4` 3d9b1c194930ac19 | file 05 |
| `update_market_v2` af8c20464d806724 | `update_market_v4` 4bafec4373332c2b | file 05 |
| `create_market_v2` c1129b3ea17c5019 | `create_market_v4` 41d565e1d9b4b308 | file 05 |

### 11.3 Removed

After activation (`LayoutAlreadyActive`; their code stays only as long as NWX3 is served): `create_trigger_book` 27821a85168a7536, `finalize_trigger_book` 80af580a83b55ab5, `sweep_triggers` f3bb3c123f77169d. Removed from the new build entirely: `scan_seat_layout` 0a95def50bd65880, `activate_layout` a367020938004de3 (the NWX2 path). There is no `set_margin_mode_v4` and no `set_pool_limits_v4` (file 02: the mode is named by the order that claims the slot; file 01: page limits stay at the page's capacity). As built `set_margin_mode_v4` exists (file 02 4.9, its row in 11.4); `set_pool_limits_v4` does not. The second inbox route is not built (file 03 cuts route 2); its discriminator is not reserved.

### 11.4 The index of every new instruction

One row per instruction. Owner is the file that specifies the accounts. W counts writable accounts including the fee payer; Keys count every account key including the program (derived from the owner's account list; the 37-writable limit is measured, keys are bounded by the packet size and lookup tables). Gate is the class of 3.1 and the bit of 3.2: **`Exit` rows read no feature bit including `core4`; `New` rows need `core4` plus the bit named**. The rows for orders and trader calls carry the account counts below (the cancel rows include the writable trigger heap; the signed rows have a distinct relayer paying and the owner read-only); every W and key count in the table is the owner file's own figure.

| Instruction (discriminator) | Owner | Signer | Class; gate bit | W | Keys |
| --- | --- | --- | --- | --- | --- |
| `begin_migration_v4` d0d808a3f7d2d4d7 | 06 (9.1) | admin | `Prepare`; none | 4 | 11 |
| `shadow_create_v4` f799d02272e4e84f | 06 (9.1) | admin | `Prepare`; none | 6 | 10 |
| `grow_shadow_v4` d3e04fc8c0d5c6ca | 06 (9.1) | admin | `Prepare`, `Frozen` (steps 2 and 3); none | 5 | 7 |
| `init_root4_v4` 34461a9bf065c7f0 | 06 (9.1) | admin | `Setup` (step 1 only); none | 16 | 19 |
| `freeze_v4` cf8424a173d010d0 | 06 (9.1) | admin | `Prepare`; none | 3 | 14 |
| `count_v4` 190345792257d4ae | 06 (9.3) | admin | `Frozen`; none | 2 | 8 (seats), 7 (records) |
| `convert_seats_v4` 7226b674d3689124 | 06 (9.3) | admin | `Frozen`; none | 3 | 7 |
| `convert_triggers_v4` c84e2597e2f96a15 | 06 (9.3) | admin | `Frozen`; none | up to 12 | 18 |
| `convert_globals_v4` e9137759ea5b720c | 06 (9.3) | admin | `Frozen`; none | up to 17 | 23 |
| `verify_v4` ffeb727ac44b4671 | 06 (9.3) | admin | `Frozen`; none | 2 | 11 (seats), 18 (records), 23 (globals) |
| `activate_layout_v4` 89eefd14a8a82003 | 06 (9.3) | admin | `Frozen`; none | 3 | 6 |
| `retire_v4` 79ce696da5959f0c | 06 (9.3) | admin | `Retire`; none | 5 | 9 |
| `abort_migration_v4` cbaa458ce1501101 | 06 (9.1) | admin | `Prepare`, `Frozen`, step 8; none | up to 12 | 14 |
| `set_root_v4` f246140e249971c9 | 06 (4.2) | admin | `New`; none beyond `core4` | 2 | 4 |
| `set_features_v4` 44c525d617ec6a9e | 06 (3.2) | admin | `Exit` (clearing), `New` without bit (setting, after activation); none. A call that opens the group wait also names, read only, the risk pages of every perp market (file 08 4.2) | 2 | 5, + those risk pages |
| `upgrade_view_v4` 5fa102030b95dad0 | 06 (8) | owner or order key | `Exit`; none | 4 | 5 |
| `extend_ledger_v4` 0ab68b72045a6881 | 06 (11.5) | admin | `New`; none beyond `core4` | 5 | 8 |
| `add_pool_page_v4` 5b13f72003aed3a0 | 01 (12.8) | admin | `New`; none beyond `core4` | 5 | 8 |
| `grow_pool_page_v4` c3a928af214fef47 | 01 (12.8) | admin | `New`; none beyond `core4` | 4 | 6 |
| `publish_pool_supply_v4` | 01 (12.9) | anyone | `Exit`, runs while paused; none | 2 | 11 |
| `add_heap_v4` 0015791ff0f0a55c | 01 (12.8) | admin | `New`; none beyond `core4` | 6 | 9 |
| `grow_heap_v4` bbf5f9f10efa5352 | 01 (12.8) | admin | `New`; none beyond `core4` | 5 | 7 |
| `set_trigger_v4` | 01 (12.3) | order key | `New`, runs while paused; bit 2, which needs 1 and 0 | 18 | 29 (all 7 risk pages, the pool and the market's extension, writable when the root lists one, as built) |
| `cancel_trigger_v4` | 01 (12.5) | order key | `Exit`, runs while paused; none | 18 | 29 (the keys of `set_trigger_v4`, as built) |
| `replace_trigger_v4` 9ec0653bbb745f3e | 01 (12.5b) | order key | `New`, runs while paused; bit 2, which needs 1 and 0 | as `set_trigger_v4` | 29 (the keys of `set_trigger_v4`, as built) |
| `list_exits_v4` 099fc441ccdee2f6 | 07 (7.1) | order key | `Exit`, runs while paused; none | as `replace_trigger_v4` | 29 (as `replace_trigger_v4`) |
| `cancel_exits_v4` 512498ee8dfe13a2 | 01 (12.5c) | order key | `Exit`, runs while paused; none | as `replace_trigger_v4` | 29 (as `replace_trigger_v4`) |
| `fire_triggers_v4` | 01 (12.4) | fee payer only | `Exit`, does nothing while paused; none | 17 (18 with the extension) | 27 (all 7 risk pages, the instructions sysvar and the pool, as built), and the market's extension after the sysvar (file 05 6.9) |
| `reap_exits_v4` 4e30d53696ab993d | 01 (12.6) | anyone | `Exit`, runs while paused; none | 5 | 7 (as built: no payer account; the ledger, the heap, the sidecar and the home page writable, 5 with the fee payer; and the market's book read only, 8) |
| `audit_heap_v4` 695bc52d172fdbe1 | 01 (12.7) | anyone (as built admin only) | `Exit`, runs while paused; none | 1 | up to 11 (as built up to 12: the admin, who pays, the exchange, the heap, up to 8 pages and the program) |
| `deposit_v4` | 03 (6), 02 (7) | depositor | `New`; none beyond `core4` | 7 | 12 |
| `fund_insurance_v4` | 02 (11) | admin | `Exit` (the live rules, 3.1); none | 5 | 10 |
| `move_fees_to_insurance_v4` 71230efcc7038085 | 02 (11) | admin | `Exit` (the live rules, 3.1); none | 2 | 4 |
| `collect_fees_v4` | 02 (11) | admin | `Exit` (the live rules, 3.1); none. As built the deposit cursor (r) follows the meter, read for `CustodyShort` (302, file 02 7.3) | 5 | 19 |
| `withdraw_v4` | 02 (11) | owner | `Exit`; none (never blocked by a bit; refused only while insurance is in distress, 235). As built the deposit cursor (r) follows the meter, read for `CustodyShort` (302), and no insurance distress is read (235 is `MarginModeLocked`, file 02 13) | 7 | 22 |
| `withdraw_by_key_v4` | 02 (11) | order key | `Exit`; same | 7 | 22 |
| `transfer_between_balances_v4` | 02 (11) | owner or order key | `New`; none beyond `core4` | 3 | 15 |
| `move_isolated_v4` acaaaf28d491266b | 02 (11) | owner or order key (as built order key only, file 02 4.9) | `New`; bit 4 for inflow unless repaying debt | 4 | 15 |
| `set_margin_mode_v4` ef02ed5c6f1c5f05 | 02 (4.9) | order key | `New`; bit 4 to isolated, with bit 1 when it takes a slot; none to cross | 4 | 7, and the seat's pool pages |
| `set_custody_cap_v4` 4fc95449180fc1a2 | 02 (11) | admin | `Exit`; none | 2 | 6 (as built 7, with root4: file 02 7.2) |
| `set_house_v4` 764e8af9b62d4f54 | 02 (11) | admin | `New`; none beyond `core4` | 3 | 8 |
| `enable_shared_budget_v4` 0007b6c0e0d654c8 | 02 (11) | admin (as built, file 02 6.2) | `New`; bit 7 | 4 (as built 5: root4 writable, it records the house seat) | 8 |
| `close_budget_v4` 1acd342335fe8bbb | 02 (11) | admin, anyone for an orphan (as built) | `Exit`; none | 4 (as built 5: root4 writable after the exchange) | 7 (as built 8) |
| `place_shared_order_v4` | 02 (6) | order key | `New`; bit 7, bit 1 for a claim, an open session | 9 | 12, and the risk and pool pages of `place_order_v4` |
| `liquidate_v4` | 02 (11) | liquidator key | `Exit`, runs while paused; none (the market's heap and home page are writable, 07 3.7) | 13 (14 with the extension), and every other risk page named, writable for the mark of file 08 4.5 | 22, and the market's extension after stats4 (file 05 6.9) |
| `liquidate_range_v4` | 02 (11) | liquidator key | `Exit`, runs while paused; none (heap and home pages writable) | 18 (19 with the extension), and every other risk page named, as `liquidate_v4` | 27, and the market's extension after stats4 (file 05 6.9) |
| `liquidate_accounts_v4` 62198ecf67babadf | 02 (10.8, 11) | liquidator key | `Exit`, runs while paused; none (heap and home pages writable) | 18 (19 with the extension), and every other risk page named, those of `liquidate_range_v4` | 27, and the market's extension after stats4 (file 05 6.9) |
| `cover_shortfall_v4` | 02 (11) | anyone | `Exit`; none. As built the root record (r) follows the exchange, read for the page stamp of file 08 4.2 | 4 | 15 |
| `cover_shortfall_range_v4` | 02 (11) | anyone | `Exit`; none. As `cover_shortfall_v4` | 4 | 15 |
| `reconcile_scan_v4` | 02 (11) | anyone | `Exit`; none | 3, + 9 with the pool on (as built, file 02 10.7) | 6 + the perp markets' risk pages, + 9 with the pool on (as built) |
| `reconcile_apply_v4` | 02 (11) | anyone | `Exit`; none | 3 + the page's perp markets, at most 11 (as built) | 7 + the page's perp markets, at most 15 (as built) |
| `reconcile_shortfall_v4` 28f66c80bc872e30 (as built until the meter exists) | 02 (11) | anyone | `Exit`; none | 2 + perp markets + their risk pages, + 9 with the pool on (the sidecar and eight pages); 11 at eight perps on one page, 20 with the pool | 5 + perp markets + their risk pages, + 9 with the pool on; 14 at eight perps on one page, 23 with the pool |
| `reconcile_shortfall_range_v4` fb6110cc72f93838 (as built until the meter exists) | 02 (11) | anyone | `Exit`; none | 2 + the range's perp markets + their risk pages, + 9 with the pool on (the sidecar and eight pages); 11 at eight perps on one page, 20 with the pool | 5 + the range's perp markets + their risk pages, + 9 with the pool on; 14 at eight perps on one page, 23 with the pool |
| `backstop_reduce_v4` 5bbd9e023fae4c9d | 02 (11) | admin | `New`; none beyond `core4` (heap and home pages writable). Designed, not built: what happens instead is in file 08 5.3 | up to 18 | up to 27 |
| `set_loss_settings_v4` dea10fde9f1dd1c3 | 08 (2.1) | admin | `Exit`, runs while paused; none | 2 | 4 |
| `clear_insurance_spent_v4` 4a7aa59fe8707d47 | 08 (3.1) | admin | `Exit`, runs while paused; none. The root record (r) follows the exchange, read for the page stamp of file 08 4.2 | 2 | 5 |
| `start_wind_down_v4` fde1d22100f4092a | 05 (7.9) | the starter: the admin, or anyone after twice `dead_after` at the last mark | `New`, the admin's runs while paused and anyone else's is refused; bit 14 alone | 5 | 10 |
| `settle_wound_down_v4` 95741a0f6b1b4ddd | 05 (7.9) | anyone | `New`, runs while paused; none (the market's own wind-down record). Stats4 (w) follows the extension | 7, + every other risk page named with bit 12, + 9 with the pool on | 10 + the risk pages (the market's, or every perp market's with bit 11), + 9 with the pool on |
| `settle_wound_down_range_v4` 07f48ca65aa28acc | 05 (7.9) | anyone | `New`, runs while paused; none (the market's own wind-down record) | as `settle_wound_down_v4` | as `settle_wound_down_v4` |
| `init_inbox` 030152913d31c573 | 03 (4.1) | program upgrade authority | `Free` (base chain, no layout read); none | 2 | 9 (with `sweep_to`) |
| `configure_inbox` 08dc915cb5da3abd | 03 | inbox admin | `Free` (base chain); none | 2 | 3 |
| `base_deposit` 849b0df514c40852 | 03 | depositor | `Free` (base chain); none (inbox flag) | 4 (5 with a sponsor) | 6 (7) |
| `ack_inbox` dbac345ca55312e6 | 03 | inbox admin | `Free` (base chain); none | 2 | 3 |
| `sweep_inbox` 21c1b46131c31192 | 03 | inbox admin | `Free` (base chain); none | 4 | 8 (with a sponsor), 7 without |
| `refund_deposit` 13134e32bb0aa2e5 | 03 | anyone | `Free` (base chain); none | 4 | 7 |
| `inbox_credit_v4` 7e39506834e0b5a6 | 03 | anyone | `New`; bit 8 | 4 + n, at most 12 (as built: only the views of records bound for credit are writable, and the sidecar, before the views, once the pool is on, file 03 5.7) | 8 + n, at most 16; 9 + n with the sidecar (as built) |
| `inbox_skip_v4` 0f3ea0360087f1dc | 03 (5.5) | admin | `Exit`; none (cursor mode 0 only) | 4 (meter, cursor, claim book, and the admin paying the fee) | 10 |
| `inbox_claim_v4` 6479cddc195dedd6 | 03 (5.8) | anyone | `New`; bit 8 (cursor mode 1 only) | 3 (meter, cursor, claim book) | 9 |
| `credit_claim_v4` d66ef1bfc24ee642 | 03 (5.8) | depositor | `New`; bit 8 | 3; 4 once the pool is on (the sidecar) | 7; 8 once the pool is on |
| `refund_claim_v4` 94f382f6ddbd0efc | 03 (5.8) | depositor | `Exit`; none | 4 | 11 |
| `add_claim_book_v4` df5906b0914cc90c | 03 (5.8) | admin | next layout only; none | 4 | 7 |
| `grow_claim_book_v4` 4e0a080c387d6f2b | 03 (5.8) | admin | next layout only; none | 4 | 7 |
| `close_claim_book_v4` a252852439a0c37e | 03 (5.8) | admin | next layout only; none | 4 | 9 |
| `acknowledge_sweep_v4` 1783febb66096e8f | 03 | admin | `Exit`; none | 2 | 8 (mode 1), 7 (mode 0) |
| `set_inbox_mode_v4` 0320a73c46557bfd | 03 | admin | `Exit`; none | 2 | 6 |
| `vault_init_v4` 6c7f619948240787 | 04 | admin | `New`; bit 6 | 6 | 10 |
| `vault_bootstrap_v4` 28c2e7f5cfaa2924 | 04 | admin | `New`; none beyond `core4` | 3 | 15 |
| `vault_set_mode_v4` ffa4193873e89795, `vault_allow_v4` 998ab7016707646e, `vault_set_bot_v4` 10b7d731d4c76c49, `vault_set_limits_v4` a663da93a9fbcd63 | 04 | admin | `Exit` (they read the exchange only, no Root4); none | 2 each | 4 each |
| `vault_request_deposit_v4` 140510d5826dae0f | 04 | owner | `New`; bit 6 | 3 | 15 |
| `vault_cancel_deposit_v4` c18d37d6f6222a19, `vault_request_withdraw_v4` 505512c2c8c3d769 | 04 | owner | `Exit` (owner, exchange for the layout gate, vault; no Root4) | 2 each | 4 each |
| `vault_close_epoch_v4` 66f2e8b791b303c1 | 04 | anyone | `Exit`; none | 3 | 15 |
| `vault_claim_v4` 37d95f1f82ec2cbb | 04 | owner | `Exit`; none. As built the root record (r) and the sidecar follow the ledger, the sidecar writable once the pool is on, for the claimant's wait bits (file 08 4.2) | 3 (4 with the pool on) | 7 |
| `create_market_v4` | 05 | admin | `New`; none beyond `core4`, bit 7 for stock, index and metal classes. As built: no bit per class (file 05 8) | 14 | 18 |
| `attach_market_ext_v4` ad87dcff515d8b3c | 05 | admin | `New`; none beyond `core4`. As built: bit 3 or bit 9, no `core4`, runs while paused (file 05 6.9) | 6 (15 with the pool) | 12 (as built 11: the ledger read for the house position; 20 with the sidecar and the eight pool pages) |
| `update_market_ext_v4` c112ed20353e43ba | 05 (6.9) | admin | `New`; as built bit 3 or bit 9, no `core4`, runs while paused | 4 | 9 |
| `update_market_v4` | 05 | admin | `New`; none beyond `core4`. As built a rise of `mm_bps` is announced, then sent again a full unpaused day later (file 05 5.3) | 4 (as built 3, 5 with the extension) | 7 (as built 9: root4 and the extension at the end) |
| `resume_market_v4` | 05 | admin | `New`; none beyond `core4`, bit 7 for stock, index and metal classes. As built: no bit per class | 5 | 16, and as built the extension after the price feed (file 05 6.9) |
| `restrict_market_v4` | 05 | admin or guardian | `Exit`; none. As built it, and `resume_market_v4`, write the time a market enters or leaves PAUSED in its extension (file 05 5.3) | 3 (as built 3, 5 with the extension) | 8 (as built 9: root4 and the extension at the end) |
| `set_price_source_v4`, `reset_price_v4`, `publish_price_v4` (the last two test oracle builds only) | 05 | admin | `New`; none beyond `core4` | 6 each (as built with the extension 6, 6 and 5) | 9 each, and as built the extension at the end, after root4 for the first two (file 05 6.9) |
| `set_session_v4` 6a55daf9e65eb9d5 | 05 | admin or session authority | `Exit`; none. As built: closing needs bit 9 (file 05 7.8) | 6 (as built 4) | 10 (as built 9) |
| `set_session_authority_v4` 49b5ea08420693df | 05 (7.8) | admin | `Exit`, runs while paused; none | 2 | 4 |
| `set_sizing_v4` eb67199fb397291d | 08 (2.1) | admin | `Exit`, runs while paused; none | 2 | 4 |
| `sync_price_v4` | 05 | anyone | `Exit`; none | 4 | 10 (as built 8, and the market's extension, writable with the book, when it has one) |
| `update_funding_v4` | 05 | anyone | `Exit`, refused while paused; none. As built: a running funding clock settles while paused and charges no paused second (file 05 6.9) | 4 | 9 (as built 7, and the extension when the market has one) |
| `schedule_funding_v4` 064fd5f225051b66 | this file (3.4) | admin | `Exit`; none | 4 | 8 (as built 9, and the extension when the market has one) |
| `grow_book_v4` 2d4fec07ce3b57e0 | 05 | admin | `New`; none beyond `core4` | 5 | 9 |
| `place_order_v4` | 07 (3) | order key | `New`; bit 1 for a claim, bit 2 when an order carries exits, bit 3 for a stop entry, bit 4 isolated; as built there is no stop entry (bit 3 is `new_funding`, which the order does not read) and a shared order is `place_shared_order_v4`, bit 7 (file 01 4, 10; file 07 3.3; file 02 6.1). The market's heap is writable and last whenever the root record publishes it, with or without exits (file 07 3.1) | 18 (19 with the extension) | 29 (28 without a budget), and the market's extension after stats4 (file 05 6.9) |
| `cancel_order_v4`, `cancel_all_v4` | 07 (4, 5) | order key (or owner on a schema-0 view) | `Exit`; none (never refused for market state); the writable trigger heap and the seat's home page are in the list because a cancel that releases dormant children writes the heap's record counter | 7 | 11 |
| `sync_view_v4` | 07 (7) | owner or order key | `Exit`; none | 2 | 13 |
| `open_trader_v4`, `open_trader_signed_v4` | 07 (10.1) | gate key; owner read-only (signed form: owner's message signature, instructions sysvar) | `New`; none beyond `core4` | 5 | 10, 11 |
| `close_trader_v4` | 07 (10.2) | owner | `Exit`; none | 7 once the pool is on (the sidecar, for a view that holds a seat); 6 before, the sidecar read only | 11 (as built, root4 and the sidecar after the live accounts) |
| `set_order_keys_v4`, `set_order_keys_signed_v4` | 07 (10.3) | owner (signed form: the owner's message signature with a distinct relayer paying) | `Exit`; none | 3 | 6, 8 (9 with the Ed25519 program) |
| `release_empty_seats_v4` | 07 (10.4) | anyone | `Exit`; none | 3 | 6 |
| `set_seat_access_v4` | 07 (10.5) | admin | `New`; none beyond `core4` | 4 | 7 |
| `set_market_access_v4` | 07 (10.6) | admin | `New`; none beyond `core4` | 2 | 5 |
| `vault_place_v4` 54fca6e2cc3a4a7e, `vault_cancel_v4` aaa3734d7d535cf2 | 07 (8; rules in file 04 7.2) | bot key (place), bot key or admin (cancel) | place: `New`; none beyond `core4` (bit 1 as `place_order_v4`; as built no exits, so never bit 2); the place names the market's heap, writable and last, whenever the root record publishes it (file 07 3.1); cancel: `Exit`; none. Both `Gate::NextOnly`; as built accounts in file 04 5 item 7 | 17, 6 | 28, 11 |

Every owner column entry names a file. A discriminator is `sha256("global:<name>")` first 8 bytes; rows with none shown take it from the owner file. Not an instruction of this layout: `set_pool_limits_v4` (11.3), a per-seat limit setter, a batch quote call and the inbox operator relay.

As built (`programs/noirwire-orderbook/src/lib.rs`), the rows above that the build does not carry are designed, not built: the migration of 9.1 to 9.3 (`begin_migration_v4`, `shadow_create_v4`, `grow_shadow_v4`, `init_root4_v4`, `count_v4`, `convert_seats_v4`, `convert_triggers_v4`, `convert_globals_v4`, `verify_v4`, `retire_v4`), which 9.6 replaces; `set_root_v4`, `upgrade_view_v4`, `extend_ledger_v4` (11.5), `set_house_v4` (the house seat is set by `enable_shared_budget_v4`, file 02 6), `grow_book_v4` and `backstop_reduce_v4` (file 08 5.3). The build's `_v4` instructions with no row above are the migration's as built (`count_seats_v4`, `migrate_root_v4`, `migrate_sidecar_v4`, `migrate_pool_page_v4`, `migrate_heap_v4`, `migrate_risk_page_v4`, `migrate_market_ext_v4`, `migrate_meter_v4`, `clear_triggers_v4`, `close_moved_account_v4`, 9.6) and the test networks' seams (`dev_activate_v4`, `dev_create_risk_page_v4`, `dev_cursor_v4`, `dev_meter_v4`, `dev_pool_reserve_v4`, `dev_sidecar_v4`, 4.4), which a mainnet build does not carry.

### 11.5 `extend_ledger_v4` (this file)

Same ABI as the live `extend_ledger` (code `programs/noirwire-orderbook/src/instructions/setup.rs:567-585`) with two more accounts: Root4 and the sidecar. It takes the number of rows to add, `rows`, at most `EXTEND_SEATS_PER_CALL` (33) and at most the remaining capacity (`34,492 - current rows`); the ledger and the sidecar both grow by **exactly `rows`** rows in the same instruction (one remaining seat grows each by 1, not by 33), the new seat rows' sidecar bytes are zero (a zero row is a free row, file 01 3.3), and `rows_ready` and `capacity` in the sidecar prefix are written. Accounts: admin (s, w), exchange (w, sponsor), root4, ledger (w), sidecar (w), rent vault (w), magic program: seven accounts plus the program, so keys 8, W = 5. Class `New`, no gate bit beyond `core4`, and it refuses `SeatTableFull` (13) beyond 34,492 seats. The ledger and the sidecar grow together so that the sidecar has at least as many rows as the ledger at all times (file 01 3.2); a page of the pool is not touched.

---

## 12. Errors

### 12.1 Existing codes this file relies on (code `programs/noirwire-orderbook/src/errors.rs`)

175 `LayoutNotActive`, 176 `LayoutAlreadyActive`; 150 `CustodyCapReached` (reused, `errors.rs:248-249`); 156 `SeatDepositTooSmall`; 13 `SeatTableFull`; pool errors 82 `PoolKindLimit`, 83 `PoolFull`, 84 `PoolReserveOnly`, 85 `PoolStaleHandle`, 86 `PoolCorrupt`, 87 `PoolCapacity`; 94 `SeatEpochExhausted`. The highest code in use today is 181 (`MarketNotRebound`, `errors.rs:298-300`). Codes 80, 157 and 158 were never assigned and 165 is retired (`errors.rs:268`); the gap test (`errors.rs:260-268`, 430) names exactly those holes, so a test must assert that **every code from 182 to the end of the table is assigned or is on an explicit reserved list** (the spare codes of the table below), not that no gap exists.

### 12.2 This file's codes (proposed)

216 `MigrationNotReady` (activation preconditions unmet), 217 `MigrationCursor` (a cursor argument out of order), 218 `MigrationActive` (any call refused by the freeze), 225 `ViewUpgradeRequired`: in the table of 12.3.

New: 296 `MigrationStep`, 297 `MigrationNonce`, 298 `MigrationManifest`, 299 `MigrationUnexpected`, 300 `MigrationCapacity`, 301 `MigrationFundingPending`, 302 `MigrationSpotMarket`, 303 `MigrationMarketNotHealthy`, 304 `MigrationNotPaused`, 305 `MigrationDigest`, 306 `MigrationIncomplete` (also: an out-of-order part), 307 `MigrationRent`, 308 `MigrationMeter`, 309 `MigrationOpenInterest`, 310 `FeatureOrder`, 311 `SettingOutOfRange`, 312 `ShadowMismatch`, 313 `MigrationBatch`.
The engine's error macro asserts engine and program codes are equal (code `programs/noirwire-orderbook/src/errors.rs:303-318`), so a name added in the engine takes the same number in the program.

### 12.3 Ranges, by owner (proposed; section 13 explains)

As built, codes are assigned in build order after the last code in use, never renumbered, and `programs/noirwire-orderbook/src/errors.rs` wins where it differs from the tables below: 182 `VaultTableFull`, 183 `VaultOutOfBounds`, 188 `HeapFull`, 189 `HeapCorrupt`, 190 `HeapCapacity`, 191 `RiskPageCorrupt`, 192 `RiskPageMismatch`, 193 `RiskRowMissing`, 194 `FeatureGateClosed`, 195 `DecimalsInvalid`, 196 `LeverageChangeUnsafe`, 197 `SignedOpenStillValid` (file 07 10.1), 198 `ChainIncomplete`, 199 `PoolPageMismatch` (file 01 4.1 and 16), 200 `AccessListUnavailable` (file 07 10.6), 201 `CancelLimitInvalid` (file 07 5, numbered 327 in its table), 202 `NoShortfallRecorded` (an engine error: a next-layout reconcile call in which no market it names records a shortfall, file 02 11), 203 `ExitInvalid`, 204 `ExitLimit` and 205 `ExitNotFound` (engine errors, file 01 12.2, 12.5 and 16; the carried table's 187, 186 and 188 are not used for them), 206 `FireNotAlone` (a program error: a pass reached from another instruction, or sent beside any instruction but the program's price sync and the compute budget program's, file 01 12.4), 207 `HeapShort` (a program error: attached exits turned on, or an exit set, while a perp market's heap holds fewer than two entries a ledger seat, file 01 7.4), 208 `HeapBestEffortFull`, 209 `ExitOnClosingOrder` and 210 `HeapAuditRange` (engine errors, file 01 7.4, 12.3a, 12.7 and 16; 211 to 219 that part's, unused), 235 `MarginModeLocked`, 236 `IsolatedNeedsInlineSlot`, 237 `IsolatedBucketShort`, 238 `IsolatedDebtOutstanding`, 239 `NotIsolated`, 240 `IsolatedInflowClosed` and 241 `SharedBudgetIsolated` (engine errors, file 02 4.9; the 229 to 239 range below and the 201 of the carried table are not used for them), 220 `SessionClosed`, 221 `SessionNotAllowed`, 222 `SessionTransitionInvalid` and 223 `FundingSettingsInvalid` (engine errors), 224 `SessionSignerInvalid`, 225 `MarketExtMissing` and 226 `MarketExtRefused` (program errors; file 05 6.9 and 7.8, 227 to 234 spare; the carried table's 192 and file 05's 278 and 279 are not used for them). An undefined feature bit is refused with `InvalidSettings`, not `SettingOutOfRange`. 280 `MigrationNotPaused` to 292 `MigrationCountRange` are the migration's engine errors and 293 `MigrationInboxMoved` its program error (9.6; 294 spare); the file 05 names the table below puts at 280 to 282 are not used for them. 307 `SizingSettingsInvalid`, 308 `SizingMarginUnfit`, 309 `SizingGroupUnfit` and 310 `SizingCapUnplaced` are the sizing check's engine errors (file 08 2); the range table's 307 to 310 of this file are not used for them. 311 `ProfitWaiting`, 312 `LossSettingsInvalid` and 313 `PrincipalUnnamed` are the loss bounds' (file 08 4 and 2.1), and 314 `WindDownEarly`, 315 `WindDownState` and 316 `WindDownPrice` are the dead-feed wind-down's (file 05 7.9); 12.2's 311 to 313 are not used for them. 410 `GroupWaitUnsettled` and 430 `GroupChangeUnsettled` are the group wait's program errors (file 08 4.2 and 2.4). 317 `DebtMarkUnnamed` is a liquidation or settlement naming a risk page read only, with bit 12 set (file 08 4.5). 380 `ClaimBookFull`, 381 `ClaimBookCorrupt` and 382 `ClaimBookInUse` are the claim book's (file 03 11). 331 `DepositClaimEmpty` is the deposit claim's (file 03 5.8). 332 was the migration's refusal of an inbox that had released a record; no call returns it now (file 03 5.7), and the number is never reassigned. 326 `MarginRiseWhilePaused` is a program error: `update_market_v4` raising `mm_bps` while the exchange is paused (file 05 5.3); the range table's 326 of file 07 is not used for it. So are 327 `MarginRiseNotDue`, a rise sent again before a full day has passed since its announcement and the last pause change of the exchange and of the market, and 328 `MarginRiseNeedsExt`, a rise of a market with no extension to record its announcement (file 05 5.3).

| Range | Owner | Contents |
| --- | --- | --- |
| 182 to 228 | this file (the table below) | the carried names, numbered once here; every other file cites a number from this table |
| 229 to 239 | file 02 | 229 `IsolatedNeedsInlineSlot`, 230 `IsolatedDebtOutstanding`, 231 `CustodyShort`, 232 `ApplyOutOfOrder`, 233 `ScanRange`, 234 `OiCapCeiling`, 235 `InsuranceDistress`, 236 `SweepPending`, 237 `IndexLimitReached`, 238 to 239 spare |
| 240 to 250 | file 03 | deposits: the numbers of file 03 (240 `InboxClosed` to 250 `InboxModeInvalid`, including 249 `UnsweptFunds`); 219 `InboxFull` and 221 `InboxGap` are in the table below |
| 250 to 264 (as built) | file 04, file 02 6 | vault and shared budget, engine errors (`crates/engine/src/error.rs`): 250 `VaultNotBootstrapped`, 251 `VaultAlreadyBootstrapped`, 252 `VaultBadBootstrap`, 253 `VaultClosed`, 254 `VaultNotAllowed`, 255 `VaultBelowMin`, 256 `VaultCapTotal`, 257 `VaultCapHolder`, 258 `VaultNothingPending` (nothing to cancel and nothing to claim), 259 `VaultInsufficientShares`, 260 `VaultSeat`, 261 `VaultCutoff` (a request at or after the cutoff, a close before it), 262 `VaultOwnerInvalid`, 263 `SharedOrderInvalid`, 264 `VaultSeatWouldEmpty`, 295 `VaultBotKey` (a vault trading call not signed by the bot key, or while there is none), 296 `VaultModeRefused` (the open door). Reused: `ZeroAmount` for a zero request, 182 `VaultTableFull` for a full holder table, 183 `VaultOutOfBounds` for limits outside R18 and an equity out of range, `StalePrice` for marks a close cannot use before the grace ends, `NotSeatOwner` and `SeatNotOpen` for a payee that is not the signer's open seat |
| 271 to 295 | file 05 | 271 `MarketIdOutOfRange`, 272 `MarketAlreadyCreated`, 273 `RiskRowMissing`, 274 `SessionParamsInvalid`, 275 `FundingNotDue`, 276 `FundingStale`, 277 `FundingOverflow`, 278 `SessionNotAllowed`, 279 `SessionTransitionInvalid`, 280 `ReopenRefused`, 281 `ReopenNeedsFreshPrice`, 282 `LeverageChangeUnsafe`, 283 to 295 spare |
| 296 to 313 | this file | 12.2 |
| 314 to 324 | file 01 | 314 to 316 the dead-feed wind-down's (file 05 7.9, not this table's), 317 to 324 spare |
| 325 to 327 | file 07 | 325 unassigned; 326 unassigned here, as built `MarginRiseWhilePaused` (above); 327 `CancelLimitInvalid` (`cancel_all_v4` with `max_cancels` 0 or above 32; the vault cancel has no `max_cancels` and does not use it), as built 201 (above), so 327 is as built `MarginRiseNotDue` (above) |
| 328 to 340 | unassigned | as built 328 `MarginRiseNeedsExt`, 331 `DepositClaimEmpty` and 332 retired (above) |

The carried table (182 to 228; the engine and the program carry the same number for a name, 12.2):

| Code | Name | Code | Name | Code | Name |
| --- | --- | --- | --- | --- | --- |
| 182 | `ChainIncomplete` | 183 | `PageMismatch` | 184 | `HeapFull` |
| 185 | `HeapCorrupt` | 186 | `ExitLimit` | 187 | `ExitInvalid` |
| 188 | `ExitNotFound` | 189 | `StopEntryInvalid` | 190 | `MarginModeLocked` |
| 191 | `IsolatedBucketShort` | 192 | `SessionClosed` | 193 | `SessionReopening` |
| 194 | spare (`JumpBandBreached` is cut) | 195 | `FeatureGateClosed` | 196 | `CustodyCapBelowBooked` |
| 197 | `BelowMinResting` | 198 | `RestingLimit` | 199 | `SharedBudgetNotEnabled` |
| 200 | `SharedBudgetExceeded` | 201 | `SharedBudgetIsolated` | 202 | `VaultClosed` |
| 203 | `VaultNotAllowed` | 204 | `VaultCapTotal` | 205 to 208 | spare (not used by file 04) |
| 209 | `VaultSeat` | 210 | `HouseSeatBusy` | 211 | `HouseRegistryFull` |
| 212 | `FundingParamsInvalid` | 213 | `DecimalsInvalid` | 214 | `RiskPageMismatch` |
| 215 | `SchemaUnknown` | 216 | `MigrationNotReady` | 217 | `MigrationCursor` |
| 218 | `MigrationActive` | 219 | `InboxFull` | 220 | spare |
| 221 | `InboxGap` | 222 | `SidecarMismatch` | 223 | `BackstopUnavailable` |
| 224 | `LeverageOutOfRange` | 225 | `ViewUpgradeRequired` | 226 | `PayeeInvalid` |
| 227 | `DebitCheckFailed` | 228 | `BackstopReduceOnly` | | |

`BudgetStopped` is receipt status 8, not an error. The vault part (file 04) names its model refusals without the `Vault` prefix in the rule text; the Vault-prefixed names above are the program errors.

---

## 13. Conflicts between files, and how they were resolved

| Item | Files in conflict | Resolution |
| --- | --- | --- |
| Gate bits `markets_v4`, `funding_v4`, `sessions_v4` | file 05 asked for three bits and a u64 word | no separate bits; they are `core4` (bit 0); stock sessions are bit 7 for creation and resume only (as built: the clock is bit 3 `new_funding` and sessions bit 9 `sessions`, and no bit is read per class, 3.2); `gates` stays u32 at offset 32 (nine bits used, 23 reserved); error is `FeatureGateClosed` (194) |
| Exits under a clear `core4` | 06 index said `core4` for everything, 9.4 and file 02 said exits never blocked | one gate matrix (3.2): class `Exit` reads no feature bit |
| Meter length | 80 or 88 | 88, tag `nwmeter_` (file 02) |
| Cursor and inbox | 6,368-byte inbox and 88-byte cursor | file 03's |
| Holder, request, epoch, allow accounts | separate accounts or entries | not used; entries are inside the Vault account (file 04) |
| `set_margin_mode_v4` | listed by file 04, removed by file 02 | removed; as built it exists (file 02 4.9) |
| `set_pool_limits_v4` | listed here, cut by file 01 | removed; page limits stay at the page's capacity |
| Error numbers | files 02 to 05 propose or leave open | ranges of 12.3; file 03's 240 to 250 kept |
| `DecimalsUnsupported` vs `DecimalsInvalid` | file 05 and 213 | 213 |
| Bit 3 of sidecar `flags` | backstop or unused | unused; seat 1 has bit 0 only |
| Sidecar `flags` bit 4 | file 04: escrow seat | adopted; file 02 lists bits 0 to 2 only (no collision) |
| Sidecar prefix, row offsets, bucket stride | files 02, 04, 06 used 32, 88, 93, 94 and 20 | file 01's: prefix 96, `incarnation` 112, `flags` 122, `shared_count` 121, stride 24 |
| `exit_limit` location | on the record or in `MarketExt` | `MarketExt` stores it, Root4 holds `exit_limit_max` (63) and `exit_limit_default` (8) |
| `exit_limit_max` and `max_heap_ops` | 64 and 32 here, 63 and 64 in file 01 | 63 and 64 |
| Stored LONG bit on an exit | needed here, not in file 01 | file 01's: no bit; the side is derived from the position sign |
| Tie packing and `TIE_NEW_BASE` | 2^32 or 2^50 | 2^50; converted ties `(sequence << 18) \| entry` with `entry = seat * 2 + which`; a migrated record is served before a new one at equal price |
| Heap `where` for a time or retry entry | 3 here, 5 in file 01 | 5 |
| Heap length | 64 + 96 * cap or 64 + 52 * cap | 64 + 52 * cap |
| `session_authority` key | file 05 (open point) | Root4 offset 96 |
| Live market count | six (code maximum) or one (live) | one: the migration covers exactly one market and refuses any other count |
| `init_root4_v4` creator of cursor and house entry 0 | files 02, 03 depend on it | adopted (section 9.1); it needs the Migration account (writable) and is step 1 only |
| Rent sponsor account shape | a read-only exchange plus a writing sponsor, or the live shape | the live shape: `exchange (w, sponsor)`, rent vault (w), magic program (README) |
| Pilot cap check | file 02 7.4 said rejected at `begin` | the upper bound at `begin`, the lower bound (`baseline_booked <= pilot_cap`) at the end of the count |
| Header bytes 8 to 10 | "bytes 8..11 zero" here | `ready`, `market_id`, `bump` as the existing header; schema at 11, aux at 12 |
| Trigger book length | `40 + 208 * seats` | `56 + 208 * 34,492 = 7,174,392` always (maximum capacity), independent of the ledger's rows |

---

## 14. Rehearsal and the operator steps

### 14.1 Rehearsal checklist

R1. Copy the live ledger and every account to a local rollup (the rehearsal tooling already does this for the earlier upgrade).
R2. Run the whole sequence of 14.2 on the copy, including an abort at each of S1, S2, S3, S4 (and one at S8 after a partial abort), and compare every old account with the snapshot (9.5) after each abort (C3, C4).
R3. Run it again to activation and compare per seat, not in total: for every seat row, the seat's collateral, spot balances, locked, every position (base, quote, checkpoint), every resting order, every trigger record, `seat_equity` and `seat_initial_margin` under the old and the new state with the same marks. A total that matches while two seats exchanged value fails. **Restart rehearsal:** repeat the conversion with a simulated crash and lost response after **every** successful batch of every instruction (the restarted client re-reads the record and resumes), and with a stale-slot and dense (many live records) and sparse (none) trace; both digests and every result must equal the uninterrupted run.
R4. Run the funding cases: P zero (freeze passes); P nonzero (freeze refuses; run the old step before the pause; freeze passes); the old step attempted after the pause (refuses, as expected); the first-touch window of 7.6 F4 at 12:59:59.
R5. Seed the cases of 5.4 (a stale record, an unknown flag, a missing heap index, a BELOW retry in the time heap which must be accepted, a spot market, a noncollateral spot balance (as built not a refusal, 5.4 C1: it must pass and be withdrawable after the switch), a flat debt that does not match the recorded shortfall, a capacity shortfall, two seats with swapped order counts, a nonzero unused tail slot) and check each refusal happens at count with nothing written, and the legitimate ones pass.
R6. Measure compute and loaded bytes of every call of section 6, the permission account's size and rent, and growth per transaction (one target twice, four targets once); set `SEATS_PER_CALL`, `SCAN_ENTRIES_PER_CALL` and `TRIGGERS_PER_CALL` at half of the measured limit.
R7. Measure the frozen duration: calls times round trip, at 2,048 and at 34,492 seats, for a dense and a sparse trace.
R8. Run the opening sequence of section 15 on the activated copy.
R9. Rehearse cleanup with the cleanup instructions under replenishment: fill the book and the trigger heap to their stated capacity from many seats, then clear with `cancel_all_v4` and `reap_exits_v4` while new orders keep arriving; the answer must be that capacity is recovered.
R10. Rent rehearsal: abort after partial growth (every shadow, created and half grown), abort with one extra lamport in a shadow, retire with an excess in the old stats, retire with the layout-scan absent, and an interrupted permission close; each must end with `shadow_created == 0` or `retire_bits` full and the receipts recorded, and none may leave the exchange unable to serve exits.
R11. Run the exclusivity test: begin an abort at S4 with both passes done, then call `activate_layout_v4` (must refuse), then finish the abort and check that a later migration starts from step 0 with an incremented nonce.

### 14.2 Operator steps, in order (the owner runs each by hand; each step names what to verify before the next)

As built the frozen steps are those of 9.6, in its order; the steps below that name `begin`, `count`, `convert`, `verify` or `retire` describe the design, not the build.

New make targets (proposed, one entry point, `ops/migrate.ts` behind `make rehearsal-migrate` and `make mainnet-migrate`): `STEP=plan|prepare|freeze|count|convert|verify|activate|retire|open|abort`, each showing the state and sending only with `APPLY=yes`, each resumable. Existing targets used: `mainnet-status`, `mainnet-pause`, `mainnet-market-status`, `mainnet-smoke`, `mainnet-trigger-books`, `mainnet-layout` (replaced by `mainnet-migrate`). The `plan` step computes every check of 5.4 off-chain from the live accounts, including the capacity check of C8, so a refusal is known before the pause.

1. `make rehearsal-migrate STEP=plan` on a copy. Verify: it prints the market, seat rows, expected refunds, funding state and each C-check as a table, with no refusal.
2. Run steps 3 to 14 on the copy through activation, then the opening sequence. Verify: R2 to R11 pass and the timings are recorded.
3. Build the mainnet executable and run the build check. Verify: `ops/mainnet-build.ts` passes and reports no forbidden name or discriminator (9.5).
4. Deploy the executable with the upgrade authority. Nothing in any account changes. Verify: `make mainnet-status` shows layout `NWX3`, not paused, exactly one market, open interest as expected; `make mainnet-smoke` passes on the old instructions.
5. `make mainnet-migrate STEP=plan`. Verify: identical in shape to the rehearsal plan; record the manifest commitment and the pilot cap choice (an owner setting, at least the booked sum plus the surplus, at most 2^50).
6. `STEP=prepare APPLY=yes` (`begin_migration_v4`, `init_root4_v4`, then `shadow_create_v4` and `grow_shadow_v4` until every shadow is full). Verify: `Migration.step == 1`, `shadow_full` bits full, `rent_created + rent_grown` equal to the plan's table (4.4), and `make mainnet-smoke` still passes (S1 serves the old layout). Do not run any structural admin instruction from here until the freeze; if one must run, call `begin` again (refresh) afterwards.
7. If anything must be abandoned: `STEP=abort APPLY=yes`. Verify: layout `NWX3`, `Migration.step == 0`, snapshot equal, the nonce rose.
8. Settle the old funding: run the old `update_funding` if the plan says `P != 0` or the interval is due, then `make mainnet-pause APPLY=yes` immediately (same transaction where the tooling allows). Verify: paused, `reconcile_cursor == 0`, `P == 0`.
9. `STEP=freeze APPLY=yes`. Verify: layout reads `NWM4`; every old call returns 218; `Migration.step == 2`. From here the exchange is unavailable until activation or abort; the expected duration is the measured R7 figure.
10. `STEP=count APPLY=yes`. Verify: no refusal; `live`, `stale`, `page_need`, `baseline_booked <= custody balance <= pilot_cap`; read the surplus. If anything refuses, `STEP=abort`, fix, restart at step 5.
11. `STEP=convert APPLY=yes`. Verify: `done_bits` 1, 2, 3 set, `converted + stale` equals the old active count, `step == 4`.
12. `STEP=verify APPLY=yes` twice at distinct slots. Verify: `pass == 2`, `sealed_bits == 0`, per-seat comparison clean; keep the output.
13. `STEP=activate APPLY=yes`. This is the point of no return. Verify: layout reads `NWX4`; `Migration.step == 5`; meter `booked == baseline`, `cap == pilot_cap`, `stage == 0`; every old call returns 176; `core4` clear so every admission call returns 195 while exits run.
14. `STEP=retire APPLY=yes` (three closes, at any time). Verify: `step == 7` when all three bits are set, receipts recorded, old accounts absent. A failed close does not block step 15.
15. `STEP=open`: section 15 in order. Verify before each feature the checks listed there.

If any step fails after activation, only forward repair applies (9.4); pause with `set_paused` (and, before `core4` is first set, leave it clear); exits keep working.

---

## 15. Staged opening after activation

Every new feature starts switched off (3.2). The order, and what is checked before each step. "Soak" is an owner setting, left open here. As built every admin call of these steps, and the custody cap and the inbox skip, goes through `make mainnet-next-admin ACTION=...` (`ops/next-admin.ts`; `docs/LAUNCH.md`, After the switch): a dry run without `APPLY=yes` loads no key and prints the instruction; with it the call is simulated first and a refusal sends nothing.

| Step | Action | Checked before it |
| --- | --- | --- |
| 1 | `set_features` bit 0 (`core4`) **while paused**; run `sync_price_v4` on the market (exits run while paused); custody cap stays at stage 0 (`CAP_PILOT`) | audit N1 (pool accounting: every slot is free, in a chain or in a heap entry), heap audit clean, the risk row equals its sources (the Market's price, the Book's `funding_index`), custody balance at least booked (I2), no open shortfall |
| 2 | unpause with `set_paused(false)`; run `update_funding_v4` once | step 1 checks hold. The funding call may answer "not due": that is a healthy result when the window was just started by the first touch (7.6 F4); the keeper pass is done when `funding_touch != 0`. As built there is no "not due" answer and no `funding_touch`: a call before a step ends succeeds and writes nothing. A pause or unpause needs no funding call beside it: on the next layout `set_paused` records each change with its time and every clock leaves the paused span out at its next settle (file 05 6.9, Pause); the unpause names the root record and every market extension (`make mainnet-pause` does) and is refused with `PauseNotSettled` while a running clock has not settled since the pause; an idle clock never holds it, and at the launch, `new_funding` never yet set, every clock is idle |
| 3 | bit 1 `new_claims` | step 2 soak passes; pool reserve at least `pool_reserve`; R9 cleanup rehearsal passed |
| 4 | bit 2 `attached_exits` | step 3 soak; heap audit |
| 5 | bit 3 `new_funding`, with `update_funding_v4` for every market with an extension in the same transaction; to clear it later, the same calls before `set_features_v4` so the steps that ended are written (file 05 6.9, The switch) | step 2 soak; it needs no other bit |
| 6 | bit 4 `isolated_margin` | step 3 soak; margin vectors of file 02 pass on live state |
| 7 | bit 7 `shared_budget`, then `enable_shared_budget_v4` on the house seat | step 3 soak; the house maker budget funded (the enable is tested **after** the bit is set) |
| 8 | bit 9 `sessions`; create stock markets paused and reduce-only first; resume one by one | step 3 soak; oracle freeze behaviour read (file 05, open point 2) |
| 9 | custody cap stage 0 to 1 (`CAP_WIDENED`) | a soak at stage 0, I2 holds, `high_water` below the cap |
| 10 | vault: bit 6 `vault`, then `vault_init_v4` and a token bootstrap (at most 10 USDC, locked for ever) with mode closed, then allowlist with the operator's key allowed, whose deposit request is the working capital and redeems (file 04 R5; file 04 keeps the pilot allowlisted) | cap stage at least 1 (step 9), step 3 soak |
| 11 | custody cap stage 1 to 2 (`CAP_OPEN`) | a soak at stage 1, I2 holds, `high_water` below the cap |
| 12 | bit 8 `inbox_credit` last | file 03 gate experiments passed, inbox mode set, the cap at stage 2 or the stage file 03 14 names, the inbox crediting bot running (file 03 5.9; `docs/LAUNCH.md`, the move's step 25) |
| any, before the first cap above one lot of a market created after activation | `ACTION=sizing` with the owner's keeper steps, gaps and shares (`set_sizing_v4`), then bit 10 `sizing`; from then on raise a cap with `ACTION=update-market`, which names the pages the check reads | the sizing report of `ACTION=sizing` (dry run) shows every market fitting its margin rule and every group inside its share of insurance (file 08 2.6); where a group does not fit, its caps are lowered first, since the check refuses no lowering |
| any, after bits 10, 11 and 12 | bit 15 `group_wait` (file 08 4.2); clearing it goes back to the exchange-wide wait | no perp market unsettled and the profit wait after the last one passed (`GroupWaitUnsettled` otherwise); the rollback condition of `docs/LAUNCH.md` read, since once a page is stamped no earlier build can be deployed |
| any, once the keeper runs | `ACTION=loss-settings` with `DEAD_AFTER` (`set_loss_settings_v4`), then bit 14 `wind_down`, which needs no other bit and admits no user call; a wind-down itself is `ACTION=wind-down` (file 05 7.9), only for a market whose feed has stopped for good | `dead_after` is between `MIN_DEAD_AFTER` and `MAX_DEAD_AFTER` (bit 14 cannot open while it is 0); the keeper's settlement walk runs (`settleSeatsLeft` in its health file) |

Rules: one bit per call and never in the same transaction as a cap change (3.2); clearing an optional bit (1 to 8) is the kill switch for that feature and never blocks an exit, and `set_paused` stops all admission (`core4` itself never clears); cap amounts `CAP_PILOT`, `CAP_WIDENED`, `CAP_OPEN` and every soak length are owner choices.

**The claim book comes before the inbox route.** Before `configure_inbox(open = 1)` and before any record is marked bound for credit, the claim book is created, grown to its maximum and read back (file 03 3.4, 14.1), and on a network that ran the route before, every claim of the earlier per-depositor form is shown drained (file 03 5.8). The upgrade to the book changes no inbox state: the cursor creation of the move is never run again on a route that has state.

---

## 16. Test vectors

V1. Tie packing (7.4): sequence 7, seat 12, which 1: entry `12 * 2 + 1 = 25`, tie `7 * 262,144 + 25 = 1,835,033`. Maximum: sequence `2^32 - 1`, seat 34,491, which 1: entry 68,983; tie `1,125,899,906,649,463 < 1,125,899,906,842,624`.
V2. Booked sum (7.7) and the per-seat check (5.5): seat A collateral 1,000,000, spot available 200,000, locked 50,000, one slot base +3, quote -3,000,000, checkpoint 100, index 110: slot term `-3,000,000 - 3 * 10 = -3,000,030`; seat B collateral 500,000, base -3, quote +3,000,000, checkpoint 100: slot term `3,000,000 + 30 = 3,000,030`. Sum `1,000,000 + 250,000 - 3,000,030 + 500,000 + 3,000,030 = 1,750,000`. With a custody balance of 1,800,000 the surplus is 50,000. **A risk row or sidecar that copied index 100 instead of 110** values A at `-3,000,000` and B at `+3,000,000`: the total is still 1,750,000 and the old digests still match, but the per-seat value of A differs by 30 from the old-rules value, so the verification refuses (`MigrationDigest` or `SidecarMismatch`). A check that compared totals and digests only would pass it.
V3. Rent (9.2): one trigger book of 7,174,392 bytes: `(7,174,392 + 60) * 32 = 229,582,464`. Root4 `(256 + 60) * 32 = 10,112`. Migration `(576 + 60) * 32 = 20,352`. A view upgrade `(4,856 + 60) * 32 - (3,736 + 60) * 32 = 35,840`. A shadow created at 10,240 and grown once to 20,480: `329,600 + 327,680 = 657,280 = (20,480 + 60) * 32`; one extra lamport gives a refund of 657,281 at abort, accepted, recorded in `rent_aborted`.
V4. Shadow rent at launch size (1 market, 2,048-seat sidecar, 8 pages of 4,400 slots): sidecar `(262,240 + 60) * 32 = 8,393,600`; 8 pages `8 * (563,328 + 60) * 32 = 8 * 18,028,416 = 144,227,328`; MarketExt 10,112 and the heap at two entries a seat, 4,115 entries with its 36-byte tail `(214,080 + 60) * 32 = 6,852,480`; globals 10,112 + 4,736 + 10,880 + 31,616 + 4,736 + 192,640 (seven risk pages) = 254,720; Migration 20,352: total `8,393,600 + 144,227,328 + 10,112 + 6,852,480 + 254,720 + 20,352 = 159,758,592` lamports (derived, before permission accounts; the test recomputes it from the table of 4.4). As built the record and the census replace the Migration account and the move takes the pages to 256 slots, grown after the switch; 9.6 gives those figures. With the sidecar at 34,492 seats (`(4,415,072 + 60) * 32 = 141,284,224`) and the same pages: `286,778,624` lamports (derived). The pages hold 4,400 slots each at launch; how many open positions they carry is a count check (V11).
V5. Batch counts (6): 2,048 seats at 256 per call is 8; 34,492 is 135. Record scan: 68,984 entries at 2,048 per call is 34 calls.
V6. Loaded bytes (6): `convert_triggers_v4` at launch pages `10,485,616 + 4,415,072 + 7,174,392 + 30,588 + 4,506,624 + 160 + 596 + 576 + 256 = 26,613,880`; at maximum pages and heap cap 8,192 `56,058,172`; `freeze_v4` `17,792,857`; `convert_globals_v4` `15,604,164`.
V7. The old funding step is no longer dropped (7.6): `P != 0` at freeze refuses. First-touch window: touch at second 46,799 gives due `50,400` (7.6 F4).
V8. View offsets (8): `used` read at 3,728, written at 4,848; the account is 4,856; `results_written` is 8 bytes at 184, and a value `2^32 + 5` survives the upgrade.
V9. Root4 alignment: every u64 offset `16, 24, 48, 56, 64` is divisible by 8.
V10. Migration alignment: u64 fields at 32, 40, 48, 56, 64, 72, 80, 88, 96, 104, 112, 120, 464, 472 and the array at 496 are multiples of 8; total `576 = 72 * 8`.
V11. Capacity (C8): a page of 4,400 slots with `pool_reserve` 64 offers at most `4,400 - 64 = 4,336` slots. A migrated market with 2,168 positions homed on one page needs `2 * 2,168 = 4,336` placeholders and passes; 2,169 needs 4,338 and refuses `MigrationCapacity`. A page of 32,768 slots offers 32,704 and holds 16,352 positions.
V12. Old trigger book geometry (7.4): length `16 + 40 + 208 * 34,492 = 7,174,392` whether the ledger has 2,048 or 34,492 rows (never 426,024 at 2,048 rows); the record of seat 12, stop loss, is at `56 + 192 * 12 + 32 + 80 * 1 = 2,472`, its take profit at `2,392`.
V13. Order tally (C7): seat 5 has `slot_orders = 1` and seat 6 has `slot_orders = 2` while the book holds two orders of seat 5 and one of seat 6: the sums agree (3 = 3) and the count still refuses.
V14. Pilot cap (5.2): `pilot_cap = 2^50 + 1` refuses at `begin`; `pilot_cap = 2^50` and a booked sum of 2^50 + 0 passes; a booked sum 1,750,000 with `pilot_cap` 1,000,000 refuses at the end of the count (`MigrationMeter`), not at `begin`.
V15. Abort exclusivity (9.1): `pass == 2`, step 4, first `abort_migration_v4` call sets `step = 8`, `pass = 0`; `activate_layout_v4` then refuses (`MigrationStep`); an abort that only set a flag bit would leave activation able to pass with a closed page, which is why the abort sets the step.
V16. Call counts (6): launch size about 178 frozen calls; 34,492 rows about 686; 8,192 live records about 1,610.

---

## 17. Cut from scope, and the room left

Cut: a separate freeze account (the layout field is the freeze); a "readback after activation" pass (verification moves before activation, where nothing has changed yet); **every per-market array and second-market support** (one market; the freeze, the globals calls and the verification lists would exceed the 64 MiB limit with a second); a fresh NWX4 exchange path; the partial-funding acceptance (F2) and its fields; zeroing of dead seat bytes and Book premium fields at retire; retirement as a precondition of `core4`; `set_root_v4` setters for `pool_reserve` and `max_page_slots`; route 2 of file 03 from the index; a program block on structural admin calls in S1 (the structural commitment at `freeze_v4` replaces it); a digest recomputation at abort (structural read-only account lists replace it); the per-feature `markets_v4`, `funding_v4`, `sessions_v4` bits; instructions that rewrite a sidecar row after activation.

Room left: gate bit 5 and bits 16 to 31, three reserved Root4 bytes in each page's `pool_supply` entry, 24 in all (the 136 once reserved now hold `pool_supply`, `heap_steps` and `heap_steps_high`, and `pool_supply` keeps a flag where it kept a count), 16 reserved Migration bytes at 496 and 8 at 376, error codes 328 to 330 and 333 to 340 unassigned (332 retired), and the `NWM4` value is reusable for a later migration.

---

## 18. Open points (owner choices or measurements)

1. **Pilot custody cap and the later two stages.** Amounts `CAP_PILOT`, `CAP_WIDENED`, `CAP_OPEN` and every soak length. Recommendation: pilot cap at the booked sum plus the surplus plus a small margin the owner names at step 5; widen only after one full week of clean audits.
2. **Compute per batch.** All batch sizes are proposals. Measurement: R6 on the copy. Recommendation: half the measured maximum.
3. **How long the exchange may be frozen.** Measurement: R7. At 2,048 seats the derived count is about 178 calls (6); at 34,492 about 686. Recommendation: do the freeze at the quietest hour; abort if step 10 has not started within a time the owner names.
4. **The old funding period.** Recommendation: run the old step just before the pause (F1) and freeze right after.
5. **Maker access on the live market.** The live market was opened with an invite list; from activation any seat may rest orders (7.5). Recommendation: confirm that is intended before step 13; if not, keep the market reduce-only at step 15 until an access rule exists.
6. **Whether to allow the new funding rule to be switched off.** It cannot be gated (the old rule disappears at activation). Recommendation: keep it on; a setter that zeroes `interest_micro_bp` and `skew_max_micro_bp` per market (file 05) is the soft off.
7. **The exit flag bits (D3).** Resolved here: no LONG bit, the count pass checks it against the position sign (C5). No owner choice remains.
8. **Rollup rent of shadow accounts before freeze.** About 153.9 million lamports at launch size (V4) is held by the exchange sponsor during S1 and is refundable only on abort; it is permanent after activation. Recommendation: fund the sponsor first and check its balance at step 6.
9. **Whether the 56 market ids are worth the pool page and risk page size.** Cut would be 8 ids (one risk page). Recommendation: keep 56; the cost is 192,640 lamports.
10. **The same-transaction rule of 3.2 item 5 is tooling, not program.** Recommendation: accept; a program rule needs both the meter and the root in one instruction's account list.
11. **Pool size at the freeze.** At launch pages (4,400 slots, reserve 64) one home page carries at most 2,168 migrated positions; beyond it the count refuses (V11) until the page is grown. The live market has no open interest, so the figure is a ceiling and not a pressure. Recommendation: grow the pages before the freeze only if the plan output names a page above 80 percent.
