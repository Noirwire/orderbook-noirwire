# NWX4 part 7: orders, seats and trader calls

This file specifies the order, cancel, seat and trader instructions of NWX4: `place_order_v4`, `cancel_order_v4`, `cancel_all_v4`, `sync_view_v4`, `open_trader_v4`, `open_trader_signed_v4`, `close_trader_v4`, `set_order_keys_v4`, `set_order_keys_signed_v4`, `release_empty_seats_v4`, `set_seat_access_v4`, `set_market_access_v4`, `vault_place_v4` and `vault_cancel_v4`. It is the part the other files call "the order part" and "the orders part". It owns the order wire format, the order of checks, the matching loop, the order record flags it stores and the result record bytes. A batch call across markets was considered and is not part of the layout (section 6).

Marks, as in the other files: (code) read from source with `file:line`; (derived) arithmetic shown; (proposed) a choice made here; (measured) read from a run, with its scope; (estimate) a compute figure with no measurement behind it. Notation: `(s)` signer, `(w)` writable, `(r)` read only. `W` counts writable accounts including the fee payer. Keys count every account key including the program. `X` is exchange (r) and root4 (r). A loaded-bytes figure is the sum of the account sizes of README section 3, launch (pool page 563,328, heap 30,588) and maximum (pool page 4,194,432, heap 426,048), the lengths of file 01 4.

Hard limits every figure respects: 37 writable accounts per transaction including the fee payer; 64 MiB (67,108,864 bytes) of loaded account data; the default 32 KiB heap; about 1.4 million compute units (assumed, not measured); trading is a single writer on the ledger.

---

## 0. Depends on, provides, scope

### 0.1 Depends on

| # | From | Exact need |
| --- | --- | --- |
| D1 | File 06 (3.1, 3.2, 11.4) | Layout classes and the codes `LayoutNotActive` 175 and `MigrationActive` 218; gate bits 0 `core4`, 1 `new_claims`, 2 `attached_exits`, 3 `new_funding`, 4 `isolated_margin`, 6 `vault`, 7 `shared_budget`, 8 `inbox_credit`, 9 `sessions` (as built; bit 5 unused; there is no `stop_entries` bit, because the stop entry of 3.4.2 is not built); `FeatureGateClosed` 194 (as built; 195 in the carried table of file 06 12.3); `Root4.perp_mask` (as built neither `Root4.min_resting_notional` nor `Root4.max_resting` exists: bytes 40 to 63 of Root4 hold the house seat record, file 06 4.2); the index of 11.4 and the error ranges of 12.3 |
| D2 | File 01 (3, 6, 8, 12, 14) | The rules of 0.4; the sidecar row (taker_mask 104, incarnation 112, flags 122), `take_seat` and release sites, `ExitSpec` (48 bytes, 12.2), exit rules, `Order.flags` bit 1 `ATTACHED` and `padding[0]`, the hook `on_order_terminal(seat, order_seq, reason)`, staging and apply (14.1, 14.2), the bounds `max_tx_pages` 8, `MAX_HEAP_OPS` 64, `MAX_LIST_VISITS` 512 (14.3), scratch 22,432 bytes (14.4) |
| D3 | File 02 (4, 5, 6, 8, 10) | `margin_mode` and `isolated_fund` semantics (4.1, 4.4), errors 190, 191, 229, 230; `Order.flags` bit 2 `SHARED_BUDGET`; `shared_clip` (6.3); the per-fill order (5.1); the `destination` byte; the backstop path by seat index; `debit_check` |
| D4 | File 05 (3, 7, 8) | The risk row and its reader (`usable_mark`, `valuation_mark`), `effective_session`, the unwind rule (7.6), `FundingStale` 276 and `FUNDING_GRACE` 900, `house_delta(ext, now, d)`, `MarketExt` (`funding_due` at 56, `exit_limit` at 18) |
| D5 | File 04 (7.2) | `vault.bot_key`, `VaultBotKey` 295 (as built; 264 is `VaultSeatWouldEmpty`), the vault seat's cross-only rule, `vault_cancel_v4` also signed by `exchange.admin` |
| D6 | Live code | `place_order` and its helpers (`crates/engine/src/orders.rs`), `release_order` (`crates/engine/src/book.rs:151`), the trader, access and trading instructions (`programs/noirwire-orderbook/src/instructions/trader.rs`, `access.rs`, `trading.rs`), `use_order_key` (`view.rs`), `OrderResult` and `ViewData` (`programs/noirwire-orderbook/src/state.rs`) |

### 0.2 Provides

| # | To | What |
| --- | --- | --- |
| P1 | Files 01, 02, 04, 05, 06 | The wire format and check order of `place_order_v4` (section 3), the `place_core` entry the backstop path and the trigger fire call (3.9), the removal reasons of the hook (3.7), the result bytes (section 9), the instruction rows (section 12) |
| P2 | File 02 item 8 | `order_flags` is byte 102 of the `place_order_v4` data (counting the 8-byte discriminator); bit 0 asks for a shared-budget order |
| P3 | File 02 item 11 | The liquidation result's `destination` is byte 60 of the 64-byte result (section 9) |
| P4 | File 05 open point 7 | Resting orders are revalidated at every fill with the current settings (3.6); `update_market_v4` need not refuse for resting orders |
| P5 | File 06 | Rows for 11.4 (section 12), the error block (section 13), the floors of 3.6 step 2, the open points of section 16 |

### 0.3 Scope and cuts

In scope: everything listed in the first paragraph. Cut, on purpose, to stay inside the hard limits (each is a reserved byte or an error, never an option):

1. No amend or modify in place. A change of price or size is a cancel plus a place.
2. No cancel-by-hint list. `cancel_all_v4` clears a market of the seat in one scan; an individual cancel is by order sequence.
3. No batch call across markets (section 6), for the house maker or for the vault bot.
4. No stop entry for the vault seat, no isolated stop entry, no reduce-only stop entry (file 01 6.4 and file 02 cut the first two; the third is cut in 3.4.2).
5. No maker allowlist after activation (file 06 7.5). The seat taker list and the market taker list stay. What protects the pilot instead is listed in 3.10. As built, the maker switch is kept as a market setting, off at launch (3.10, 10.6).
6. No resting reduce-only order. A reduce-only order behaves as in the live code: it matches and never rests (R1). `Order.flags` bit 3 stays reserved, zero.
7. Shared-budget orders are accepted only from a house seat (R5); as built, from a seat the admin gave a budget, never a vault seat.
8. `set_seat_access_v4` no longer cancels resting orders and carries no maker mask (the live call needs every perp book, `access.rs:100`). As built, it cancels nothing and keeps the seat's maker list as it is (10.5).
9. No separate `kind` byte: a stop entry is `entry_kind` 1 on the ordinary order bytes.
10. Eviction of a resting order by a full book is done only when the evicted seat's home page is among the pages named (3.8).

### 0.4 What this file assumes from file 01

This file is written against these rules of file 01 (6.6 P1, 7.4, 9.1):

- **A1. A position claims its exit slots together with itself.** Claiming a position takes two pool slots for its two guaranteed exits at the same time, while places are open for its market (file 01 6.6): an inline position takes 2 slots, a position in the pool takes 3 (its body and the 2). As built the places never refuse the claim: a page that cannot give them leaves the slot without them until a later order or takeover of the seat on that market claims them (file 01 6.6 P1). There is no per-seat limit on pool slots and no admission step; sidecar row bytes 116 to 119 are reserved zero. The members of a position's list (exits and the stop entry) are covered by those 2 slots up to two; every member beyond two takes one more pool slot from the page's free slots above its reserve.
- **A2. No heap count for the places.** A position's two places are slots of its seat's home page, not heap records: the heap header count `records` counts exit records only, and no claim is refused for heap room. What keeps the heap from refusing a holder's pair is its size, two entries per ledger seat (file 01 7.4 as built). The consequence for a launch market is stated in 3.10.
- **A3. The hook walks a position's list and may write the heap header.** Releasing a member changes `records`, so every instruction that can release a member names the market's heap (w).
- **A4. The seat's two reserved slots are never taken by another seat**, so a seat that holds a position can always attach a take profit and a stop loss with no further admission (guarantee (a) of file 01 9.2, kept).
- **A5.** Records, `ExitSpec`, the 112-byte bodies, the heap and `fire_triggers_v4` are otherwise as file 01 has them.

---

## 1. Constants

| Constant | Value | Source |
| --- | --- | --- |
| `MAX_OPEN_ORDERS` per seat per market | 32 | (code) `crates/engine/src/state.rs:12` |
| `MAX_FILLS`, `Exchange.max_steps` ceiling | 32 | (code) `crates/engine/src/state.rs:14`; `programs/noirwire-orderbook/src/state.rs:484,983` |
| `NEXT_LAYOUT_MAX_STEPS` (as built) | 15: the steps one next-layout call makes, `min(max_steps, 15)` (`Exchange::steps_per_call`); 16 fills of makers at twelve positions took 1,367,183 compute units on the local network before the loss bounds were built and ran out of the 1,400,000 after, so the bound is 15 (README 5.1). `place_order_v4` gives some up for work that measurement did not carry (3.6, `Exchange::place_steps`) | `programs/noirwire-orderbook/src/state.rs` |
| `STEPS_FOR_EXTENSION`, `STEPS_FOR_EXITS`, `STEPS_FOR_REDUCE_ONLY` (as built) | 1, 2, 2: the steps `place_order_v4` gives up for a market with an extension, for attached exits and for a reduce-only order (3.6) | `programs/noirwire-orderbook/src/state.rs` |
| `SKIPS_PER_STEP` (as built) | 12: the skips under a stop that cost one step of `place_order_v4` (R1) | (code) `crates/engine/src/orders.rs` |
| `MAX_SKIPS`, the walk budget of one order under a stop (R1) | 96 | (code) `crates/engine/src/state.rs` |
| `MAX_EXPIRY_AHEAD` | 60 s | (code) `programs/noirwire-orderbook/src/state.rs:62`, as file 06 section 2 |
| `SHARED_MAX_ORDERS` | 56 | file 02 |
| `ATTACH_MAX_PER_CALL` (exits per order) | 8 | file 01 |
| `max_tx_pages` | 8 | file 01 14.3 |
| `OI_CAP_CEILING` | 2^17 = 131,072 lots | file 02 |
| `CANCEL_ALL_MAX` | 32 (equals `MAX_OPEN_ORDERS`) | (derived) |
| Result kinds in use | 1 to 6, 9, 10, 11 (code `programs/noirwire-orderbook/src/state.rs:280-288`) | (code) |
| Effective minimum notional | `max(MarketParams.min_notional, Root4.min_resting_notional)`, 1,000,000 atoms (1 USDC) at launch; as built `MarketParams.min_notional` alone (R2) | (proposed) |
| Result byte 60 | `wanted_page` (kind 1) or `destination` (kinds 5, 9) | (proposed) |

---

## 2. Order record, flags and stored bytes

The book record does not change. `Order` is 64 bytes: price 0, remaining 8, sequence 16, locked 24, expiry 32 (i64), secret 40 (16 bytes), seat 56 (u32), flags 60, padding 61 to 63 (code `crates/engine/src/state.rs:531-546`). The book stays 131,160 bytes (16 + 72 + 2 * 1,024 * 64) at its maximum capacity, and a market's book keeps the sizes of file 06; there is no book migration.

| Field | Bits and bytes | Meaning | Written by |
| --- | --- | --- | --- |
| `flags` bit 0 (value 1) | `ORDER_FLAG_ASK` | the order is an ask | live |
| `flags` bit 1 (value 2) | `ATTACHED` | dormant or bound exits name this order as parent | file 01 |
| `flags` bit 2 (value 4) | `SHARED_BUDGET` | no margin lock; fills clipped by the seat check; not counted in `open_bid_lots` / `open_ask_lots` | file 02 |
| `flags` bits 3 to 7 | reserved, zero (bit 3 would be a resting reduce-only order, which does not exist, 0.3 item 6) | | |
| `padding[0]` (byte 61) | number of exits attached at placement, at most 8 | | file 01 |
| `padding[1]`, `padding[2]` (62, 63) | reserved, zero | | |

The margin mode of an order is the mode of the seat's slot (file 02 4.1), so the order carries no mode; post-only matters only at placement, so it is not stored. `release_order` (`book.rs:151`) and the settlement of a maker fill (`settle_perp_maker`, `orders.rs:443-468`) change `open_bid_lots` / `open_ask_lots` only for an order whose `flags & SHARED_BUDGET == 0` (the "ordinary" orders); the open order count (`slot_orders`) counts every order. How removal and settlement divide the work is fixed in 3.6 step 9 and 3.7.

Snapshot: `OrderView` (64 bytes, `crates/engine/src/snapshot.rs:12-21`) keeps its layout; its `flags` byte at 56 copies the order's flags and its first padding byte at 57 copies `padding[0]`; 58 to 63 stay zero.

**What the activation pass must check about the orders it carries over.** The live writer only ever stores `flags` 0 or 1 with zero padding (code `orders.rs:1146-1159`), but that is a fact about the writer and not a check on stored bytes. The frozen pass that file 06 runs must therefore reject, per order: a `side` that disagrees with the side it sits on, `flags` bits 1 to 7 set, any non-zero padding, a zero sequence, a sequence not strictly below the book's `next_order_seq`, a repeated sequence, `remaining` of zero; and per seat and market: the number of the seat's orders and the sum of their `remaining` per side must equal the seat's `slot_orders` count and `open_bid_lots` / `open_ask_lots` exactly, for that seat, not as an aggregate over seats. `next_order_seq` must be at least 1: the value 0 is never issued (3.6) and marks a standalone exit in file 01. No evidence says the deployed bytes are wrong; the check makes the later rules (a removal subtracts lots once) safe by construction.

---

## 3. `place_order_v4`

### 3.1 Signer, accounts, W, keys

Signer: one of the four order keys of the view (also the fee payer). Accounts in order: order_key (s, w), view (w), exchange, root4, ledger (w), sidecar (w), market (w), market_ext (w), book (w), tape (w), stats4 (w), heap (w), risk pages 0 to 6 (r), home pages (w, one to eight, in rising page id), [maker_budget (r), last, only when `order_flags` bit 0].

`W` = order_key, view, ledger, sidecar, market, market_ext, book, tape, stats4, heap = 10, plus up to 8 pages = **18** (derived). Read-only: exchange, root4, 7 risk pages, maker_budget = 10 with the budget. Accounts 28, **keys 29** with the program (derived); 28 keys without a budget.

**`market_ext` as built.** The account sits after stats4, then the heap last when exits ride the order (`PlaceOrderV4`). Its Anchor declaration does not mark it `mut`, so the IDL shows it read only; the program reads it only while the root record lists an extension for the market (`market_ext_mask`), and then refuses the call with `MarketExtMissing` unless it was passed writable (`v4_funding::named_ext`). A client built from the IDL must therefore mark it writable for a market with an extension; the account's IDL docs say so, and the SDK does it (`withExt`). The same holds for `fire_triggers_v4`.

No `price_feed` and no writable risk page: the mark, its age and the session come from the market's risk row (file 05 7.5), and a fill never changes a risk row. The quote guard comes from the exchange account (`exchange.quote.passes(now)`, code `programs/noirwire-orderbook/src/market.rs:20`), which is already in the list; the risk row carries no quote guard.

The seat's own home page must be among the pages named (`PageMismatch` 183 otherwise). Further pages are makers' pages the client discovered from the book; naming all eight is always accepted and means matching can be stopped only by a budget, never by a missing page (file 01 14.3).

### 3.2 Arguments (wire bytes)

Offsets count the 8-byte Anchor discriminator (`sha256("global:place_order_v4")[0..8]` = `f3f8d58fb84f2949`). Little endian, no padding, as Borsh writes them. The offsets 59, 67, 91, 92, 100, 103, 111 are not aligned: the program decodes these bytes by explicit byte reads and never casts the data to an aligned `Pod` type.

| Offset | Size | Field | Values |
| --- | --- | --- | --- |
| 0 | 8 | discriminator | |
| 8 | 8 | `expires_at` i64 | the call's validity; `now <= expires_at <= now + 60` |
| 16 | 32 | `replacement` Pubkey | the key that replaces the signer: non-zero, not the owner, not already one of the four keys (the swap runs first, as `key_call`, `trading.rs:49`, `check_replacement`, `view.rs`); a zero value is `InvalidOrderKey` |
| 48 | 8 | `client_order_id` u64 | echoed in the result; no uniqueness rule |
| 56 | 1 | `market_id` u8 | 0 to 55 |
| 57 | 1 | `side` | 0 bid, 1 ask |
| 58 | 1 | `order_type` | 0 Limit, 1 PostOnly, 2 ImmediateOrCancel, 3 Market (code `orders.rs:39-44`; same codes as file 01 6.4 byte 86) |
| 59 | 8 | `price` u64 | quote atoms per lot; **non-zero for every order type**: for Limit and PostOnly the limit, for ImmediateOrCancel and Market the worst acceptable price (`orders.rs:906-925`); on tick; at most `MAX_PRICE` 2^35 (code `state.rs:80`) |
| 67 | 8 | `size` u64 | lots, at least 1 and at most `OI_CAP_CEILING` (the minimum lot count is P12 and P23) |
| 75 | 16 | `secret` | the receipt secret of the live order (code `orders.rs:54-64`) |
| 91 | 1 | `reduce_only` | 0 or 1 |
| 92 | 8 | `expiry` i64 | the order's own expiry; 0 means none (code `orders.rs:913`) |
| 100 | 1 | `entry_kind` | 0 an order now; 1 a stop entry (3.4.2) |
| 101 | 1 | `margin_mode` | 0 cross, 1 isolated (file 02 4.1) |
| 102 | 1 | `order_flags` | bit 0 shared-budget order; bits 1 to 7 reserved, zero |
| 103 | 8 | `stop_price` u64 | trigger of a stop entry; 0 when `entry_kind` is 0 |
| 111 | 8 | `isolated_fund` u64 | atoms moved from cross collateral into the slot's bucket before matching; 0 when none; non-zero only with `margin_mode` 1 |
| 119 | 1 | `exits_len` u8 | 0 to 8 |
| 120 | 48 * `exits_len` | `ExitSpec[]` | file 01 12.2 |

Fixed part 120 bytes; with eight exits 120 + 384 = **504** (derived). A stop entry takes its trigger from `stop_price`, its limit or worst price from `price`, its type from `order_type`, and both its trigger expiry and `order_expiry` from `expiry` (file 01 6.4 offsets 16 and 40; open point 5).

Message size (legacy message, one signature): `1 + 64 + 3 + 1 + 32 * keys + 32 + 1 + 1 + 1 + (keys - 1) + shortvec(data) + data`, where the shortvec is 1 byte below 128 and 2 bytes above. Keys 29 (with a budget, so no exits): data 120, **1,181 bytes**. Keys 28 (no budget): data 120, **1,148 bytes**; data 504 (eight exits), **1,533 bytes**; data 264 (three exits), **1,293 bytes**; data 168 (one exit), 1,196 bytes (derived). A shared-budget order carries no exits (R5), so a budget and exits never meet in one call. Any call with two or more exits exceeds the 1,232-byte base-chain packet and relies on the rollup accepting larger messages (measured, local; open point 3). A position holder that cannot send such a call still attaches a take profit and a stop loss with `set_trigger_v4` (file 01 12.3: 442 bytes of data, a message of 909 bytes at 11 keys, derived).

As built (`instructions/v4_trading.rs`, `instructions/v4_attached_exits.rs`; file 01 12.3a): the data is the discriminator, `expires_at`, `replacement`, `client_order_id`, `market_id` (57 bytes), the live `OrderInput` (43), then the exits as an Anchor vector, a `u32` length and 48 bytes a spec (file 01 12.2), in place of `exits_len` u8 and the fields this layout does not have yet: `104 + 48 n` bytes, 0 to 8 specs (more is `ExitLimit`, a transaction error). An order with exits names the market's heap (w) as its last account, after the risk pages and the home pages; one with none names no heap. With `r` risk pages, one signer and the order key paying, the message is `902 + 33 r + 48 n` bytes (derived), so a base-chain packet of 1,232 bytes holds `n <= floor((330 - 33 r) / 48)` specs beside the order, and `floor((290 - 33 r) / 48)` beside a compute budget instruction (40 bytes): two at seven risk pages (1,229 bytes), three at five, four at three and six at one, one fewer with the budget. The rollup takes a transaction of up to 65,535 bytes, so all eight ride with the order there (about 1,517 bytes at seven pages, open point 3). The SDK's `orderWithExits` (`sdk/src/v4/exits.ts`) returns the transactions to send: the order with the longest list that fits, the first stop loss and the first take profit first so the pair travels with the order, then the rest in `set_trigger_v4` calls (`859 + 33 r + 48 m` bytes), each sized to the order's size and built from the order's result, so none is sent for an order that rested or filled in part (file 01 12.3a). A reduce-only order with exits is `InvalidOrderFlags` (P6); an order with exits against the held position, one that would close or reduce it, is refused as a `place` result with code `ExitOnClosingOrder` 209 and changes nothing.

### 3.3 Gates

`core4` always. `new_claims` when the order may claim (3.4.1). `attached_exits` when `exits_len > 0`. `stop_entries` when `entry_kind` is 1 (as built there is no stop entry and no such bit: bit 3 is `new_funding`, file 06 3.2). `isolated_margin` when the order claims an isolated slot or opens a position in a slot that is not already isolated (P20); an order into a slot that already holds isolated state is never gated by bit 4, so a reduction of an isolated position is never blocked by clearing it. `shared_budget` when `order_flags` bit 0. A clear bit refuses `FeatureGateClosed` 194 and changes nothing. A clear bit never blocks a reduce-only order, a cancel, a trigger fire, a reap, a withdrawal or a liquidation (file 06 3.2).

Opening sequence for the live market (3.10): `core4` is opened first with `new_claims` closed; seats that already hold a slot in a market can then place and rest there, and no seat can claim a new slot until bit 1 is set.

### 3.4 Order of checks (the contract)

Every check before P25 depends on no book contents and changes nothing when it fails. A failure is an error (the whole transaction fails and every write of the call, the key swap included, is reverted) unless it says "status". The order below is the order of the code.

| # | Check | Error |
| --- | --- | --- |
| P0 | decode: the account list loads (count, owners, sizes, seeds); the data decodes completely: discriminator, every fixed field present, `exits_len * 48` bytes follow and nothing more | the framework's instruction-data error; account errors of the loader |
| P1 | `expires_at` window: `now <= expires_at` and `expires_at - now <= 60`, before the key swap (code `trading.rs:30-39`) | live `Expired`, `ExpiryTooFar` |
| P2 | layout is NWX4 (NWX3: 175; NWM4: 218); for an order that is not `reduce_only`, exchange not paused and `core4` set. A reduce-only order reads neither: clearing a gate never blocks a reduce (file 02 M18) | `LayoutNotActive` 175; `MigrationActive` 218; `ExchangePaused` 30; 194 |
| P3 | view schema 1; signer is one of the four order keys; replacement valid and swapped in; the view holds a seat the ledger confirms (`seated_index`) | `ViewUpgradeRequired` 225; live `NotOrderKey`, `InvalidOrderKey` and `NotSeated` (`view.rs`) |
| P4 | `market_id` below 56, set in `Root4.created_mask`; every account of the call is the market's own (`market`, `ext`, `book`, `tape`, `heap`, risk pages, home pages, sidecar); the sidecar row's incarnation matches the seat | `MarketIdOutOfRange` 271; `MarketMismatch` 4; `PageMismatch` 183; `SidecarMismatch` 222 |
| P5 | field ranges: `side`, `order_type`, `entry_kind`, `margin_mode`, `reduce_only` in range; `order_flags & 0xFE == 0`; `exits_len` at most 8 | `InvalidOrderFlags` 33; `ExitLimit` 204 for `exits_len > 8` |
| P6 | flag combinations (3.5): reduce-only with PostOnly or with exits or with shared; `isolated_fund` non-zero with `margin_mode` 0; shared with anything but cross PostOnly | 33, 203, 189, 190, 199, 201 |
| P7 | feature gates of 3.3 | 194 |
| P8 | market not paused; a reduce-only market refuses every order that is not `reduce_only`, and its reduce-only orders fill only fills that shrink their makers (R1) | `MarketPaused` 31; `MarketReduceOnly` 32 |
| P9 | effective session (file 05 7.6): an order that is not `reduce_only` is refused in a closed market and in a reopening market | `SessionClosed` 192; `SessionReopening` 193 |
| P10 | funding: an order that is not `reduce_only` is refused when `now >= MarketExt.funding_due + FUNDING_GRACE` (900 s) | `FundingStale` 276 |
| P11 | marks (3.5, R8): this market's mark is non-zero and not dislocated for every order including a reduce-only one; an order that is not `reduce_only` also needs this market's mark fresh, the quote guard passing, and a usable mark on every market where the seat holds a position or an order; a reduce-only order skips freshness only and needs the seat valued | `PriceUnavailable` 39; `OracleDislocated` 77; `StalePrice` 38; `QuoteGuardTripped` 81 |
| P12 | `size >= 1`; `size <= OI_CAP_CEILING`; for an order that is not `reduce_only`, `size >= min_size` (a reduce-only order is held to `min_size` at P23, after the clip) | `SizeTooSmall` 34; `PositionCapExceeded` 48 |
| P13 | price non-zero, on tick, at most `MAX_PRICE` (every order type, a Market order's bound and a stop entry's `price` and `stop_price` included) | `PriceOffTick` 35 |
| P14 | the order's `expiry` is zero or not before `now` | `OrderExpired` 46 |
| P15 | price band against the mark (crossing band, outer band 50 percent, as `orders.rs:906-925`) | `PriceOutsideBand` 37 |
| P16 | minimum notional (R2): `price * size`, not applied to a reduce-only order (as built: R2's note) | `NotionalTooSmall` 36; `BelowMinResting` 197 (not built) |
| P17 | access: a blocked seat is refused unless the order is reduce-only; if the market's takers list is on and the seat's `taker_mask` bit is clear, an order that is neither PostOnly nor reduce-only is refused (3.10) | `SeatBlocked` 90; `TakerNotListed` 92 |
| P18 | open orders of the seat in this market plus one (when the order may rest) at most `min(Root4.max_resting, MarketParams.max_open_orders)` (the first is 32 and immutable, the second a market setting, at most 32) | `RestingLimit` 198 when `Root4.max_resting` is reached; `TooManyOpenOrders` 40 when `max_open_orders` is |
| P19 | stop entry validity (3.4.2) or exit validity (file 01 12.2 and the exit rules: count, share sums, sides, 80 percent band, tick, usable mark) | `StopEntryInvalid` 189; `ExitInvalid` 203; `ExitLimit` 204 |
| P20 | margin mode (file 02 4): the mode is named only by the order that claims the slot, isolated only on an inline slot, no debt outstanding in the bucket | `MarginModeLocked` 190; `IsolatedNeedsInlineSlot` 229; `IsolatedDebtOutstanding` 230; `IsolatedBucketShort` 191 |
| P21 | shared-budget rules (R5) | `SharedBudgetNotEnabled` 199; `SharedBudgetExceeded` 200; `SharedBudgetIsolated` 201 (as built `place_shared_order_v4`: 263 `SharedOrderInvalid`, 241 `SharedBudgetIsolated`, file 02 6.1) |
| P22 | capacity: if the order may claim, the home page, the heap and the position's list can take the claims (3.4.1) | `PoolFull` 83; `PoolReserveOnly` 84; `HeapFull` 188; `ExitLimit` 204; 194 |
| P23 | reduce-only: the seat holds a position of the opposite sign (a bid needs a short, an ask a long); the size is clipped to the position; after the clip, `size >= min_size` unless the clipped size is the whole position; if filled in full the order could raise the worst-case size, initial margin must hold (live `accept_reduce_only`, `orders.rs:733-765`) | `ReduceOnlyWouldIncrease` 43; `SizeTooSmall` 34; `InsufficientMargin` 24 |
| P24 | the admission estimate for an order that is not reduce-only and not shared: the order counted resting in full, valued at the mark, plus its fee at the order's own price, against the seat's equity (cross, live `accept_perp`, `orders.rs:772-802`) or the bucket after `isolated_fund` (isolated); then the position cap on the order's side; the fund transfer from cross passes one `debit_check`. It is an estimate for admission only: every fill is checked again on its own numbers (3.6 step 6), so a fee that rounds differently per fill or a fill price below the order's own never needs a margin that P24 did not see | `PositionCapExceeded` 48; `InsufficientMargin` 24; `DebitCheckFailed` 227 |
| P25 | PostOnly (and shared) order that would cross the best opposite price | status 6 `RefusedPostOnlyWouldMatch`, no error (3.8) |

For `entry_kind` 1 the order stops after P22 and stores the entry (3.4.2); P23 to P25 and matching do not run. For `entry_kind` 0, matching (3.6) follows P25, then apply (3.8), then the result (section 9).

**3.4.1 What "may claim" means and what a claim costs.** An order may claim when it is not `reduce_only` and either (a) the seat holds no position slot in this market (an inline slot if one of the four is free, otherwise a pool position), or (b) `exits_len > 0`, or (c) `entry_kind` is 1. An order that may claim needs gate bit 1. A seat that already holds a slot in the market and attaches nothing claims nothing and is never gated by `new_claims`.

The cost, checked at P22 on the numbers before matching and after the owner's stale members of the market have been reaped in memory (file 01 11.2):

- **Pool slots needed** = `P + E`. `P` is 2 for a new inline position, 3 for a new pool position, 0 when the seat already holds the position (A1). `E = max(0, m_after - 2) - max(0, m_before - 2)`, where `m_before` is the member count of the position's list (exits and the stop entry) and `m_after` is `m_before` plus the call's new members (the order's exits, or the stop entry plus its children). A member is counted once, a stop entry's children are counted under the entry. The first two members of a position cost nothing further, whichever call adds them.
- The page must have `free - reserve >= needed`: else `PoolFull` 83 or, when the free count is at or below the reserve, `PoolReserveOnly` 84.
- **Heap headroom**: `records` after the call (A2: nothing for a new position's places, plus the same `E`) is at most the heap `cap`, else `HeapFull` 188. The heap header is read here and written at apply.
- `exit_count` after the call is at most `exit_limit + 1` and the exits at most `exit_limit`, else `ExitLimit` 204.

An order that exits at once without resting claims records only for what it earns (file 01 exit rule 8), never more than reserved here.

**3.4.2 A stop entry (`entry_kind` 1) is a storage-only branch.** As built it is not built: `place_order_v4` reads no `entry_kind` and no `stop_price`, and the gate bit this section names does not exist (bit 3 is `new_funding`, file 06 3.2). The rest of 3.4.2 is the design, kept for when it is built. It never matches and never rests on the book. After P22 the call stores a conditional record of subtype 2 (file 01 6.4) with a zero order sequence and returns status 11 `StopStored`. Its validity (all `StopEntryInvalid` 189 unless stated): `order_type` 0 (stop limit) or 3 (stop market) only (PostOnly and IOC are 33 at P5); `reduce_only` 0 (a reduce-only stop entry is cut at launch, 0.3 item 4; the exits of a position cover that need); `margin_mode` 0, `isolated_fund` 0, `order_flags` 0 (33 or 190 at P6); `stop_price` non-zero, on tick, at most `MAX_PRICE` (P13), on the correct side of the usable mark (a buy stop above it, a sell stop below it, never already crossed) and within 80 percent of the mark; `price` non-zero and on tick; `size` at least `min_size`, at most `u32::MAX` and `OI_CAP_CEILING`; `price * size` at least the effective minimum (R2); `expiry` zero or in the future; at most one stop entry per position; at most 8 children, each valid as an exit of an order whose lots are `size`. The call needs a usable mark (P11), the gate `stop_entries` and, for a claim, `new_claims`. The entry takes one member slot of the position's list (3.4.1).

When the entry fires, `fire_triggers_v4` (file 01 12.4) calls `place_core` with `converted = true` (3.9): P1 to P7, P19 and P22 are skipped (the entry holds its claim since placement, so a conversion never claims again); P8 to P18 are re-evaluated against the current market, session, funding, mark and access of the seat; P24 and matching follow as for an order now. A refusal at any of them releases the entry and its dormant children and ends the fire (file 01 6.6 rule 8). The entry's children are remapped to the new order's sequence before its first fill.

### 3.5 Rules referenced by the table

**R1 Reduce-only.** A reduce-only order never grows the absolute position, never flips it and never needs fresh margin for its own sake. It never rests (as live, `orders.rs:1125`): it matches and the remainder is cancelled (status 3). It is not a PostOnly order and carries no exits and no shared flag (33, 187). At placement its size is clipped to the position (P23). At every loop iteration the allowed size is `min(remaining, |position|)`, and the loop ends when it is 0. **It is not exempt from the fill checks:** every fill of a reduce-only taker runs the whole fill check of 3.6 step 6 for the taker (equity never negative, initial margin holds or the account is not riskier), and the counterparty's check is unchanged. A reduce-only order whose fee would take the seat's equity below zero ends with status 7 and no fill; the fee is never a debt that no liquidation records. **Under a stop** (the exchange paused or `core4` clear, the only time a reduce-only order runs while others are refused, P2), and on a market whose status is reduce-only (P8), a fill may only **shrink** its **maker** on the market. Each fill is capped at the size that brings that maker to flat, never through it (a maker short 4 with a bid of 10 buys 4, and the other 6 of its bid stay resting). A resting order whose maker the fill would grow at all (a flat maker, or one on the order's own side) is **skipped**, not a wall: it stays on the book untouched (not released, not shrunk, its sequence and place in time kept, not counted as a failure), and matching goes on to the next resting order at the same or a worse price within the order's limit. **A skip is a twelfth of a step.** A fill or a removal counts toward the step limit (`max_steps`, at most `MAX_FILLS` = 32, RULES 4) as outside a stop, and reaching it is status 4; a skip writes nothing (no seat, no journal entry) and spends the order's **walk budget**, `MAX_SKIPS` = 96 skips per call, and on `place_order_v4` also one twelfth of a step (`SKIPS_PER_STEP` = 12, engine `place_order_within`): the walk and the fills of one call share the compute they spend, so 24 skips leave a call of 3 steps one fill, and a 25th ends it with status 4 and nothing changed (`a_walk_that_shares_the_step_limit_leaves_the_fill_behind_it_the_steps_it_has_left`, `a_walk_that_shares_the_step_limit_stops_at_it_with_nothing_filled_and_nothing_changed`, `crates/engine/tests/stopped_exchange.rs`). The current layout's `place_order` keeps skips free of its step limit. An order a fire places shares one budget for its fills, removals and skips, removes up to ten of the orders it passes only once it fills behind them in the same attempt, never one resting under a shared budget, so an attempt that fills nothing removes nothing (file 01 12.4). The order that would skip once more ends there, its remainder cancelled, with status 9 `WalkLimit`, kept apart from status 4. Were skips steps, orders left resting at flat makers (by the stop's own capped fills, or by one flat seat with many minimum-size bids) would fill the step limit and wall every exit and the keeper's unwinds behind them for as long as the stop lasts. The budget is sized by measured compute (`tests/v4/pool.ts`, the walk measured after the keeper's range): one skip of a maker at twelve positions, eight of them pooled, costs about 4,720 compute units (4,725 over 16 skips, 4,720 over 96); a reduce-only sale at twelve positions that fills one bid costs 240,735 with no skip, 316,341 behind 16 and 693,902 behind the whole budget of 96, and one that meets a 97th ends with status 9 at 628,299. The whole budget is therefore about 450,000 units, a third of the 1,400,000 a transaction may use, and the order's record of the orders it passed holds 32 steps and 96 skips, so 96 is the most it can be without a wider record. On `place_order_v4` the 96 skips are 8 steps of a reduce-only order's 14 (3.6), so a reduce-only order that walks the whole budget fills at most 6 makers behind it: 757,256 for the walk and its first fill, about 83,000 for each other fill (a reduce-only fill at twelve positions: the walk of 96 and a fill, 757,256, less the walk that meets a 97th, 679,749, plus a skip), about 1,172,000 in all. What is left when matching ends is cancelled with status 3. The self-trade, band, access and expiry rules run before this one, as outside a stop. A stop is a book-dependent outcome, never an error. As built: `Trading::Stopped` of `place_order_under` (`crates/engine/src/orders.rs`), set by `place_order_v4` when `exchange.paused` or `core4` is clear, and by `Trading::on_market` for a market whose status is reduce-only; outside these matching is unchanged, and the current layout's `place_order` never stops. The size rule (P23) is: a clipped size below `min_size` is allowed only when it closes the whole position (the rule of file 01 12.2 for an exit); a part-close below `min_size` is `SizeTooSmall`.

**R2 Minimum notional.** For an order that is not `reduce_only`, `price * size` (a Market or IOC order uses its worst price) must be at least the effective minimum. A PostOnly or shared order below it is `BelowMinResting` 197 (it can only rest); any other order is `NotionalTooSmall` 36. The same minimum applies to what would rest: the unfilled remainder of an order that falls below it is not rested but cancelled (status 3, not an error), and an ordinary maker order whose remainder falls below the minimum in force after a partial fill is removed at that fill ("maker dust", reason 11). An order placed above a minimum and left resting below a later-raised one stays until it is filled or cancelled; it is removed as dust at its next partial fill (file 06 7.5). The minimum applies to what is placed and rested at that moment; it is not a promise about orders placed earlier.

As built (`MinimumNotional::ClosingExempt`, `crates/engine/src/orders.rs`), before Root4 holds a minimum: the effective minimum is the market's `min_notional` alone, and an order below it is `NotionalTooSmall` 36 whatever its type (no `BelowMinResting`). A Market order is valued at the market's mark, not at its worst price; any other order at its own price. A reduce-only order is held to the minimum too, unless it covers the seat's whole position from the closing side, which passes at any notional, so a position smaller than the minimum can always be closed. No remainder or maker-dust rule exists yet.

**R3 Tick and lot.** `price % tick == 0` for any non-zero price. Size is an integer number of lots by construction; the lot itself is the market's `base_lot` (file 05 3.3).

**R4 Isolated versus cross.** `margin_mode` 1 is read only when the order claims the slot, or when the slot already carries mode 1. The first isolated order into an empty bucket needs `isolated_fund > 0` (else 191); the fund moves from cross collateral into the bucket before matching and the cross portfolio must pass `debit_check` after the move. Fees and fills in an isolated slot settle against the bucket. An order whose `margin_mode` disagrees with a slot that holds a position, an order or a record is `MarginModeLocked` 190. A seat whose four inline slots are all used cannot go isolated in a fifth market (229). `isolated_fund > 0` with `margin_mode` 0 is `InvalidOrderFlags` 33. **Idle cash comes back:** when a call, a cancel or a removal leaves an isolated slot with no position, no order and no record and the bucket cash positive, the cash returns to cross collateral and the slot's mode clears (file 02 4.4). A call that places nothing and fills nothing (IOC with no cross, a refused PostOnly) therefore never leaves the funded cash stranded.

**R5 Shared-budget order.** `order_flags` bit 0 needs: a **house seat** (sidecar flags bit 0; at launch no other seat may rest a shared order, else 199), PostOnly, `reduce_only` 0, `entry_kind` 0, `margin_mode` 0 (else 201), `isolated_fund` 0, `exits_len` 0 (else 33), gate bit 5, the seat's sidecar flags bit 2 set (else 199), the `maker_budget` account named and equal to the seat's budget account **and bound to this seat and its current incarnation** (file 02 6.2; a budget left from an earlier occupant of the seat index is 199), `price * size <= show_cap` and `shared_count < max_orders <= 56` (else 200). It locks no margin, is not run through P24 (the ordinary reservation would count it in full against equity; its protection is the strict initial margin check at every fill) and rests with `flags` bit 2. The seat's open orders in the market still count toward the P18 limit. As built a shared order is `place_shared_order_v4`, gate bit 7, with the checks of file 02 6.1 as built; `place_order_v4` has no `order_flags`. As built any seat the admin gave a budget may rest one, not only a house seat; the admin may give a budget to any open seat except a vault seat (`VaultSeat`), and the codes are 263 `SharedOrderInvalid`, 241 `SharedBudgetIsolated` (a market the seat holds in isolated margin), `InsufficientMargin` and `StalePrice` (file 02 6.1), not 199 to 201.

**R6 Self-trade.** If a resting order belongs to the taker's seat, the engine removes that resting order (3.7, reason 4) and continues with the next maker; no fill, no fee, the iteration counts as one step (code `orders.rs:1059-1062`).

**R7 Exposure freeze.** An exchange or market state that stops exposure growth is one of: market status reduce-only, funding stale (`now >= funding_due + 900`), session closed or reopening (file 05 7.6). While it holds, **no fill may increase the absolute base of either counterparty or flip the sign of either**, whichever side is the incoming order: the incoming order is held to it at P8 to P10 for the taker's own growth, and every fill is held to it for both copies (3.6 step 6). A maker copy that would break it is a maker failure (the order is removed, reason 10); a taker copy that would break it is a taker failure (status 7).

**R8 Marks.** A mark of zero is `PriceUnavailable` for any order, as live (`orders.rs:918`). A dislocated market is refused for any order, a reduce-only one included (`orders.rs:896`). The quote guard is read from the exchange (`env.quote_ok`), refuses non-reduce-only orders and makes every growing fill fail at 3.6 step 6 (`orders.rs:510`); it does not refuse a reducing fill. A reduce-only order skips the freshness test of this market's mark (`orders.rs:926`) but needs the seat valued: if the seat holds something on a dislocated market it is refused (`require_valued`, `orders.rs:740`). For an order that is not reduce-only, every market where the seat holds a position needs a usable mark (`require_fresh_positions`, `orders.rs:715`): a stale unrelated position never silently finances a new order. Other-market values in the fill checks come from the risk row reader (file 05 7.5, `valuation_mark`); a market with no usable valuation makes the seat not valuable and the fill check fails closed for the side that owns it (a maker failure for a maker, a taker failure for the taker).

### 3.6 Matching loop

The loop is the live loop (`plan_place`, `orders.rs:938-1226`, with its per-fill preflight `try_fill`, `orders.rs:586-658`) with the changes below. An iteration that fills or removes is one step against `Exchange.max_steps` (at most 32), so a book full of dead orders costs at most 32 removals per call and the next call goes on. Under a stop, an iteration that skips its maker (R1) spends the order's walk budget, at most `MAX_SKIPS` = 96 skips per call, and the order that would skip once more ends with status 9 `WalkLimit` (code `plan_place`, `crates/engine/src/orders.rs`); on `place_order_v4` twelve skips also cost one step.

**The combined bound (as built).** The steps of one `place_order_v4` are `min(Exchange.max_steps, 16 - given up)` (`Exchange::place_steps`), where the order gives up 1 step on a market with an extension (its funding clock settles and its house seat is counted before and after the match: estimated at most 45,000 units, not yet measured), 2 for attached exits (eight exits that fill at once took 220,208 against 92,545 for the plain order, 127,663 more) and 2 for a reduce-only order (it reads its taker again at every fill: one fill under a stop took 258,777 against 195,495, and a reduce-only fill at twelve positions about 83,000 against 78,113). A reduce-only order carries no exits, so the costliest calls are, with a fill of a maker at twelve positions at about 78,113 units (the 16-fill call less the one-fill call, over 15: (1,367,183 - 195,495) / 15) and a skip-step of 12 skips at about 62,300 (5,193 a skip: the walk of 96 less the walk of none, over 96), every step a fill:

| Order | Steps | Compute (stated) |
| --- | --- | --- |
| plain | 16 | 1,367,183 (measured) |
| on a market with an extension | 15 | 195,495 + 45,000 + 14 x 78,113 = 1,334,077 |
| with exits | 14 | 195,495 + 127,663 + 13 x 78,113 = 1,338,627 |
| with exits on a market with an extension | 13 | 195,495 + 127,663 + 45,000 + 12 x 78,113 = 1,305,514 |
| reduce-only | 14 | 258,777 + 13 x 83,000 = 1,337,777 |
| reduce-only on a market with an extension | 13 | 258,777 + 45,000 + 12 x 83,000 = 1,299,777 |

A skip-step costs less than a fill, so a walk only lowers these. Each is under 1,400,000; the pool story measures the costliest, an order with eight exits on a market with an extension and its house seat, and a reduce-only order that walks 96 and then fills (`tests/v4/pool.ts`).

Before the loop: the order takes `order_seq = book.next_order_seq`; `next_order_seq` rises by one **whether or not the order rests, fills or ends at once** (code `orders.rs:1123,1223`), so every call that reaches matching owns a unique sequence, which is never 0 (2). Exits attach to that sequence.

For the best opposite order `m` whose price the order accepts (`crosses(side, price, m.price)` with the order's own non-zero price as the limit on its side, and the maker inside the crossing band at the current mark; a Market or IOC order's price is its worst acceptable price and is applied on every iteration, so a buyer bounded at 60,010 never takes 60,020 whether or not the band admits it):

1. If a reduce-only order has no position left, stop. If `steps >= max_steps`: stop, remainder cancelled, status 4 `StepLimit`.
2. **Budgets** (file 01 14.3) are reserved for the taker first (its own exits' heap operations, its list walk, its first-touch valuation visits) and then checked for this maker before any write of the iteration: distinct pages (at most `max_tx_pages` 8), heap operations (at most `MAX_HEAP_OPS`, counting the arms this fill can cause), list visits (at most 512), valuation visits (a seat's first touch is charged its actual count, the positions it holds outside this market, at most 55; the total at most `max_visits`), journal entries (at most 36). A list is walked once per position per call, not once per parent: the walks of one position are charged `exit_count` once and merged (3.7). A maker that would exceed a budget, or whose home page was not named, stops matching **before** the maker: the remainder is cancelled, the taker keeps its committed fills, status 8 `BudgetStopped`, `wanted_page` set (0 when the cause is a budget), and the transaction succeeds. **Floors, so a call always makes progress:** with `max_heap_ops >= 16` and `max_visits >= 128` the taker's worst reservation (8 heap operations, one 64-member walk) and the first maker's worst (8 heap operations, one 64-member walk) always fit; file 06 refuses a `set_root_v4` below those floors. A budget therefore never stops a call before its first maker.
3. Removals without a fill (each is one step, no error, the maker is not charged for it): the maker is the taker's own seat (R6, reason 4); the maker is expired (3); the maker's price breaches the crossing band at the current mark (8); **the maker's seat may no longer make** (it is blocked; its ordinary resting order is removed, reason 14, as live `orders.rs:1058`); a shared maker whose `shared_clip` is zero (7).
4. The candidate size is `c = min(remaining, maker.remaining)`, and for a reduce-only taker `min(c, |position|)`. Under a stop (R1) it is also at most what brings the maker to flat; a maker with no such room is skipped here, before the step is counted (no step, one skip of the walk budget, status 9 when the budget is spent).
5. Shared maker: the fill size is `s = shared_clip(maker seat, c)` (file 02 6.3), bounded above by `c` and solved against strict initial margin on the exact copy; `s = 0` removes the order (reason 7). A positive `s` is the fill, and **after every positive fill of a shared order the rest of that order is removed** (reason 12), also when the taker exhausted itself. File 02 5.1 fixes the same.
6. Per-fill order, each step on copies, committed only if the whole fill is accepted (the live `try_fill`; file 02 5.1; file 01 14.1): the taker's fee at the maker's price, rounded up per fill (`orders.rs:291`) and split; maker copy (`settle_perp_maker`); the maker's fill check; taker copy (`settle_perp_taker`) with the `QUOTE_LIMIT` check; the taker's fill check; open interest and the caps; the exposure freeze (R7) for both copies; then the fee credits (below); then commit. The fill checks are the live `passes_fill_check` (`orders.rs:498-538`) with separate sums over the whole portfolio, valuing every other market from the risk reader: equity never negative; a fill that grows the absolute base (or flips the sign, which counts as growth) needs the quote guard, `base_after <= position_cap` and the open interest cap, and then equity times 10,000 at least the initial margin sum for a taker or a shared maker, and at least the midpoint of the initial and maintenance sums, `2 * equity * 10,000 >= initial_sum + maintenance_sum`, for an ordinary maker; a fill that does not grow passes if the initial margin holds or the account is no riskier. **For a shared maker the strict rule applies to every fill, growing or not** (so a clip that leaves the maker unable to carry the rest is not rescued by the not-riskier exit). The position cap and the open interest cap bind makers that grow as much as takers (a rise from 100 to 101 against a cap of 100 fails). The sums are the portfolio's, including the seat's other markets and its resting ordinary orders counted in worst-case size; no single-notional shorthand replaces them. **Fee credits.** The fee seat and the insurance seat can themselves be a counterparty (the backstop trades as seat 1). Final balances are therefore computed by seat index: every change of the fill (maker, taker, fee seat, insurance seat) is merged per distinct seat, the credit capacity (`BALANCE_CAP`) is checked once on each final value, and each seat is written once. A seat that is both taker and insurance seat ends with its own debit and its own credit together.
7. The verdict. `MakerFails` (the maker's copy or check fails for any reason, arithmetic limits and R7 included): the maker's order is removed (3.7, reason 6, or 10 for R7), no error, no fee, no tape entry, no delta, no clock change, the taker is untouched, the loop goes on (one step). `TakerFails` (the taker's copy, check, open interest, quote limit, R7 for the taker or any credit capacity fails): matching stops, the remainder is cancelled, status 7 `FillCheck`, the maker is untouched, and the fills committed before stand. Neither is a transaction error.
8. Commit, per accepted fill and in this order: `house_delta(ext, now, d)` (file 05) for the sum `d` of the base changes of the seats of the fill that are house seats (sidecar flags bit 0), called after the verdict and before the first base write, so funding accrues at the old base; if both seats are house seats `d` is 0 and the call is skipped; then the seat copies are written (once per seat), open interest, the tape fill (`TAPE_FILLS` ring, `record_fills`, `trading.rs:282`), the staged records of file 01 14.1. A later fill reads the earlier fills of the same call, so a rejected fill two leaves exactly fill one.
9. **What happens to the maker after a committed fill (one finalizer).** Settlement (`settle_perp_maker`) subtracts the filled lots from `open_bid_lots` / `open_ask_lots` once and only for an ordinary order, and closes the order count (`close_order_slot`) when `size == maker.remaining`, as live. Nothing else subtracts lots or closes the count at that fill. Let `r = maker.remaining - size`.
   - `r = 0`: the order is gone from the book; the finalizer only calls the hook (reason 1) and, for a shared order, lowers `shared_count` once. It does **not** call `release_order`.
   - `r > 0` and the order is shared: `release_order` with the post-fill remainder (it subtracts nothing for a shared order and closes the count once), `shared_count` lowered once, the hook (reason 12).
   - `r > 0`, ordinary, and `price * r` below the effective minimum: `release_order` with `remaining = r` (subtracts `r` lots and closes the count once), the hook (reason 11).
   - `r > 0` otherwise: the order stays. Outside a stop this happens only when the taker is exhausted, so the cursor does not advance past it, as live (`PartialFill`). Under a stop it also happens when the fill was capped at the maker's flat (R1) while the taker goes on: the order is kept, less the fill, in its place on the book, and the cursor advances past it.
   Every order that leaves the book leaves through exactly one of these paths or the pre-fill removals of step 3 (3.7).

After the loop: a Limit or PostOnly order with a remainder that is neither stopped nor below the minimum rests (status 2 `Rested`; a PostOnly order that does not cross rests); IOC and Market remainders are cancelled (status 3); a book side at capacity evicts the first dead order, else the worst order if the new price is strictly better (code `orders.rs:1127-1142`), but only when the evicted seat's home page is among the pages named and the budgets allow it; otherwise the new order is not rested and the status is 5 `BookFull` (the fills stay). An order that does not rest and carries exits is a parent that leaves at once (3.7, reason 15), after its opening fills have bound its records (3.8).

A resting order whose owner can no longer afford it. Resting orders carry no live margin lock that a fill reads; every fill rechecks both seats with the current equity, the current `im_bps` and `mm_bps` of the risk row, the current mark and every other position (file 02). A maker that no longer passes is removed by the verdict of step 7 and the taker goes on to the next maker. Because every fill reads the current settings, a leverage change needs no pass over resting orders (answer to file 05 open point 7).

### 3.7 Removal reasons and the hook

There is one removal function for an order that leaves a book without being filled to nothing in that step, and one finalizer for a maker filled to nothing; between them each order that leaves the book calls `on_order_terminal(seat, order_seq, reason)` of file 01 exactly once. `release_order` (`book.rs:151`) removes an order's lots from the open-lot totals (ordinary orders only) and closes the open order count once; it is never called for an order whose settlement already closed the count. Reasons (u8): 1 filled in full, 2 cancelled by its owner, 3 expired, 4 self-trade, 5 evicted by a full book, 6 maker failed the fill check, 7 shared clip of zero, 8 band breach, 10 exposure freeze, 11 dust, 12 shared remainder after a positive fill, 14 owner may no longer make, 15 the parent did not rest, 16 removed by a liquidation or the backstop. Reasons 9 and 13 are retired. File 01 reads none of them (a removal sets `parent_done` and releases dormant unbound members whether or not fills happened; bound members stay), so the set is for the result and for tests.

The hook walks the owner's list for the market (at most 64 members) and only for an order whose `flags` bit 1 is set. It may release members, which changes the heap header count, so **every instruction that can remove an order with exits names the market's heap (w)**: placing, cancelling, `cancel_all_v4`, the vault calls, liquidation and the backstop (file 02), and the fire. A removal needs no sift: dormant members have `where = 0` and sit in no heap region, so only the header count is written. The hook walks are grouped **by position**: a call collects the order sequences removed or opened per `(seat, market)` and walks each position's list once, binding, arming and releasing for all of them in that pass, charged `exit_count` once to `MAX_LIST_VISITS`. `cancel_all_v4` defers the walk to the end of the call (the order sequences wait in a list of at most 32 `u64`, 256 bytes), so a market is walked once: at most 64 visits per market, derived.

### 3.8 Apply

After the last fill, in the order of file 01 14.2: claims (position slot with its two reserved slots, record slots), staged bodies and buckets, opening deltas (bind, arm), releases, heap inserts, counts. Capacity was checked at P22 and no step can fail for space. A maker never claims at a fill: a resting order claimed its position slot when it rested, and the slot of a seat is released only when the seat holds nothing in the market (`close_order_slot`). So there is no claim that a fill can refuse.

Rest, then record: the resting order gets the sequence reserved before the loop, its `flags` (ASK, ATTACHED, SHARED_BUDGET), `padding[0]` and `secret`; the sidecar `shared_count` rises for a shared order; the seat's open order count and open lots rise as R5 says. Records of exits are created for the lots the order rests or has already filled as opening lots (an order that neither rests nor opens creates none); a parent that does not rest is removed after its records are bound (reason 15).

**A status 6 (post-only would match) changes only what is listed.** The key swap of P3 stands (the call succeeds, so the signer's key is consumed and the replacement is live; the replacement must be non-zero for every order-key call that succeeds, whatever its status), the result is written (kind 1, status 6, `cancelled` = size), the sequence is not consumed, and everything else is discarded: staged claims, the staged fund transfer into an isolated bucket, the staged records. No position, bucket, count or book byte changes.

**What happens when a pool claim would be refused.** At P22, before any state changes: the call fails (83, 84, 188 or 194) and nothing is written, no fill happened. After matching it cannot happen: capacity was reserved, makers claim nothing, and the single writer cannot lose the space in between. A claim for exits of a call that stopped early (status 8, 4, 7) is made only for the entitlement earned (file 01 exit rule 8), which is never more than the capacity reserved. The one case that looks like a refusal mid-match is the budget stop of step 2, which is a status and not an error.

### 3.9 The core entry by seat index

`place_core(ctx, seat_index, input)` is the function that P5 to P25, 3.6 and 3.8 run in. The order-key instruction authenticates (P0 to P4) and calls it with the view's seat. Two other callers use it:

- `backstop_reduce_v4` (file 02 10.5) authenticates `exchange.admin`, calls it with seat 1, a reduce-only ImmediateOrCancel (or Market) order, no view, no key swap, and returns the 64-byte result as return data. **Seat 1 never rests an order**: `place_core` refuses any order from seat 1 whose type is Limit or PostOnly (`InvalidOrderFlags` 33), so seat 1 is never a maker and has no ordinary cancel key. Seat 1 trades with ordinary fees; when it is the taker its own fee debit and its insurance share credit are merged per seat index (3.6 step 6) and end at the correct single balance (V15). The backstop therefore offers only a reduce-only ImmediateOrCancel or Market order (file 02 10.5).
- `fire_triggers_v4` (file 01 12.4) calls it with `converted = true` for a stop entry (3.4.2) and with a reduce-only Market order for an exit.

Gates and checks are the same: `new_claims`, the funding and session refusals do not apply to a reduce-only order (P8 to P11), and P17 passes a reduce-only order. A reduce-only order is never refused for the taker list or a clear `isolated_margin` bit.

### 3.10 Access after activation, and what protects the pilot

The maker list is gone: `MarketParams.access` bit 0 is not read and **anyone can rest orders once the core gate opens** (file 06 7.5). The taker list stays: when `access` bit 1 is set on a market, a seat whose sidecar `taker_mask` bit for the market is clear is refused (`TakerNotListed` 92) for every order but PostOnly and reduce-only. The mask is a `u64` at sidecar row offset 104 (56 markets), read at P17; the seat bytes 112 and 120 of NWX3 are not read (file 01).

As built, before the sidecar exists, both switches are read as live (`check_access`, `crates/engine/src/orders.rs`), from the market's `access` and the seat's own maker and taker masks. With `access` bit 0 clear, which is how every market is created and how the launch market runs, any seat may rest orders. With it set, a resting order from an unlisted seat is `MakerNotListed` 91 and an unlisted maker's resting order is dropped when a taker reaches it, as live. `set_market_access_v4` sets both bits (10.6).

The live invite-only market stays invite-only until the gate opens: until `activate_layout_v4` the only order calls are the live ones, which enforce the invite list; after it, every `_v4` order call is refused `FeatureGateClosed` until `set_features_v4` sets `core4`. From then on there is no allowlist. What protects the launch market instead:

1. **The custody cap** (file 02 7): every inflow is metered against `cap`, set at the pilot value, so the money that can sit in any set of seats is bounded.
2. **Capital for every resting order.** An ordinary resting order is counted resting in full against its owner's equity (P24) and every fill is checked again, so an order costs real margin; the unmargined shared-budget order is house-only (R5).
3. **Per-seat limits:** 32 open orders per seat per market (P18), `position_cap` and `OI_CAP_CEILING` on every growing fill, the 1 USDC minimum order (R2), at most 8 exits and one stop entry per position, and the seat-opening limit (`max_seats_per_day`) with its refundable minimum deposit.
4. **Book room:** a full side removes dead orders first and only otherwise the worst order, for a strictly better price (3.6), so resting spam cannot pin a side shut while it is out of the money for its owner or dead.
5. **Heap room for protection (A2).** Every position holds two exit records from its claim, so a market's heap `cap` bounds the number of positions at `cap / 2`: 587 entries at launch (two growth calls over the 195 of creation, file 01 12.8) is **293 positions per market**. A seat that would open the 294th is refused `HeapFull` 188 at P22, with nothing written. The operator grows the heap (`grow_heap_v4`, up to 8,192 entries, 4,096 positions) before the custody cap is raised past what 293 positions can hold. A smaller promise would be a dormant exit that cannot arm; this one is kept at the door. As built, a position claims no heap entry (its two places are slots of its seat's home page, file 01 6.6) and no open is refused for heap room: the heap's size is the guarantee instead, since `attached_exits` cannot be turned on until every perp market's heap holds two entries per ledger seat (4,096 at 2,048 seats, 16,384 at 8,192, up to 68,991 entries for the largest ledger), and no exit is set on a market whose heap holds fewer (`HeapShort` 207, file 01 7.4).
6. **Staged opening:** `core4` first with `new_claims` closed (3.3), then bit 1.
7. **Operator controls that stay:** `set_seat_access_v4` block and taker list, `set_market_access_v4`, the per-market restriction (`restrict_market_v4`), and the gate bits. As built, all of them, with a taker list of ids 0 to 7 (10.5).

### 3.11 Isolated and shared, summary

| Case | Slot | Margin at placement | Margin at fill |
| --- | --- | --- | --- |
| cross, ordinary | any | order counted resting in full plus fee against cross equity (estimate) | both seats, file 02 |
| isolated | inline only | bucket after `isolated_fund` covers initial margin plus fee | bucket and slot, file 02 |
| shared-budget | cross, inline or overflow, house seat | none (post-only, `show_cap`, `max_orders`) | strict initial margin on every fill, size clipped by `shared_clip` |
| reduce-only | any | the live worst-case test (P23); never rests | the full fill check; equity never negative; non-growing |

---

## 4. `cancel_order_v4`

Signer: order key. Accounts: order_key (s, w), view (w), exchange, root4, ledger (w), sidecar (w), market (r), book (w), heap (w), home page of the seat (w). `W` = order_key, view, ledger, sidecar, book, heap, page = **7**, accounts 10, **keys 11** (derived).

Arguments: `expires_at i64`, `replacement Pubkey`, `client_order_id u64`, `market_id u8`, `order_seq u64`: 8 + 8 + 32 + 8 + 1 + 8 = **65 bytes** (derived), discriminator `93021250c8db82a7`.

**A cancel is always allowed after activation.** It is a dedicated path, not P1 to P25:

- C1 `expires_at` window (P1). C2 layout: NWX4 (NWX3: 175; NWM4: 218, the one freeze of the migration); nothing else about the exchange. **No gate bit, no exchange pause, no market status, no session, no funding, no price, no schema check beyond the prefix:** a clear `core4`, a paused exchange, a closed or reduce-only market, a stale funding clock or an absent extension, tape, risk page or `price_feed` never refuses a cancel. The call lists none of them.
- C3 the view loader accepts schema 0 and schema 1 and reads and writes only the bytes below offset 1,216 (owner, order keys, seat, owner nonce, results written, results ring), which both schemas share, so a trader whose view has not been upgraded can cancel (file 06 U5). The signer is one of the four keys; the replacement is swapped in (non-zero, valid); the ledger confirms the seat (`seated_index`).
- C4 `market_id` created, the market, book, heap and page are the market's own; the sidecar row's incarnation matches.

Work: find the order by sequence among the seat's orders (a scan of at most 2,048 records), `release_order` with reason 2 through the single removal path of 3.7, the hook, and the isolated cash return of R4. An order that is not there, or belongs to another seat, is an outcome and not an error: the result is written with status 100 and `code` 50 (`OrderNotFound`, live behaviour, `trading.rs:343`), the key swap stands, the call succeeds. The heap is written only when the hook releases a member (the count) and the page is read or written only for an attached order, but both are named so that a cancel never fails for a missing account.

Loaded bytes: ledger 10,485,616 + sidecar 4,415,072 + page 563,328 + book 131,160 + heap 30,588 + market 160 + view 4,856 + exchange 596 + root4 256 = **15,631,632** at launch; page at 4,194,432 and heap at 426,048: **19,658,196** (derived; the view figure is its schema-1 size, a schema-0 view is smaller). No risk page, no tape.

Compute: about 100,000 units (estimate: a scan of 2,048 records at about 25 units, a hook walk of at most 28,800 for an attached order, the rest fixed).

---

## 5. `cancel_all_v4`

Same signer, authentication path (C1 to C4) and accounts as `cancel_order_v4`: W 7, keys 11, loaded 15,631,632 and 19,658,196. Arguments: `expires_at`, `replacement`, `client_order_id`, `market_id`, `max_cancels u8` (1 to 32): 8 + 8 + 32 + 8 + 1 + 1 = **58 bytes**; discriminator `4f339e3afeaf06a2`. `max_cancels` 0 or above 32 is `CancelLimitInvalid` 327.

Bound: one market per call; the call cancels `min(max_cancels, count)` of the seat's orders, where `count` is at most 32 (`MAX_OPEN_ORDERS`). Bids first, best price first, then asks (live order, `orders.rs:1309-1363`). **A call clears the market only when `max_cancels` is at least `count`; with `max_cancels` 32 it always does.** One pass over each side (the `remove_seat_orders` scan of `book.rs`), then one deferred, grouped hook walk (3.7). It leaves armed records (file 01) and releases dormant unbound ones.

Result: `RESULT_CANCEL_ALL` 3, `cancelled` = count released, status 0.

Compute: about 165,000 units (estimate: scan 51,200, 32 releases at about 2,000, one list walk 28,800, fixed 20,000).

As built (`instructions/v4_exits.rs`), before the sidecar, the heap and the seat pages exist: both cancels list order_key (s), view (w), exchange, ledger (w), market (w), book (w), price_feed, and no root4. `cancel_all_v4` takes `max_cancels u32` as the live `cancel_all` does (61 bytes of arguments); 0 or above 32 is `CancelLimitInvalid`, numbered 201 as built (file 06 12), checked right after the layout and before the key. Both run the live cancel paths (`cancel_one`, `cancel_seat_orders` in `instructions/trading.rs`) on the next layout's ledger.

---

## 6. No batch call across markets

A batch call was designed to let the house maker replace quotes in several markets in one transaction. It is not in the layout, for these reasons:

- Releasing an order that has attached exits needs the market's heap (3.7), so a call that cancels across markets cannot avoid the heap and pages of each market; refusing attached orders in it would leave quotes standing that the maker believed it had cancelled.
- A placement into a nearly full side moves up to 1,023 records of 64 bytes (`insert_at`, `book.rs:54-63`). Twenty-four placements move up to 24 * 1,023 * 64 = 1,571,328 bytes. The per-unit costs (51,200 units of scan per market, 2,000 per release, 10,000 per placement) were never measured. The estimate for 6 markets and 24 placements was 870,000 units without the release work (32 releases per group at 2,000 is 64,000 per group, 384,000 for six) and without the record moves; with them the total passes the 1.4 million budget. Bounding it would need a measured cap on cancels, releases, visits and moves, and the single writer would carry any no-op call.
- Nothing in the product needs it: the house maker quotes every market with the calls that exist.

**How the house maker quotes 11 markets with `place_order_v4` and `cancel_all_v4`.** Per market and refresh: 1 `cancel_all_v4` (clears every order of the seat in the market, at most 32) and one `place_order_v4` per level and side. With 3 levels per side that is 6 places, so **7 transactions per market and 77 per full refresh of 11 markets** (derived). Only the markets whose mark moved are refreshed, and an unchanged level is left standing and not replaced. A shared budget carries at most 56 resting shared orders (`SHARED_MAX_ORDERS`): 66 levels (11 markets, 3 per side) exceed it by 10, so the maker either quotes 2 levels per side (44 shared orders, 55 transactions per full refresh) or rests the outer 10 as ordinary orders that lock margin. A place that only rests runs far below the 950,000 units of the 32-fill worst case, because it has no fills; that figure is an estimate with no measurement (README 8.2). The vault bot quotes with `vault_place_v4` and `vault_cancel_v4` the same way (section 8).

Error numbers 325 and 326 are unassigned; the result kind 12 is unused.

---

## 7. `sync_view_v4`

Signer: the owner, or an order key of the view (the owner needs no key and no swap; `replacement` must then be zero; an order key signer must give a valid replacement). Accounts: signer (s, w), view (w), exchange, root4, ledger (r), sidecar (r), home page (r), market (r), market_ext (r), book (r), heap (r), the market's risk page (r). `W` = 2, accounts 12, **keys 13** (derived; the heap is read for the exit views). Discriminator `4e2e3b8fcef72889`.

Arguments: `expires_at`, `replacement`, `client_order_id`, `market_id` (49 bytes) and `exit_cursor u16`: 8 + 49 + 2 = **59 bytes** (derived). Gate: none (the `Exit` row of file 06 3.2).

Work as live (`trading.rs:439`): if the view's recorded seat does not confirm against the ledger (the seat was released and may have been taken by another owner), it clears the index and writes a snapshot of nothing; it **does not search** for the owner's seat (the index is written where a seat is taken: the deposit credit and `set_seat_access_v4`, 10.5). Otherwise it writes the snapshot below and one result (`RESULT_SYNC` 4). A view whose snapshot region is all zero (never synced, or just upgraded from schema 0) decodes as "not yet synced": `flags` bit 0 clear and `captured_at` 0. A client treats that as "call `sync_view_v4`", never as an empty position. It reads and never writes the ledger, sidecar, page and heap, so it conflicts with no other view and takes no write lock the trading writer needs.

As built (`instructions/v4_seats.rs`), before the sidecar, the heap, the seat pages and the schema 1 view exist: `sync_view_v4` takes the accounts of the cancels (order key (s), view (w), exchange, ledger (w), market (w), book (w), price feed; no root4) and the live `sync_view` arguments (`expires_at`, `replacement`, `client_order_id`, `market_id`, 57 bytes with the discriminator). An order key signs it, as live. It writes the live snapshot and one `RESULT_SYNC` result through the live path (`snapshot_view`, `instructions/trading.rs`), and no trigger status, the next layout having no triggers yet.

**The snapshot (3,632 bytes, view bytes 1,216 to 4,848).**

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 16 | header: `market u8` 0, `flags u8` 1 (bit 0 seat valid, bit 1 position held in the pool, bit 2 position held inline), `exit_total u16` 2 (members of the position's list), `exit_cursor u16` 4 (echo of the argument), `exits_written u8` 6, `orders_written u8` 7, `captured_at i64` 8 |
| 16 | 304 | the seat, as stored |
| 320 | 128 | the seat's sidecar row |
| 448 | 112 | the overflow body of the market's position when the seat holds it in the pool; zero otherwise (an inline position is in the seat copy and its bucket in the row) |
| 560 | 1,024 | up to 16 exit views of 64 bytes, from list index `exit_cursor` in walk order; unused entries zero. The list continues when `exit_cursor + exits_written < exit_total`; the end is reached otherwise |
| 1,584 | 2,048 | up to 32 order views of 64 bytes (`OrderView`), bids then asks, each best price first; unused entries zero |

16 + 304 + 128 + 112 + 1,024 + 2,048 = 3,632 (derived). `used` follows at 4,848.

**ExitView (64 bytes).** `kind u8` 0 (1 take profit, 2 stop loss, 3 stop entry), `state u8` 1 (1 dormant, 2 waiting, 3 armed, 4 retry), `flags u8` 2 (bit 0 whole position, bit 1 fires at or below, bit 2 parent is a stop entry, bit 3 parent done, bit 4 unfillable, bit 5 blocked), 3 reserved, `share_bps u16` 4, 6 reserved, `trigger_price u64` 8, `worst_price u64` 16 (the limit price for a stop entry), `expiry i64` 24, `parent_seq u64` 32 (0 for a standalone exit), `lots u32` 40 (the size of a standalone exit or a stop entry, else 0), `executed_lots u32` 44, `armed_lots u32` 48 (computed by file 01 10.1 now), `cum_opening_fills u32` 52, `handle_slot u32` 56 and `handle_generation u32` 60 (the handle `cancel_trigger_v4` takes; the view is readable by its owner only). The receipt secret, the heap entry id, the list link and `key_epoch` are never copied. The trigger status that the live view carried (`note_trigger_status`) is dropped: it is derivable from the exit views.

Loaded bytes: ledger 10,485,616 + sidecar 4,415,072 + page 563,328 + market 160 + ext 256 + book 131,160 + heap 30,588 + risk page 800 + view 4,856 + root4 256 + exchange 596 = **15,632,688** launch (with the page of 563,328); page at 4,194,432 and heap at 426,048: **19,659,252** (derived). Compute about 50,000 units (estimate; the exit skip is at most 64 visits).

---

## 8. Vault calls

`vault_place_v4` and `vault_cancel_v4` are `place_order_v4` and `cancel_order_v4` with the authentication of file 04 7.2 in place of the view.

**As built** (`programs/noirwire-orderbook/src/instructions/v4_vault.rs`; accounts and arguments in file 04 5 item 7): `VaultBotKey` is 295, not 264. Neither call takes `replacement`. The place takes the `OrderInput` of `place_order_v4` (side, type, price, size, secret, reduce-only, expiry), which carries no margin mode, no shared flag, no stop entry and no exits, so the vault seat trades cross margin only, rests no shared order and attaches no exits; it lists the market extension after stats4 as `place_order_v4` does, and no sidecar or heap (the pool accounts follow the risk pages, as `place_order_v4` lists them). The vault seat is told apart by `vault.seat` and its owner, the vault address, not by sidecar bit 1. The cancel lists signer (s), vault (r), exchange, ledger (w), market (w), book (w), price feed and the vault seat's pool accounts; no root4, sidecar, heap or home page.

### 8.1 `vault_place_v4`

Signer: `vault.bot_key`. Accounts: bot_key (s, w), vault (r), exchange, root4, ledger (w), sidecar (w), market (w), market_ext (w), book (w), tape (w), stats4 (w), heap (w), risk pages 0 to 6 (r), home pages (w, one to eight). `W` = 9 + 8 = **17**, accounts 27, **keys 28** (derived). Discriminator `54fca6e2cc3a4a7e`. Arguments: those of `place_order_v4` (offsets and sizes identical, 3.2), with `replacement` required zero (a bot key changes only by the vault admin).

Authentication in place of P3: the Vault account at `["vault"]` is read-only and must hold a non-zero `bot_key` equal to the signer (else `VaultBotKey` 264); the acting seat is `vault.seat`, whose sidecar flags bit 1 is set (`SidecarMismatch` 222 otherwise); no view is read or written, no result is stored: the 64-byte `OrderResult` is returned as return data. After P3 every check of 3.4 applies, with these fixed values: cross margin only (`margin_mode` 1 or `isolated_fund` > 0 is `MarginModeLocked` 190); no shared-budget order (`order_flags` bit 0 is `SharedBudgetNotEnabled` 199: the vault seat is not a house seat and has no budget account in the list); no stop entry (`StopEntryInvalid` 189); attached exits are allowed (the vault seat owns records like any seat, `attached_exits` and `new_claims` still gate them). A vault seat in a closed or reopening market may only reduce (P9 refuses every non-reduce-only order, which is already the rule).

Loaded bytes: place 19,610,424 (no budget) minus view 4,856 plus vault 5,376 (derived from the README rent figure 173,952 = (len + 60) * 32) = **19,610,944** launch; **49,055,236** at maximum (derived). Compute as `place_order_v4`.

### 8.2 `vault_cancel_v4`

Signer: `vault.bot_key` or `exchange.admin`. Accounts: signer (s, w), vault (r), exchange, root4, ledger (w), sidecar (w), market (r), book (w), heap (w), the vault seat's home page (w). `W` = 6, accounts 10, **keys 11**. Discriminator `aaa3734d7d535cf2`. Arguments: `expires_at`, `replacement` (zero), `client_order_id`, `market_id`, `cancel_all u8`, `order_seq u64`: 8 + 8 + 32 + 8 + 1 + 1 + 8 = **66 bytes**. `cancel_all` must be 0 or 1, else `InvalidOrderFlags` 33. It follows the cancel path of section 4 (C1 to C4 apply, with the vault authentication in place of the view and no schema check): no gate bit, no pause and no market state refuses it, so the operator can always pull the vault's quotes. With `cancel_all` 1 it cancels every order of the vault seat in the market (at most 32; there is no `max_cancels` and the call does not raise 327); with 0 it cancels `order_seq`. An admin signer may only cancel (it cannot place); a signer that is neither is `VaultBotKey` 264. Loaded bytes: 14,900,688 + page 563,328 + book 131,160 + heap 30,588 + market 160 + vault 5,376 + exchange 596 + root4 256 = **15,632,152** launch, **19,658,716** at maximum (derived). Compute about 100,000 (one order) to 165,000 (all) (estimate).

---

## 9. Results

The 64-byte `OrderResult` of the live program (code `programs/noirwire-orderbook/src/state.rs:337-349`) keeps every field. Offsets: `client_order_id` 0, `order_seq` 8, `filled` 16, `filled_notional` 24, `rested` 32, `cancelled` 40, `fee` 48 (all u64), `kind` u8 at 56, `status` u8 at 57, `code` u16 at 58, bytes 60 to 63 formerly padding. The view's `results_written` is the live u64 at view offset 184 (code `state.rs:363`): all eight bytes are preserved: `results_written` is a u64 (file 06 8, V8).

| Byte | `kind` 1 (place) | `kind` 5, 9 (liquidation) | other kinds |
| --- | --- | --- | --- |
| 60 | `wanted_page` u8 (0 for a budget stop or no stop) | `destination` u8: 0 liquidator, 1 backstop, 2 mixed (a range call whose takeovers went to both) | 0 |
| 61 to 63 | reserved, zero | reserved, zero | reserved |

`status` of an order (kind 1): 1 to 7 the live `PlaceStatus` (1 Filled, 2 Rested, 3 RemainderCancelled, 4 StepLimit, 5 BookFull, 6 RefusedPostOnlyWouldMatch, 7 FillCheck), 8 `BudgetStopped`, 9 `WalkLimit` (under a stop, the walk budget was spent, R1; built), 11 `StopStored` (a stop entry was stored, 3.4.2), 0 done, 100 refused with the engine code in `code`. A client always decodes `status` by `kind` first. For kinds 5 and 9 the statuses are 1 liquidated, 8 `NothingToLiquidate`, 9 `LiquidatorSlotsFull` (program `state.rs:306-310`, `instructions/trading.rs:556-565`), and the status for "no destination" is **10 `NoDestination`** (9 already means slots full; file 02 uses 10). For a range call (kind 9) `destination` is 2 when the takeovers it counted went to both (code `trading.rs:686-704` today aggregates without a destination). `kind` 12 is unused.

**A refusal that is an outcome succeeds.** Some refusals of an order are written as a result and the transaction succeeds, with the order key swapped (O1): a post-only order that would match (status 6), and, as built, an order whose exits `exits_before` refuses for room or validity, which writes a place result (kind 1) with status 100 and the engine code in `code`, settles the market's clock, refreshes its risk row and places nothing. A client must therefore read the result for its `client_order_id` in the view's ring before saying an order went in: a confirmed transaction is not an accepted order. The SDK's `TraderClient.placeOrder` does (it confirms from the ring and returns the result, status included); a client that checks only the transaction's status reports such an order as placed. Test: the exits story `tests/v4/exits-ladder.ts` ("refuses exits on a reduce-only order ... and refuses as a result only the owner reads, changing nothing, exits on an order against the position"): the transaction lands, the result is status 100 with the engine code, and the heap is unchanged.

---

## 10. Trader and seat calls

### 10.1 `open_trader_v4`, `open_trader_signed_v4`

As the live calls (`trader.rs:78-121`, `:122`): creates the owner's view inside the rollup with its owner-only permission and its four order keys. They take no seat and write no sidecar row: the seat is taken at the first deposit (`credit_view`, file 01 take sites) or by `set_seat_access_v4`, which also write the index into the view.

`open_trader_v4`: gate (s, w, the exchange gate key, fee payer), owner (s), exchange (w, sponsor; the daily seat limit `count_new_seat` writes it), root4, view (w, new), permission (w, new), permission_program, rent vault (w), magic_program. `W` = gate, exchange, view, permission, vault = **5**, accounts 9, **keys 10**. Arguments: `order_keys [Pubkey; 4]` = 128, data **136** with the discriminator `bf31a3c7e4954f36`. Gate `core4`. Refused: key list with a zero key, the owner among the keys, or two equal keys (live `check_order_keys`, `view.rs`); the daily limit (live error); an existing view.

`open_trader_signed_v4` (`9d650d0ccdca1e79`): the **owner is a read-only account and not a signer**; the gate key signs and pays. The owner's authority is an Ed25519 proof in the same transaction: the instructions sysvar (r), placed after root4, is read by `owner_auth::verify` for an Ed25519 instruction over the message `owner_auth::message(open = true, owner, order_keys, none, expires_at)` signed by the owner key, with `owner_auth::check_expiry(expires_at)` (the window of P1). Arguments `order_keys` 128 and `expires_at i64` 8, data **144**. Accounts 10 (gate, owner (r), exchange (w), root4, sysvar (r), view (w), permission (w), permission_program, rent vault (w), magic_program), `W` 5, **keys 11** for the instruction; the Ed25519 instruction adds the Ed25519 program id as a 12th key of the transaction.

The view is created at 4,856 bytes (schema 1, file 06 8). Users never pay rent: the exchange is the sponsor and the gate key pays the fee.

Loaded bytes: exchange 596 + root4 256 (the new view is empty) under 0.1 MB. Compute about 100,000 to 130,000 units (estimate: the permission program call dominates).

Both are `Admission` rows of file 06 3.2: a clear `core4` refuses them with `FeatureGateClosed`, and a paused exchange with `ExchangePaused`. As built (`instructions/v4_seats.rs`), with the accounts and arguments above: they run the live open (`open_trader_core`, `instructions/trader.rs`; the signed form first checks the proof with `check_open_proof`), so the view is the live one (`ViewData`, 3,736 bytes; schema 1 does not exist yet) and the open counts against the same daily seat limit.

**Signed opens are not replayable across a close.** The open message carries no counter (the counter that makes a signed key replacement stale, `owner_nonce`, lives in the view), so before this rule a view closed before the message's `expires_at` could be opened again by the gate with the same proof, with the order keys the owner had since replaced. `open_trader_signed_v4` therefore records the message's `expires_at` in the view's header bytes 12..16 (u32 little endian; the `aux` bytes of the common header, which no view otherwise uses; a view opened any other way keeps 0 there), and `close_trader_v4` refuses the view with `SignedOpenStillValid` 197 while `now <= expires_at`; afterwards the proof itself is refused as `Expired` 133. The wait is at most 120 seconds (`MAX_OWNER_EXPIRY_AHEAD`, P1). A view opened by the live `open_trader_signed` just before activation keeps 0 there, so its message could still be replayed through `open_trader_signed_v4` within those 120 seconds of activation: the two forms sign the same message.

### 10.2 `close_trader_v4`

Signer: owner. Accounts: owner (s, w), exchange (w, refund), root4, ledger (w), sidecar (w), view (w), permission (w), permission_program, rent vault (w), magic_program. `W` = owner, exchange, ledger, sidecar, view, permission, vault = **7**, accounts 10, **keys 11**. No arguments, data 8 bytes, discriminator `eb7a0cf2c89e6e41`. Gate: none (the `Exit` row of file 06 3.2).

Work: if the view holds a seat, require `holds_nothing_v4` (file 01): collateral 0, spot 0, every slot empty, bucket cash 0 and exit counts 0, `overflow_count` 0, `extra` 0, `shared_count` 0, no resting order; else `SeatNotEmpty` 15. A sidecar flag bit 0, 1, 2 or 4 (house, vault, shared budget, escrow) set is also `SeatNotEmpty` 15: the house registration, the vault module and the budget account are closed by their own calls first. **A blocked seat cannot be closed** (`SeatBlocked` 90): an admin block follows the owner and is not shed by closing and reopening; the admin unblocks first. The release clears the seat's `taker_mask` (an owner leaving takes off its own list entry) and puts the seat on the free list; the sidecar incarnation is not reset (the next take adds 1). Then the permission and the view are closed and the rent goes to the exchange. A view that holds no seat, or a seat since taken by another owner, touches no seat (live, `trader.rs:355`).

Loaded bytes: ledger and sidecar 14,900,688 + exchange 596 + root4 256 + view 4,856 = 14,906,396 plus the permission account (under 1 KiB, not sized here). Compute about 100,000 (estimate).

As built (`instructions/v4_seats.rs`): the accounts of the live `close_trader`, owner (s), exchange (w), ledger (w), view (w), permission (w), permission_program, rent vault (w), magic_program, then root4 and the sidecar (r), at the end so the live list stays a prefix. The sidecar is read only: the call only reads the row, and the rollup refuses a writable account that does not exist, which the sidecar does not until the pool is turned on. `W` 6, keys 11. It runs the live close (`close_own_trader`, `instructions/trader.rs`): whether the seat holds anything is read from the seat's own bytes (collateral, every spot balance, and each of its four slots' position, open lots and resting orders), so a position or an order on a market whose accounts the call does not name is still `SeatNotEmpty`. Once the root record has turned the pool on, the seat's sidecar row is read too, and an inline slot that still lists an exit is `SeatNotEmpty` until the exit is cancelled or reaped (file 01 3.5); while the pool is off the sidecar is not read and need not exist. Measured (local): 47,516 compute units at 29 seats with the pool off (`tests/v4/seats.ts`), 51,408 at 116 seats with it on (`tests/v4/protection.ts`). A blocked seat that holds nothing closes, as live: no `SeatBlocked`.

### 10.3 `set_order_keys_v4`, `set_order_keys_signed_v4`

As live (`trader.rs:237`, `:263`): replaces the four order keys and raises `owner_nonce`; the seat epoch moves to its next value (`reset_seat_epoch`, `seats.rs:592-598`), so every conditional record set under an earlier epoch dies lazily (file 01: records carry `key_epoch`). It reads no sidecar and changes no byte of it, **so no account list of a reset names the sidecar**. The view loader accepts schema 0 and 1 and touches only the bytes below 1,216, so a reset works on an un-upgraded view (file 06 U5).

`set_order_keys_v4` (`6d676c4fd5858923`): owner (s, w), exchange, root4, ledger (w), view (w). `W` 3, accounts 5, **keys 6**. Arguments `order_keys [Pubkey; 4]` 128, data **136**.

`set_order_keys_signed_v4` (`d1b4d368dee04b59`): the owner is a read-only account and not a signer; a **relayer pays and signs**. Accounts: payer (s, w), owner (r), exchange, root4, ledger (w), view (w), instructions sysvar (r). `W` = payer, ledger, view = **3**, accounts 7, **keys 8** with the program when the payer is distinct from every other account; the Ed25519 instruction adds its program id as a 9th key of the transaction. The sysvar is read by `owner_auth::verify` against the message `owner_auth::message(open = false, owner, order_keys, nonce, expires_at)`; the call checks `owner_auth::check_expiry(expires_at)` and `nonce == owner_nonce` (`WrongOwnerNonce`), then resets. Arguments `order_keys` 128, `nonce u32` 4, `expires_at i64` 8, data **148**. Gate: none for either form (the `Exit` row of file 06 3.2). Refusals as live: key list invalid, `NotViewOwner`, `WrongOwnerNonce`, `SeatEpochExhausted` 94. Loaded bytes: ledger 10,485,616 + exchange 596 + root4 256 + view 4,856 = **10,491,324**. Compute about 20,000 to 30,000 (estimate).

As built (`instructions/v4_seats.rs`): both take the accounts of the live calls, with no root4. `set_order_keys_v4` lists owner (s), view (w), exchange, ledger (w). `set_order_keys_signed_v4` lists owner (r), view (w), instructions sysvar (r), exchange, ledger (w), and no payer account: whoever pays the transaction fee relays it. Both run the live reset (`replace_own_keys`, `replace_signed_keys`, `instructions/trader.rs`) on the next layout's ledger.

### 10.4 `release_empty_seats_v4`

Anyone. Accounts: caller (s, w), exchange, root4, ledger (w), sidecar (w). `W` 3, accounts 5, **keys 6**. Arguments `start u32`, `count u16` (1 to `RELEASE_SEATS_PER_CALL` 2,048, else `InvalidSettings`), data 14, discriminator `3adda14c01effb90`. Gate: none (allowed with every bit clear). Releases each seat in range that holds nothing and is not pinned: `holds_nothing_v4` true and `taker_mask == 0` and not blocked and sidecar flags bits 0, 1, 2, 4 clear. It reads the row only: a seat that holds a pool position or record is non-empty by its row counts, so no home page is read. The accounts are the same for every call and it returns nothing, so it tells nobody which seats it released (live design, `trader.rs:797`).

Loaded bytes: 14,900,688 + 596 + 256 = **14,901,540**. Compute at 2,048 seats about 819,200 units (estimate, 400 per seat); if the measurement passes 700,000 the constant drops to 1,024 (a constant, not a layout change). Measured: 576,290 over the 2,048-seat table (`tests/v4/release.ts`), so the constant stays 2,048.

As built (`instructions/v4_seats.rs`): the accounts, arguments and gate above (`NextOnly`, no feature bit). Each seat goes through the current call's `release_if_empty` (`holds_nothing` and not `is_pinned`, whose maker, taker and block bytes are still the seat's own, file 01 3) after `release_listing` reads its row: a set flag bit 0, 1, 2 or 4 keeps it, and so does an inline slot that lists an exit or holds a placeholder; a row the call cannot read keeps the seat. While the pool is off the sidecar is not read and need not exist. Because no call writes the row's flags yet, the call also keeps the seat the root record names its house seat and every seat the vault owns (owner equal to the vault's address, `["vault"]`). The release writes no row, as at the other two release sites (file 01 3.6). Tests: `the_next_layouts_release_keeps_a_seat_its_row_flags_or_its_caller_keep_and_one_that_lists_an_exit` (engine) and `tests/v4/release.ts`, which measures one call over the 2,048-seat table (README 5.1).

### 10.5 `set_seat_access_v4`

Admin. Accounts: admin (s, w), exchange, root4, ledger (w), sidecar (w), **the owner's view (w)**. `W` 4, accounts 6, **keys 7**. Arguments: `owner Pubkey` 32, `taker_markets u64` 8 (bit `m` lists the seat as a taker on market `m`; the mask must be a subset of `Root4.perp_mask`, else `SettingOutOfRange` 311, as the live call checks its mask against `perp_markets`, `access.rs:108-115`), `blocked u8` (0 or 1): data 8 + 41 = **49**, discriminator `94d2e49720be834c`. The maker list of the live call (`maker_markets u64`, `access.rs:100`) is dropped.

Work: loads the owner's view by its seeds (`view.owner` must equal `owner`, else `NotViewOwner`; an owner without a view cannot be listed). If the view's recorded seat confirms against the ledger, that index is the seat and **the call uses it**: there is no search by owner, so an owner can hold only the seat its view names. Otherwise, if the setting is all clear it returns; if not it takes a seat (`take_seat`, sidecar incarnation + 1, no admission step: a take needs no page and reserves nothing, file 01 3.5) and **writes the index into the view (`record_seat`)**, exactly as the live call. Writes the sidecar `taker_mask` and the seat's block. An identical setting changes nothing, not even the version. Blocking or unlisting cancels no order at call time (live, `seats.rs:690-740`): the matching loop removes a blocked seat's ordinary resting orders when it reaches them (3.6 step 3, reason 14), and its reduce-only orders do not exist. The fee and insurance seats are never found (`SeatNotOpen` 11). Allowed at any status and any market health. A block survives the owner's close and reopening because a blocked seat cannot be closed (10.2). Loaded bytes 14,906,396 (ledger and sidecar 14,900,688 + view 4,856 + exchange 596 + root4 256); compute about 30,000 (estimate).

As built (`instructions/access.rs`), before the sidecar exists: admin (s), exchange, root4, ledger (w), the owner's view (w), so W 3 and keys 6; arguments `owner Pubkey`, `taker_markets u64`, `blocked bool`, data 49 with the discriminator. It reads `core4` (`FeatureGateClosed`) and refuses a mask that is not a subset of `Root4.perp_mask`, or that names an id past 7, with `InvalidSettings`: the seat's lists are still the live u8 lists, so a market of id 8 or more cannot be listed. It writes the taker list and the block through the live helper, keeps the seat's maker list and cancels nothing, and takes a seat for an unseated owner as the live call does. A blocked seat's new order is refused `SeatBlocked` (90), while its cancel and its withdrawal go through (`tests/v4/many-markets.ts`). The live `set_seat_access` stays refused on the next layout (`LayoutAlreadyActive`).

### 10.6 `set_market_access_v4`

Admin. Accounts: admin (s, w), exchange, root4, market (w). `W` 2, accounts 4, **keys 5**. Arguments `market_id u8`, `takers_listed u8`: data **10**, discriminator `f04f11aa05d854aa`. Sets `MarketParams.access` bit 1. Bit 0 is not an argument: the maker list is gone (3.10). Loaded bytes under 0.1 MB (market 160, exchange 596, root4 256).

As built (`instructions/v4_settings.rs`): the live call's accounts and arguments, admin (s), exchange, market (w), with no root4, so W 2 and keys 4; arguments `market_id u8`, `makers_listed bool`, `takers_listed bool`, data **11**. It writes both bits through the live path (`switch_next_access`, `instructions/access.rs`, the engine's `set_next_market_access`), so the maker switch of 3.10's as-built note stays settable. Switching either list on for a market id of 8 or more is refused `AccessListUnavailable` 200 and changes nothing, since a seat's lists name ids 0 to 7 alone (file 01 3) and no seat could pass a list there; switching both off is always allowed. A list never blocks a reduce-only order (`check_access` passes it whatever the lists say) or a liquidation (which reads only whether the liquidator is blocked), on any market.

---

## 11. Invariants

Each is checked by a test after every instruction of this file (the engine test and the program test), in addition to the invariants of the other files.

- **O1 Order of checks.** P0 to P24 fail with the first error in the table order; a failing call changes no byte of any account, because the transaction reverts as a whole (the key swap included). A call that succeeds with a refusal outcome (status 6, status 100) keeps the key swap and writes its result.
- **O2 Capacity.** Every claim of a call passes P22 before the first fill; no claim of the apply step can fail; the pool slots a seat's positions reserved (A1) are never taken by another seat.
- **O3 Counts.** After every call, for each seat and market: the number of the seat's orders in the book equals its open order count; the number with `SHARED_BUDGET` equals what the sidecar `shared_count` says summed over markets; the sum of `remaining` of the seat's orders without `SHARED_BUDGET` equals `open_bid_lots` and `open_ask_lots`. A fill never subtracts lots or closes the count twice for one order (3.6 step 9).
- **O4 One removal path.** An order leaves a seat only through the finalizer of a maker filled to nothing (3.6 step 9) or through `release_order` (3.7), and every removed order calls the hook exactly once.
- **O5 Cancel never refused.** After activation, for any state of the market, session, funding clock, gates, exchange pause and view schema except an invalid key or an expired call, a cancel of the seat's own orders succeeds, and so does `vault_cancel_v4`.
- **O6 Reduce-only.** A reduce-only order never rests, never increases the absolute base position of its seat and never flips its sign, and every fill of one passes the full fill check, so no fill leaves equity negative.
- **O7 Exposure freeze.** While R7 holds, no fill increases the absolute base of either counterparty or flips the sign of either.
- **O8 No claim at a fill.** A fill claims no pool slot for the maker; a taker's claims are made after the last fill from capacity reserved at P22.
- **O9 House delta.** `house_delta` is called once for a fill whose seats include exactly one house seat, with that seat's base change, before the base changes; never for a fill of two house seats.
- **O10 Bounds.** One call performs at most 32 loop iterations that fill or remove, and under a stop at most `MAX_SKIPS` = 96 more that skip (R1), at most 8 distinct pages, 64 heap operations, 512 list visits, `max_visits` valuation visits, 36 journal entries; `cancel_all_v4` at most 32 cancels.
- **O11 Fee seats.** Every seat is written at most once per fill, with its final balance; the booked sum of a fill's debits and credits is zero.
- **O12 Minimum.** No order is placed or rested below the effective minimum notional in force at that moment (a reduce-only order, which never rests, excepted; as built, only one that closes the whole position, R2).
- **O13 Flags.** An order's `flags` bits 3 to 7, `padding[1]` and `padding[2]` are zero; `padding[0]` equals the number of exits attached at placement.
- **O14 Result.** Every successful order-key call writes exactly one result of the right `kind`; a refusal that is an outcome (`OrderNotFound`) writes status 100; a successful order-key call always installs a non-zero replacement.
- **O15 Vault.** A vault call never reads or writes a view, never acts on a seat other than `vault.seat`, and a vault seat never rests a shared-budget order.
- **O16 Seat calls.** A seat is released only when it holds nothing (collateral, spot, positions, orders, records, bucket cash, flags) and is not blocked; a take increments the incarnation.
- **O17 Sequences.** Every call that reaches matching consumes one order sequence, never 0, unique within the market.

---

## 12. Instruction index (rows for file 06 11.4 and README 5)

Compute figures are estimates.

| Instruction | Signer | Gate | W | Keys | Loaded, launch | Loaded, max | Compute (estimate) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `place_order_v4` (8 pages, budget) | order key | `core4`; 1 for a claim; 2 exits; 3 stop entry; 4 isolated claim; 5 shared (as built: no stop entry; a shared order is `place_shared_order_v4`, bit 7) | 18 | 29 (28 without a budget) | 19,610,552 | 49,054,844 | 950,000 |
| `cancel_order_v4` | order key | none after activation (never refused) | 7 | 11 | 15,631,632 | 19,658,196 | 100,000 |
| `cancel_all_v4` | order key | none after activation (never refused) | 7 | 11 | 15,631,632 | 19,658,196 | 165,000 |
| `sync_view_v4` | owner or order key | none | 2 | 13 | 15,632,688 | 19,659,252 | 50,000 |
| `vault_place_v4` (8 pages) | bot key | `core4`; 1, 2 as place | 17 | 28 | 19,610,944 | 49,055,236 | 950,000 |
| `vault_cancel_v4` | bot key or admin | none after activation (never refused) | 6 | 11 | 15,632,152 | 19,658,716 | 100,000 to 165,000 |
| `open_trader_v4` | gate key and owner | `core4` | 5 | 10 | under 0.1 MB | n/a | 100,000 |
| `open_trader_signed_v4` | gate key (owner read only) | `core4` | 5 | 11 (12 with the Ed25519 program) | under 0.1 MB | n/a | 130,000 |
| `close_trader_v4` | owner | none | 7 | 11 | 14,906,396 plus the permission account | n/a | 100,000 |
| `set_order_keys_v4` | owner | none | 3 | 6 | 10,491,324 | n/a | 20,000 |
| `set_order_keys_signed_v4` | relayer payer (owner read only) | none | 3 | 8 (9 with the Ed25519 program) | 10,491,324 | n/a | 30,000 |
| `release_empty_seats_v4` | anyone | none | 3 | 6 | 14,901,540 | n/a | 819,200 |
| `set_seat_access_v4` | admin | `core4` | 4 | 7 | 14,906,396 | n/a | 30,000 |
| `set_market_access_v4` | admin | `core4` | 2 | 5 | under 0.1 MB | n/a | 5,000 |

The cancel, cancel-all and vault-cancel rows load the heap and the sync row loads it too; each figure is the earlier sum plus 30,588 (launch) or 426,048 (maximum) (derived). The as-built largest heap is 3,587,596 bytes (68,991 entries, two a seat of 34,492; file 01 7.4), so every maximum in this file that loads a heap is 3,161,548 more: a cancel 22,819,744, a sync 22,820,800, an order over eight pages 52,216,392 (`docs/next-layout/README.md` 5), all under 67,108,864.

Largest `W` of this file 18 (`place_order_v4`), equal to the largest of the set (`fire_triggers_v4`, `liquidate_range_v4` and `backstop_reduce_v4`), against 37. Largest loaded 49,055,236 bytes (`vault_place_v4`, maximum pages and heap) against 67,108,864 (derived: 18,053,628 bytes of headroom). Largest key count 29 (`place_order_v4` with a budget).

Scratch: `place_order_v4` adds nothing to the 22,432 bytes of file 01 14.4 (the budget checks, `shared_clip`, the exposure freeze and the per-seat merge of fee credits use the stack; the hook walk runs per position inside the existing counters), so the ceiling of 24,576 stands with 2,144 bytes spare. No other instruction of this file uses more than about 1,000 bytes (`cancel_all_v4`: the 256-byte sequence list).

---

## 13. Errors

Existing names used here keep their numbers: 11, 13, 15, 24, 30 to 40, 43, 46, 48, 50, 77, 81, 83, 84, 90, 92, 94, 175, 183, 188, 189, 190, 191, 192, 193, 194, 197, 198, 199, 200, 201, 203, 204, 215, 218, 222, 225, 227, 229, 230, 264, 271, 276, 311 (as built, `HeapFull` is 188, `FeatureGateClosed` 194, `ExitInvalid` 203, `ExitLimit` 204 and `ExitNotFound` 205, from `programs/noirwire-orderbook/src/errors.rs`, which wins over the carried table of file 06 12.3; the other numbers here that the build has not assigned keep the carried table's until they are built); live program errors `Expired`, `ExpiryTooFar`, `NotOrderKey`, `InvalidOrderKey`, `NotSeated`, `NotViewOwner`, `WrongOwnerNonce`, `InvalidSettings`, `GateMissing` keep the numbers they have.

New names (the engine and the program carry the same number per name, as the error macro asserts):

| Code | Name | Raised by |
| --- | --- | --- |
| 327 | `CancelLimitInvalid` | `cancel_all_v4`: `max_cancels` 0 or above 32 |

325, 326 and 328 to 340 stay unassigned.

---

## 14. Numeric test vectors

Settings used by all vectors unless a vector says otherwise: SOL-PERP market, lot 1,000,000 base atoms, tick 10, `min_size` 1, effective minimum notional 1,000,000 atoms, mark 60,000 atoms per lot, `im_bps` 2,000, `mm_bps` 1,000 (5x), taker fee 5 bps rounded up, maker fee 0, `max_open_orders` 32 (the settings are in files 02 and 05). Notional is price times lots; 1 USDC is 1,000,000 atoms.

**V1 Fills across the spread, rest the remainder; the fee reserve.** Asks: A 40 lots at 60,000, B 35 at 60,010, C 50 at 60,040. Taker T flat sends a Limit buy of 100 at 60,030. P24: initial margin of 100 lots valued at the mark is 6,000,000 * 0.2 = 1,200,000; the fee is reserved at the order's own price: notional 100 * 60,030 = 6,003,000, fee ceil(6,003,000 * 5 / 10,000) = ceil(3,001.5) = 3,002; required 1,203,002. With equity 1,203,002: accepted. With equity 1,203,001: `InsufficientMargin` 24 and nothing changes (a fee taken at the mark, 3,000, would have admitted it). Fill 1: 40 at 60,000, notional 2,400,000, fee 1,200. Fill 2: 35 at 60,010, notional 2,100,350, fee ceil(1,050.175) = 1,051. C at 60,040 does not cross the limit 60,030: loop ends. Remainder 25 at 60,030 = 1,500,750, at least 1,000,000, so it rests. Result: `filled` 75, `filled_notional` 4,500,350, `fee` 2,251, `rested` 25, status 2. P24 is an estimate: the 1,051 and 1,200 fees are checked on the fills themselves.

**V2 Partial fill stopping on budget.** Effective minimum notional lowered to 300,000 for this vector (a 5-lot order is 300,000). Taker buys 40 IOC at 60,000 with 8 exits (4 take profits of 2,500 bps, 4 stop losses of 10,000 bps, each take profit floor(40 * 2,500 / 10,000) = 10 lots at least 1). Eight makers each sell 5 lots at 60,000, each order carries 8 attached exits. Heap operations reserved for the taker 8; each maker adds 8: after 7 makers 8 + 56 = 64, which is the limit; maker 8 would make 72 and matching stops before it. Result: `filled` 35, `filled_notional` 2,100,000, `fee` 7 * 150 = 1,050, 5 lots cancelled, status 8, `wanted_page` 0; the transaction succeeds. The taker's exits are armed for the 35 opening lots: each take profit floor(35 * 2,500 / 10,000) = 8, each stop loss floor(35 * 10,000 / 10,000) = 35. Each filled maker order ends through the finalizer (reason 1, hook once, no `release_order`).

**V3 A maker who cannot afford a fill, and dust.** Maker A rests an ask of 50 at 60,000; B rests an ask of 60 at 60,010. A has equity 400,000. A taker buys 50. Fill check of A (flat, so the portfolio sums reduce to this notional): 50 * 60,000 = 3,000,000, midpoint rule `2 * equity * 10,000 >= (2,000 + 1,000) * 3,000,000` is 8,000,000,000 against 9,000,000,000: fails (needs equity 450,000; 450,000 passes). Verdict `MakerFails`: A's order is removed (reason 6), no error, no tape entry, one step. B fills: 50 at 60,010 = 3,000,500, fee ceil(1,500.25) = 1,501. B's last 10 lots at 60,010 = 600,100 is below 1,000,000: B is removed at that fill (reason 11, `release_order` with remaining 10), so B's open lots and order count end at 0. Steps used 2.

**V3b Maker fill check uses the whole portfolio.** A seat with base 0 rests two ordinary bids of 20 lots at 60,000 each (`open_bid_lots` 40). A taker sells 20 into the first. After the fill: base +20, `open_bid_lots` 20, worst-case size 40, initial sum 40 * 60,000 * 2,000 = 4,800,000,000, maintenance sum 20 * 60,000 * 1,000 = 1,200,000,000; the midpoint needs `2 * equity * 10,000 >= 6,000,000,000`, equity 300,000 (a single notional of 20 lots gives 180,000, one of 40 gives 360,000: neither is right). Equity 299,999: `MakerFails`; 300,000: filled.

**V4 Reduce-only.** (a) A seat long 30 sends a reduce-only Limit sell of 50 at 60,100, which does not cross: size clipped to 30, it does not rest (no reduce-only order rests), `rested` 0, `cancelled` 30, status 3, no open-lot or order-count change. (b) The same order from a flat seat: `ReduceOnlyWouldIncrease` 43. (c) **No debt without a record.** A seat long 20 at entry 60,000 with equity 500 sends a reduce-only IOC sell of 20 at 60,000 against a bid of 20: notional 1,200,000, fee ceil(600) = 600, equity after 500 - 600 = -100: `TakerFails`, status 7, `filled` 0, the position stays. With equity 600 the fill passes (equity 0, flat) and ends with 20 filled. (d) `min_size` 10, seat long 3: a reduce-only sell of 10 is clipped to 3, which is the whole position, so it fills 3; a reduce-only sell of 2 against a long 3 is `SizeTooSmall` 34 (a part close below the minimum).

**V5 Isolated versus cross.** Seat with a free inline slot buys 40 IOC at 60,000 against an ask of 40. Isolated, `isolated_fund` 500,000: notional 2,400,000, initial margin 480,000, fee 1,200, required 481,200 at most 500,000: accepted; the bucket ends at 500,000 - 1,200 = 498,800, cross collateral falls by 500,000. With `isolated_fund` 480,000: 480,000 < 481,200, `InsufficientMargin` 24. With 0 and an empty bucket: `IsolatedBucketShort` 191. With `margin_mode` 0 and `isolated_fund` 1: `InvalidOrderFlags` 33. Cross: the same order passes if cross equity is at least 481,200 and the bucket is untouched. A seat with four inline slots in use sends `margin_mode` 1 for a fifth market: `IsolatedNeedsInlineSlot` 229. A seat holding a cross position in the market that sends `margin_mode` 1: `MarginModeLocked` 190. **Idle cash:** isolated `isolated_fund` 500,000 with an IOC buy into an empty ask side: nothing fills, the order is cancelled (status 3), and the 500,000 returns to cross collateral in the same call; the slot's mode clears. With gate bit 4 clear, a reduce-only sell on an existing isolated long is accepted.

**V6 Attached exits.** Effective minimum lowered to 300,000 for this vector. Limit buy 20 at 60,000 with a take profit (share 6,000 bps, trigger 63,000) and a stop loss (share 10,000, trigger 57,000): each trigger on the right side of 60,000, within 80 percent of the mark, floor(20 * 6,000 / 10,000) = 12 at least 1. The order rests; two dormant records, `padding[0]` 2, `flags` bit 1. A seller then fills 8 lots: opening fill 8, the take profit arms floor(8 * 6,000 / 10,000) = floor(4.8) = 4, the stop loss arms 8. The remaining 12 lots are 720,000, above the lowered minimum, so the order stays. The owner cancels the remaining 12: both records are bound, so none is released and `exit_count` stays 2. Had the order been cancelled before any fill, both dormant records would be released, `exit_count` 0. A take profit pair 6,000 and 5,000 bps sums to 11,000 above 10,000: `ExitInvalid` 203, nothing stored.

**V7 Capacity of a claim (positions reserve two exit slots).** Page free slots 66, reserve 64 (`free - reserve` = 2). (a) A seat with no position in the market, with a pool position needed (no inline slot free), sends a Limit buy with 2 exits: needed `P + E` = 3 + max(0, 2 - 2) = 3 > 2: `PoolReserveOnly` 84, nothing written. With `free - reserve` = 3 it passes, and the two exits cost nothing beyond the 3. (b) A seat holding the position with 0 members adds 2 exits: needed `E` = max(0, 2 - 2) - max(0, 0 - 2) = 0: accepted at any page fill. (c) A position with 2 members adds 2 exits: `E` = (4 - 2) - 0 = 2. (d) A position with 5 members adds 1: `E` = 4 - 3 = 1. (e) A new pool position with 4 exits needs 3 + 2 = 5. (f) A Limit buy that claims nothing (the seat already holds the slot) passes with gate bit 1 clear; with bit 1 clear an order in a market where the seat holds no slot, or with an exit, is `FeatureGateClosed` 194; a reduce-only order is not. (g) A new position adds nothing to the heap's `records` (A2), so heap room plays no part in its claim.

**V8 A closed session.** Market closed. A Limit buy: `SessionClosed` 192; in a reopening market `SessionReopening` 193; a cancel works in both, with every gate clear. Bids C 60 at 60,020 (C flat) and B 60 at 60,010 (B short 100); A, long 100, sends a reduce-only IOC sell of 60 at 60,000. C first: its bid would take C to long 60 (absolute base grows), so C is removed as a failing maker (reason 10), no fill, one step. B: fill 60 at 60,010, B to short 40, A to 40. `filled` 60.

**V9 Funding stale.** `funding_due` 1,000,000. At `now` 1,000,899 an exposure-adding order is accepted; at 1,000,900 (`funding_due + 900`) it is `FundingStale` 276. A reduce-only order and a cancel are accepted at any time. At 1,000,900 an incoming reduce-only sell of 10 meets a flat maker's resting bid of 10: filling would grow the maker's base from 0 to 10, so the maker is removed (reason 10) and no fill occurs.

**V10 Shared-budget clip.** A flat house seat with equity 400,000 and no other exposure has a shared bid of 50 at 60,000 (not counted in `open_bid_lots`; no P24). A taker sells 50. Strict initial margin: 12,000 per lot (20 percent of 60,000), so q * 12,000 <= 400,000 gives q = 33 (396,000; 34 lots is 408,000). The fill is 33, the remaining 17 are removed (reason 12), `shared_count` falls by 1. With equity 11,999 the clip is 0: the order is removed (reason 7), no fill, no tape entry, the taker goes on to the next maker.

**V10b Shared clip bounded by the candidate.** Short 10 at mark 100, equity 100, `im_bps` 2,000, no other orders: a buy of q lots is feasible exactly for q from 5 to 15 (initial margin 0.2 * 100 * |10 - q| <= 100). The seat's shared bid has 10 remaining. A taker sells 2: candidate `c` = 2, no feasible `s` at or below 2, so `s` = 0 and the order is removed (reason 7); a not-riskier exit does not rescue it (strict rule). A taker selling 7: `s` = 7, position short 3, margin 60 <= 100, filled; the remaining 3 are removed (reason 12). A shared maker long 100 with `position_cap` 100 whose fill would reach 101 fails (`MakerFails`).

**V11 Self-trade, dust and counts.** Seat S rests an ask of 30 at 60,000 and then buys 30 at 60,000: the resting ask is removed (reason 4, one step), no fill, no fee, and the buy rests (1,800,000, status 2). A maker ask of 30 at 60,000 (1,800,000) filled for 20 leaves 10 (600,000, below 1,000,000): the settlement subtracts 20 lots, the finalizer removes the 10 through `release_order` (reason 11), the open order count goes from 1 to 0 once and `open_ask_lots` from 30 to 0; the taker's 20 lots stand. A maker with two asks, one filled in full: the count goes from 2 to 1, the hook is called once, `release_order` is not called for it. A seat with two orders of 30 and 30, the first filled for 30: count 2 to 1, not 0.

**V12 Minimum notional.** SOL with mark 57,560 and tick 10: 17 lots at 57,560 is 978,520 (below 1,000,000), 18 lots is 1,036,080. A Limit buy of 17 at 57,560: `NotionalTooSmall` 36; a PostOnly of 17: `BelowMinResting` 197 (as built `NotionalTooSmall` 36, R2); 18: accepted. A reduce-only order of 5 lots against a position of 5 is accepted at any notional. A price of 0 on any order type, a Market order included: `PriceOffTick` 35.

**V13 The house maker's refresh without a batch call.** 11 markets, 3 levels per side, 6 resting orders per market, 66 in all: per market 1 `cancel_all_v4` and 6 `place_order_v4`, so 7 transactions per market and 77 per full refresh; with 2 levels per side 4 places + 1 cancel = 5 per market, 55 per full refresh and 44 shared orders under the 56 limit. 66 shared orders would exceed `SHARED_MAX_ORDERS` by 10: the 57th shared order is `SharedBudgetExceeded` 200.

**V14 Wire sizes.** `place_order_v4` with no exit: 120 bytes; with 8: 504. Message with a budget (keys 29): 1,181 bytes; without a budget (keys 28): 1,148 (no exit), 1,196 (one exit, data 168), 1,293 (three exits, data 264), 1,533 (eight exits). `cancel_order_v4` 65, `cancel_all_v4` 58, `vault_cancel_v4` 66, `sync_view_v4` 59, `open_trader_v4` 136, `open_trader_signed_v4` 144, `set_order_keys_v4` 136, `set_order_keys_signed_v4` 148, `set_seat_access_v4` 49, `set_market_access_v4` 10.

**V15 Insurance seat as the taker.** Backstop seat 1 (the insurance seat) is the taker of a reduce-only IOC with no realized PnL; fee 10; insurance share 2,500 bps. Insurance collateral starts at 100. The fee split is floor(10 * 2,500 / 10,000) = 2 to the insurance seat and 8 to the fee seat (seat 0). Merged by seat index: seat 1 pays 10 and receives 2 and ends at 100 - 10 + 2 = **92**; seat 0 ends +8; the debits and credits of the fill sum to zero. A sequence that computes the insurance credit from the old seat and then stores the taker copy would end at 90 and destroy 2. An order of seat 1 of type Limit or PostOnly is `InvalidOrderFlags` 33.

**V16 Stop entry is storage only.** Mark 60,000, asks resting at 60,000 and 60,010. A stop buy (`entry_kind` 1, `order_type` 3, `stop_price` 63,000, `price` 63,010, size 10): the call stores the entry and returns status 11 with `order_seq` 0, no fill, no book change, `records` + 1, although the asks would cross a plain order at 63,010. A stop buy with `stop_price` 59,000 (already crossed): `StopEntryInvalid` 189. A stop entry with `reduce_only` 1: 189. PostOnly stop: `InvalidOrderFlags` 33.

**V17 Sequences of parents that do not rest.** `next_order_seq` 41. An IOC buy of 10 with 2 exits fills 10 and does not rest: it owns sequence 41, its exits bind to `parent_seq` 41 at the opening fill, the parent is removed (reason 15, hook once), `next_order_seq` becomes 42. A second IOC parent owns 42; neither collides with each other or with 0. An IOC parent with exits that fills nothing creates no records.

**V18 A Market order's bound.** Asks of 10 at 60,000 and 10 at 60,020. A Market buy of 20 with `price` 60,010: it takes the 10 at 60,000, stops before 60,020 (not accepted by its bound even though inside the band), status 3, `cancelled` 10. The same with `price` 0: `PriceOffTick` 35.

**V19 Status 6 keeps the key.** A PostOnly buy at 60,010 against a best ask of 60,010 with `replacement` R: status 6, the view's keys now include R in place of the signer, the result row is written, no sequence is consumed, a staged `isolated_fund` is not applied. With `replacement` zero: `InvalidOrderKey` and nothing changes.

**V20 A blocked maker.** A blocked flat seat's resting ordinary ask of 10: a buyer arrives, the order is removed (reason 14), no fill, one step, and the buyer goes on to the next maker.

**V21 Budgets.** 19 seats each holding 56 positions (55 outside the market): first touches cost 55 each; the taker plus 17 makers is 18 * 55 = 990 <= 1,024; the 19th seat would make 1,045 > 1,024, so matching stops before that maker with status 8. With `max_heap_ops` 16 and `max_visits` 128, the taker (8 own exits) and a first maker with 8 exits always fit; `set_root_v4` with `max_heap_ops` 15 or `max_visits` 127 is `SettingOutOfRange` 311.

**V22 Cancel without a feature or an upgrade.** `core4` clear, exchange paused, market closed, `price_feed` and risk pages omitted, the view at schema 0: `cancel_order_v4` and `cancel_all_v4` succeed and release the orders; under NWM4 they return 218.

**V23 Blocked seats cannot close.** A blocked, empty seat calls `close_trader_v4`: `SeatBlocked` 90. After the admin unblocks it, close succeeds.

---

## 15. Conflicts with sibling files, and where this file stands

| Item | Other position | This file | Rule applied |
| --- | --- | --- | --- |
| Invite list on the live market | File 06 7.5: maker list ignored from activation; taker list kept. Product wish: stays invite-only until the gate opens | follows 06; invite-only until activation, then every `_v4` call refused until `core4`; anyone can rest after that, protected as 3.10 lists | owning file (06) wins |
| Common arguments (file 01 12.1: 49 bytes with `market_id`) | all order-key calls carry `market_id` | the same 49 bytes | none |
| Hook per removal (file 01 D5 c) | called by the single removal function | still called once per order; the walk is grouped by position | compatible |
| Pool admission (file 01 3.5, 6.6 P1) | no per-seat limit; a claim is checked against the page reserve | no 314 or 315 in this file; sidecar bytes 116 to 119 reserved | file 01 owns |
| Heap count (file 01 6.6, 7.4, 9.3) | `records` counts exit records only; no open is refused for heap room, and the heap holds two entries per ledger seat | the same (0.4 A2) | file 01 owns; they agree |
| Backstop order type (file 02 10.5, 11) | offered a Limit order | refused: seat 1 never rests (3.9) | this file |
| `NoDestination` status (file 02 10.3) | 10 | 10 (9 is `LiquidatorSlotsFull`) | agree |
| Liquidation and backstop heap (file 02 11) | each names the heap (w) and the home page of the market | the same (3.7) | agree |
| View upgrade U5 (file 06 8) | cancels, `cancel_all_v4`, `vault_cancel_v4`, `set_order_keys_v4` and `set_order_keys_signed_v4` accept schema 0 on the prefix | the same | agree |
| `set_order_keys` and the sidecar | not read | not read | agree |
| `results_written` (file 06 8) | u64 | u64, all eight bytes kept | agree |
| Reduce-only | live: matches and never rests; `InvalidOrderFlags` with post-only | kept as live | none |
| README 5 "largest `W` anywhere is 18" | `fire_triggers_v4`, `liquidate_range_v4`, `backstop_reduce_v4` | `place_order_v4` also 18 | agree |

---

## 16. Open points

1. **Pilot protection without an allowlist.** Met by 3.10. Recommendation: confirm the launch values (custody cap, heap size 587, position bound 293) before `core4` opens, and open `new_claims` after `core4`.
2. **Heap count includes reserved exit slots (0.4 A2).** File 01 states it (6.6 P1, 7.4, 9.1). Recommendation: none; the bound of 3.10 item 5 follows from it, and the operator grows the heap before the custody cap is raised.
3. **Oversize messages.** A call with two or more exits (1,245 bytes and up, 3.2) needs the rollup to accept messages over 1,232 bytes (measured on the local rollup only). Recommendation: confirm on the hosted rollup before launch. If it does not, the guarantee that a position holder can attach a take profit and a stop loss is kept by `set_trigger_v4` (909 bytes), and `exits_len` on an order is limited to 1. As built, the SDK splits the list to fit the packet it is sent in (3.2 as built), so a client that sends to the base chain is never refused for size; a rollup transaction with all eight is about 1,517 bytes, to confirm on the hosted rollup.
4. **Stop entry expiry.** Both the trigger expiry and `order_expiry` come from `expiry`; zero means none for both. Recommendation: confirm with file 01 that a zero trigger expiry is valid; if not, require `expiry` non-zero for `entry_kind` 1.
5. **Isolated margin shortfall error.** A fund too small for the order is `InsufficientMargin` 24, and 191 is kept for an empty bucket with no fund (file 02 4.1). Recommendation: file 02 confirms.
6. **`release_empty_seats_v4` at 2,048 seats per call** is about 819,200 units by estimate (58 percent of 1.4 million). Recommendation: measure; lower the constant to 1,024 if over 700,000. Measured 576,290: the constant stays.
7. **Quoting load of the house maker and the vault bot.** 77 transactions per full refresh at 11 markets and 3 levels per side (V13), each a single-writer slot. Recommendation: measure a resting-only place; if the sustained rate is too high, quote 2 levels per side and refresh only markets whose mark moved; revisit a batch call only on a measured need.
8. **Floors in `set_root_v4` (file 06).** `max_heap_ops >= 16` and `max_visits >= 128` (3.6 step 2); file 06 4.2 adopts them.
9. **Compute and heap of the apply step.** The 950,000 of a worst place and the 22,432 bytes of scratch are estimates; measure the parser, the account wrappers, the staging, the fee-credit merge, a worst match of 32 fills and the all-release passes (README 8.2). As built, measured (README 5.1): 16 fills of makers at twelve positions, each the maker's last order on the market, took 1,367,183 units, and ran out of compute once the loss bounds were built, so a next-layout call makes at most 15 steps (`NEXT_LAYOUT_MAX_STEPS`); the scratch high water is not measured.
