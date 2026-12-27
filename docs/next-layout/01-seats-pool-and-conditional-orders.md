# NWX4 part 1: seats, the slot pool and conditional orders

Purpose. This part fixes what a seat is across turnover (the Seat, its sidecar row, the allocation identity), where every position beyond the four inline ones and every conditional record lives (the pool pages, one home page per seat), and how conditional records are stored, armed, fired and removed (the per-market trigger heap). Capacity follows use: a seat that holds nothing holds no pool slot and no heap entry. The guarantees that hold for any mix of seats on one page are exactly these: a market slot is admitted only together with the two protection places it needs (a take profit place and a stop loss place, on its home page and in the market heap), so a seat that holds a position can always attach one take profit and one stop loss; and no mandatory operation (fill, armed exit, reduction, cancel, withdraw) ever needs a slot that is not already its own. Everything beyond the two places is best effort and is refused with a clear error when the page or the heap is full (9).

Marks used on every number: (code) a value read from the source, with `file:line` relative to the repository root; (derived) arithmetic shown; (measured) a measurement; (proposed) a choice made here. A (proposed) compute figure is an estimate and is listed in the open points for measurement.

---

## 0. Depends on

| # | From | Exact need |
| --- | --- | --- |
| D1 | Common conventions (3.0) | Every NWX4 account starts with the 16-byte `Header`: `tag[8]`, `ready u8` (8), `market_id u8` (9), `bump u8` (10), `schema u8` (11), `aux u32` (12). `aux` carries the page id of a pool page. Schema 1 is checked on load; the length rules are in the account sections. All integers little-endian. |
| D2 | Root4 (file 06, 4.2) | Fields: `home_pages u8` (8, never changed), `exit_limit_max u8` (**63**: see 6.4), `max_heap_ops u8` (**64**, settable **16** to 64: see 7.6), `max_page_slots u32` (32,768), `pool_reserve u32` (64). Offset 92 (four bytes) is reserved zero and unused. Gate bits `core4` (0), `new_claims` (1), `attached_exits` (2), `stop_entries` (3) with the meaning of the gate table in file 06 3.2 (as built bit 3 is `new_funding` and there is no stop entry and no `stop_entries` bit, file 07 3.4.2): clear `new_claims` stops every claim of a market slot but a liquidation takeover's (13.1) and never stops a cancel, reduce, fire, reap, withdraw, release or liquidation. `core4` can be cleared after activation (file 06 3.2): that stops admission and never stops an exit. |
| D3 | Market extension (3.5; the markets part, file 05) | `exit_limit u8` at extension offset 18, meaning fixed here: **the most live and dormant exits one position may carry** (a stop entry and the protection placeholders are counted apart), `2..=exit_limit_max`. The default is 8. A change of `exit_limit` applies to later attaches only; a list that already holds more is kept and may only shrink. The extension also gives `session` and the usable-mark purpose table. |
| D4 | Risk rows (3.6; markets part) | The single reader of a market's row, and the purposes `valuation_mark`, `exit_fire` (reduce only, allowed only in an OPEN or a REOPENING session with a fresh healthy mark: file 05 7.6) and `entry_fire` (open session only). I call them by name; their definition is that part's. |
| D5 | Orders and matching (the order part) | (a) `Order.flags` bit 1 `ATTACHED` and `padding[0]` = number of exits attached at placement; (b) the order's sequence `u64`; (c) one hook, `on_order_terminal(seat, order_seq, reason)`, called exactly once by **every** path that ends an order: a cancel, an expiry, an eviction, a self-match, a liquidation release, a fire refusal AND a full fill (the full fill closes the slot directly today, code `crates/engine/src/orders.rs:443-469`, and its lots are already subtracted, so it must not call the lot-subtracting `release_order`, code `crates/engine/src/book.rs:151-193`, a second time); the hook runs after the path's own lot accounting and never touches lots; (d) a per-fill preflight and commit loop (code `crates/engine/src/orders.rs:586-704`) that calls the staging of section 14; (e) the order of work: validate, match, then apply (14.2). |
| D6 | Money and liquidation (file 02) | Bucket money fields as in 3.3 (cash i64 at bucket offset 0, `mode` at 17, `exit_count` at 16), isolated margin is **inline only** (overflow bodies are cross margin, bytes 40..48 and 75 reserved), a cross order claims a free inline slot before an overflow position, `seat_is_empty` includes the money rules (collateral, spot and bucket cash zero), slots of seat 1 are never released or retagged, a liquidation takeover that needs a slot on the liquidator and finds only the page's reserve left claims it privileged, so the reserve never blocks a liquidator's first reserve slot, and one seat holds at most one slot claimed from the reserve at a time (9.6), and the sidecar byte `cross_open` (3.3) is maintained at every zero crossing of a cross position. File 02 cites the sidecar row offsets and the 24-byte bucket stride of 3.3 by reference. `Order.flags` bit 2 `SHARED_BUDGET` is that file's; this part's bit 1 `ATTACHED` is separate. Bucket `cash` has **one writer**: the journal of file 02 5.2; the staging of section 14 never writes it. |
| D7 | Vault (file 04) | `take_seat(owner)` increments the sidecar `incarnation` (3.5). Sidecar `flags` bit 1 vault seat, bit 4 escrow seat; either bit makes the seat never empty. I satisfy both. |
| D8 | Deposits (file 03) | `credit_view` is the one take-and-credit function (code `programs/noirwire-orderbook/src/instructions/trader.rs:541-570`); the take hook (3.5) runs inside it, so `deposit_v4` and `inbox_credit_v4` both get it. The daily seat limit is charged when a view opens. |
| D9 | Instruction preface | Discriminators, `ActiveOnly` gates, the fee payer counted in `W`, `W <= 37` (measured, local), signer rules for order-key calls (`expires_at i64`, `replacement Pubkey`, `client_order_id u64`, and a view carrying `owner_nonce` and the results). |
| D10 | Errors table (file 06, 12.3) | Numbers for the names of section 16: 316 for the one new name, the existing numbers for the rest. The names are the contract. |
| D11 | Migration (file 06, 7.1 and 7.4) | Writes the sidecar prefix (`capacity`, `rows_ready`), every row of 3.3 (including `cross_open`), the pages, the heaps and the converted records, using the functions of section 12. A converted position or record is admitted through the same placeholder rule of 6.6 (a market slot in use is written with its two placeholders), and the migration refuses when a page or a heap cannot hold them (it is resumable: the operator grows the account and resumes). Starts every heap's `next_tie` at `TIE_NEW_BASE` = 2^50 (7.2); a converted record carries the tie packed by file 06 7.4, below 2^50. |

---

## 1. Constants (section 2 of the layout, the ones this part owns)

| Constant | NWX3 | NWX4 | Source |
| --- | --- | --- | --- |
| `SEAT_SLOTS` (inline) | 4 | 4 | (code) `crates/engine/src/state.rs:53` |
| Seat size | 304 | 304 | (code) `crates/engine/src/state.rs:877` |
| Overflow positions per seat | 0 | up to 52 = 56 - 4 by the format; as built 8, so `MAX_POSITIONS` = 12 markets per seat (4.1) | (derived); (code) `crates/engine/src/overflow.rs:24-25` |
| `MAX_OPEN_ORDERS` | 32 | 32 per seat per market | (code) `crates/engine/src/state.rs:12` |
| `MAX_FILLS` | 32 | 32 | (code) `crates/engine/src/state.rs:14` |
| `GENERATION_MAX` (inline, 24 bits) | 0x00FF_FFFF | 0x00FF_FFFF | (code) `crates/engine/src/state.rs:187` |
| `MAX_OPEN_INTEREST_CAP` (lots) | 2^24 | 2^17 = `OI_CAP_CEILING` of file 02 0.1 | (code) `crates/engine/src/state.rs:85`; `position_cap` is checked against it at `state.rs:684` |
| Pool slot / header / body / page header | n/a | 128 / 16 / 112 / 48 | (code) `crates/engine/src/pool.rs:10-15` |
| `HOME_PAGES` | n/a | 8, fixed for the life of the layout | (proposed) |
| `MAX_TX_PAGES` | n/a | 8 = `HOME_PAGES` | (derived) |
| `POOL_RESERVE` | n/a | 64 slots per page that no unprivileged claim may use (the pool's own rule) | (proposed) |
| `PROTECT_PLACES` | n/a | 2 per market slot in use: one take profit place (kind 1) and one stop loss place (kind 2), each a real pool slot and one heap place, claimed together with the market slot | (proposed) |
| `POOL_PAGE_SLOTS_LAUNCH` | n/a | 4,400 slots per page (55 growth calls), grown by the operator as use grows (9.5) | (proposed) |
| `MAX_PAGE_SLOTS` | n/a | 32,768 per page (format maximum 81,919) | (proposed); 16 + 48 + 128 * 32,768 = 4,194,368 bytes, 4,194,432 with the 64-byte tail of section 4 (derived) |
| `EXIT_LIMIT_DEFAULT` / `EXIT_LIMIT_MIN` / `EXIT_LIMIT_MAX` | 2 records per seat | 8 / 2 / 63 exits per position (plus at most one stop entry and at most two placeholders) | (proposed) |
| `STOP_PER_POSITION` | n/a | 1 | (proposed) |
| `ATTACH_MAX_PER_CALL` (exits one order carries) | n/a | 8 | (proposed) |
| `MAX_LIST` (nodes of one position's list) | n/a | `EXIT_LIMIT_MAX + 1 + PROTECT_PLACES` = 66 | (derived) |
| Heap regions | 3 (above, below, time) | 5 (exit above, exit below, stop above, stop below, retry) | (proposed); NWX3 `crates/engine/src/triggers.rs:60-90` |
| Heap entry / entry id / region id | n/a | 32 bytes / u32 / u32 | (proposed) |
| `TIE_NEW_BASE` (first `next_tie` of every heap) | n/a | 2^50 = 1,125,899,906,842,624 | (derived) file 06 7.4: converted ties are below 2^50 |
| `HEAP_CAP_INITIAL` / `HEAP_CAP_MAX` | n/a | at least 512 (provisioned 587) / 8,192 entries, so at most 4,096 market slots in use per market (9.3) | (proposed); as built 195 at creation and `HEAP_MAX_ENTRIES` 68,991 (352 growth steps), two entries a seat of the largest ledger, 34,492 seats (7.4) |
| `HEAP_GROW_UNIT` | n/a | 196 entries per growth call = floor(10,240 / 52) | (derived) |
| `MAX_HEAP_OPS` | n/a | 64 heap inserts or removals per transaction (`Root4.max_heap_ops`, settable 16 to 64) | (proposed) |
| `MAX_LIST_VISITS` | n/a | 512 list nodes read per transaction, charged per distinct position list (14.2) | (proposed) |
| `REAP_PER_CALL` | n/a | 32 records | (proposed) |
| `STALE_POPS_PER_PASS` | n/a | 8 | (proposed) |
| `PROMOTE_PER_PASS` | n/a | 4 (a due retry record whose trigger is no longer crossed goes back to its region) | (code) `crates/engine/src/exits.rs` |
| `MAX_FIRES_PER_PASS` | 4 | 4 | (code) `crates/engine/src/triggers/fire.rs:21` |
| `TRIGGER_MAX_STEPS` | 16 | 16 | (code) `crates/engine/src/triggers/fire.rs:25` |
| `FIRED_ORDER_STEPS` | n/a | 10 fills and removals for an order a fire places; under a stop it walks past nothing, a resting order it could only grow is removed as a step (12.4) | (code) `crates/engine/src/exits.rs` |
| `TRIGGER_RETRY_SECONDS` | 10 | 10 | (code) `programs/noirwire-orderbook/src/state.rs:44` |
| `SWEEP_TRIGGER_SLOTS_PER_CALL`, the NWX3 fairness cursor `FAIR_WINDOW` | 2,048 / 64 | removed; replaced by the two lanes of 12.4 | (code) `programs/noirwire-orderbook/src/state.rs:42`, `crates/engine/src/triggers.rs` |
| `GROWTH_STEP` | 10,240 | 10,240 bytes per grow call, at most one step per call | (code) `programs/noirwire-orderbook/src/state.rs:55`, `programs/noirwire-orderbook/src/ephemeral.rs:73-92` |
| Journal entry | 312 | 344 (file 02 0.1, `JOURNAL_ENTRY_LEN`) | (code) `crates/engine/src/journal.rs:18` for 312 |
| Unit costs for bounds | n/a | `RESOLVE` 450, `CLAIM` 700, `RELEASE` 700, `HEAP_OP` 4,000 compute units | (proposed, to measure) |

---

## 2. The Seat (unchanged, 304 bytes)

No byte of the Seat changes size or offset. Offsets (code `crates/engine/src/state.rs:119-183`): owner 0 (32), version 32 (8), collateral 40 (8), spot 48 (4 * 16), maker mask 112, generation_ext 113..119, taker mask 120, generation_ext_top 121, reserved 122..123 (zero; as built 122 is `overflow_count` and 123 is `isolated`, bit `k` set when inline slot `k` is held in isolated margin, file 02 4.9), seat_epoch 124 (4), perp 128 (4 * 40), slot_markets 288 (4), slot_orders 292 (4), status 296, blocked 297, generation_low 298 (2), next_free 300 (2), generation_high 302 (2). Total 304 (code `state.rs:877`). Market ids up to 55 fit the tag (id plus one, at most 56, a u8).

Changed meaning of two bytes only: byte 112 (maker mask) and byte 120 (taker mask) are dead. They are never read after activation, are zero on take and release, and the retirement scan zeroes them. The taker mask lives in the sidecar row (3.2).

As built, before the sidecar holds the taker mask, the next layout still reads both bytes, and each is one bit per market id 0 to 7, so no seat can be listed on a market of id 8 or more. On the next layout the access lists therefore apply only to ids 0 to 7: `set_seat_access_v4` refuses a list that names an id past 7 (`InvalidSettings`, file 07 10.5), and `set_market_access_v4` refuses switching a market's list on for an id of 8 or more (`AccessListUnavailable`, file 07 10.6). Neither byte is widened; the sidecar's taker mask replaces byte 120.

### 2.1 Two counters with separate jobs

| Counter | Where | Rises when | Used for |
| --- | --- | --- | --- |
| `seat_epoch` (the **key-revocation counter**) | Seat offset 124, u32 | an owner key reset (code `programs/noirwire-orderbook/src/instructions/trader.rs:215-230`, `crates/engine/src/seats.rs:592-601`); an inline slot generation reaching `GENERATION_MAX` (code `crates/engine/src/state.rs:369-380`); an overflow position generation reaching its maximum (6.5) | Kills conditional records created under an earlier value (`key_epoch`). It identifies nothing else: no position, house entry or budget refers to it. |
| `incarnation` (the **allocation identity**) | sidecar row offset 112, u32 | each time a seat index is taken by a new owner (3.5). It is never decremented and survives release. | Binds everything that outlives a call to one occupancy of a seat index: overflow positions, house entries and maker budgets (and whatever file 04 binds the same way). |

A reference to `(seat, incarnation)` is valid only while `seat.status` is open and the sidecar `incarnation` equals the stored one. The check needs both because the incarnation of a released, not yet retaken seat still equals the old value.

A key reset therefore never orphans a live overflow position, a house flag or a budget.

**Reuse.** `carry_identity` (code `crates/engine/src/state.rs:341`) keeps `seat_epoch` and all twelve inline generation bytes across a release and a take, and the sidecar keeps `incarnation` the same way. No conditional record can outlive a release, because a seat is released only when its lists are empty (3.6), so neither counter protects a record across reuse: they carry on only for byte compatibility. Behaviour on reuse: `seat_epoch` continues from the old value; inline generations continue from the old values; `incarnation` rises by one at take.

---

## 3. Sidecar

### 3.1 Account

Seed `["sidecar"]`, tag `nwside__`, schema 1, read: program only, written by any instruction that touches a seat's overflow chain, buckets, counts, flags or taker mask. Created by the migration or the setup and extended with the ledger in the same `extend_ledger_v4` call (33 seats per call, 4,224 bytes of sidecar per call: 33 * 128, derived; `EXTEND_SEATS_PER_CALL` = 33, code `programs/noirwire-orderbook/src/state.rs:59`).

As built, before the migration and `extend_ledger_v4` exist, the sidecar is created only by the test seam `dev_sidecar_v4` (4.1, file 06 4.4), sized to the ledger's seats at that moment.

Length `96 + 128 * seats`. At 2,048 seats 262,240 bytes; at 34,492 seats (`MAX_SEATS`, code `programs/noirwire-orderbook/src/state.rs:35`) 4,415,072 bytes (derived). Rent at that size `(4,415,072 + 60) * 32` = 141,284,224 lamports (derived).

### 3.2 Prefix (after the 16-byte header)

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 16 | 4 | u32 | capacity: seats the account holds |
| 20 | 4 | u32 | rows_ready: rows initialised |
| 24 | 72 | | reserved, zero (to offset 96) |

As built, every call that names the sidecar refuses it with `WrongSize` unless its length is `96 + 128 * seats` for the ledger's seats and both `capacity` and `rows_ready` equal that count (`ready_sidecar`, `programs/noirwire-orderbook/src/pool.rs`). The call that marks the sidecar ready writes both, so the two agree with the length for every sidecar the program has made ready; the prefix check is a second reading of the same fact, which a later growth of the sidecar must keep true by rewriting both.

There is no commitment or reserve counter in the sidecar and no per-seat limit on pool slots: pool capacity is never promised to a seat that holds nothing (9).

Rows start at offset 96. The row of seat `s` is at `96 + 128 * s`. 96 and 128 are multiples of 8, so every u64 below is at a multiple of 8 when the account data is 8-aligned. Rows are nevertheless read and written through byte codecs, never by reference cast.

### 3.3 Row (128 bytes)

A handle in a row or body is 8 bytes: `slot u32` then `generation u32`. **`slot` is the pool index plus one; zero means none.** A zero-filled row therefore has null handles; the null is `(0, 0)` and any other pair with `slot = 0` is `SchemaUnknown`. The engine's own encoding is the raw index (code `crates/engine/src/pool.rs:142-164`: index 0 with generation 0 is all zero bytes); the contract stores `index + 1`, and the one adapter is `to_stored(index, generation) = (index + 1, generation)` and `from_stored(0, 0) = none`, `from_stored(0, g != 0) = SchemaUnknown`, `from_stored(s, g) = (s - 1, g)`. Every writer and reader of a handle, the heap entry and the migration go through it (test: index 0 generation 0 round-trips through a row, a body, a heap entry and the migration without ever reading as null). The page is never stored: it is the seat's home page (8.1).

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 24 * i, i in 0..4 | 24 | bucket | one per inline slot `i` |
| 96 | 8 | handle | overflow_head: first overflow position |
| 104 | 8 | u64 | taker_mask: bit `m` set means the seat may take in market `m` when that market's taker list is on |
| 112 | 4 | u32 | incarnation |
| 116 | 4 | | reserved, zero |
| 120 | 1 | u8 | overflow_count: overflow positions, at most 52 |
| 121 | 1 | u8 | shared_count: live shared-budget orders of the seat, all markets (meaning: the money part) |
| 122 | 1 | u8 | flags (below) |
| 123 | 1 | u8 | cross_open: number of cross positions of the seat with `base != 0`, inline and overflow; the money part's flat-debt test reads it (file 02 10.7). Written at every zero crossing of a cross position's base (a fill, a takeover, the migration), in the same step that writes the position |
| 124 | 4 | | reserved, zero |

Total (derived): 4 * 24 + 8 + 8 + 4 + 4 + 1 + 1 + 1 + 1 + 4 = 128.

Bucket (24 bytes):

| Bucket offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | i64 | cash: isolated cash (money part, file 02) |
| 8 | 8 | handle | exit_head: first member of the inline position's list |
| 16 | 1 | u8 | exit_count: **real** members of the list, exits and stop entry together (placeholders are not counted) |
| 17 | 1 | u8 | mode: 0 cross, 1 isolated |
| 18 | 1 | u8 | bflags: bit 0 `has_stop` |
| 19 | 1 | u8 | held: bit 0 the take profit place is a placeholder, bit 1 the stop loss place is a placeholder (6.6 P1 to P7) |
| 20 | 4 | | reserved, zero |

A bucket belongs to the market named by the seat's `slot_markets[i] - 1`. The bucket of a slot that is not in use (3.6) and holds no placeholder is all zero.

`flags`: bit 0 house seat; bit 1 vault seat; bit 2 shared budget enabled; bit 3 reserved (unused); bit 4 escrow seat. **Only seat 1 is pinned** (its position slots are never released, reaped or retagged: 3.6); a house seat other than seat 1 is an ordinary seat for pinning and may resign. Meanings of the bits belong to the parts that set them.

This table and the bucket table are the only definition of the sidecar row. Files 02, 04 and 06 cite `incarnation` (112), `shared_count` (121), `flags` (122), `cross_open` (123), `taker_mask` (104) and the bucket stride (24) by reference to it, and inside a bucket `cash` (0), `exit_count` (16) and `mode` (17).

### 3.4 Sizes at launch

(derived) 8 pages of 4,400 slots are provisioned at launch (4,506,624 bytes with the tails, 4). They are not divided among seats: the slots are taken by use, a seat in 2,048 holding four inline market slots with their places (6.6) costs 8 slots, two places each, and a seat holding the eight overflow positions of 4.1 item 1 in addition costs 8 * 3 = 24 more, a body and two places each (9.4).

### 3.5 Take and release (where a seat is taken and released)

**Take sites** (every site that calls `take_seat`, code `crates/engine/src/seats.rs:119`):

1. `credit_view` (code `programs/noirwire-orderbook/src/instructions/trader.rs:541-570`, take at line 557), called by `deposit_v4` and `inbox_credit_v4` when the view holds no seat and the credit is collateral of at least `min_seat_deposit`.
2. `set_seat_access_v4` when the seat is not yet taken and the access is not empty (code `programs/noirwire-orderbook/src/instructions/access.rs:143`).
3. `open_reserved_seat` for seats 0 and 1 at setup or migration (code `programs/noirwire-orderbook/src/instructions/setup.rs:128`); `vault_init_v4` for the vault and escrow seats.

Every take site lists the sidecar writable. After `take_seat` returns `i`, in the same instruction:

1. Read the row of `i`. It must be all zero except `incarnation` (else `SidecarMismatch`).
2. `incarnation = incarnation + 1`, checked (overflow is refused with `SeatIncarnationRetired`; it cannot be reached because a release never relists an index with `incarnation = u32::MAX`).

A take needs no page and no heap and reserves nothing: a seat holds capacity only from the moment it holds a market slot (6.6 P1).

**Release sites** (the callers of `release_seat`, code `crates/engine/src/seats.rs:149`): `debit_view` after a withdrawal (code `programs/noirwire-orderbook/src/instructions/trader.rs:775`, through `release_if_empty`), `close_trader_v4` (`close_seat`, line 365), and `release_empty_seats_v4` (blind, `RELEASE_SEATS_PER_CALL` 2,048, code `programs/noirwire-orderbook/src/state.rs:40`). **Every release site lists the sidecar writable** (the withdrawal and `close_trader_v4` lists in file 02 and file 07 carry it). Before the engine release, the seat must satisfy `holds_nothing_v4` (3.6); `release_if_empty` additionally requires not `is_pinned_v4`. After the engine release:

1. Zero the row except `incarnation` (kept).
2. If `incarnation == u32::MAX` the index is **not** put back on the free list.

As built (exits and their places only; no cash bucket, budget or incarnation step exists yet), the next layout has three release sites (the third, `release_empty_seats_v4`, is in file 07 10.4), and each gives a seat back only when no inline slot of its row lists an exit or holds a placeholder (`exit_count != 0` or `held != 0`, read through `exit_slots_of`) and Seat byte 122 counts no overflow position (`holds_nothing`), which it does while an overflow body lists an exit or holds a placeholder (3.6):

- **Withdrawal** (`debit_view`, through `release_if_empty_listing`): `withdraw_v4` and `withdraw_by_key_v4` name the sidecar among their fixed accounts, after the ledger (file 02 11 as built), read only, or writable when the call names pool pages. Once the pool is on, every withdrawal reads the seat's row from it, with or without pool pages, so a withdrawal that empties a seat whose row lists nothing gives the seat back, and one whose row lists an exit or a placeholder keeps it. While the pool is off the sidecar is not read and need not exist, no exit can exist, and the seat is released as before.
- **`close_trader_v4`** (through `close_seat_listing`): the call names the root record and the sidecar, read only, after the accounts of `close_trader` (file 07 10.2); once the pool is on, a seat whose row lists an exit or a placeholder is refused with `SeatNotEmpty` and changes nothing. While the pool is off the sidecar is not read and need not exist. Since the release writes no row as built, "every release site lists the sidecar writable" above does not hold yet: the withdrawal and `close_trader_v4` name it read only unless a withdrawal names pool pages, and `release_empty_seats_v4` names it writable and writes nothing to it.

`release_empty_seats` runs under the current layout only; the next layout has no blind sweep. The row is not zeroed at release and no incarnation is kept: nothing in the row can outlive the seat's last exit, since the release waits for that exit to be cancelled, fired or reaped.

### 3.6 Emptiness

Slot in use (inline slot `i` of a seat with row `r`): `slot_markets[i] != 0` and one of: the slot is not empty by the NWX3 test (position, quote, open lots or order count non-zero, code `crates/engine/src/state.rs:254`); `r.bucket[i].exit_count != 0`; `r.bucket[i].cash != 0`; the seat is seat 1. A slot that is not in use and has `held = 0` may be retagged (`claim_slot`, code `crates/engine/src/state.rs:427`, now tests "not in use and no placeholder"), and a retagged slot starts with an all-zero bucket.

**Husk.** A slot that is no longer in use but still holds a placeholder (an inline slot with `held != 0`, an overflow position with `held != 0`) is a husk. Its placeholders are released at the end of any call that ended its last use and names the seat's home page (the heap is not needed: a placeholder has no heap entry, 6.4a), and otherwise by the next call that settles the seat with that page named, `reap_exits_v4` (anyone) among them. A call that names the sidecar without the seat's home page, which a call on the caller's own seat may do (4.1 item 3), leaves the husk and is not refused for it (`crates/engine/tests/exits.rs`, `a_call_that_names_no_home_page_leaves_a_husks_places_to_the_next_call_that_does`). A husk cannot be retagged (the claim takes another slot or goes to the pool), and it keeps its seat from release (3.5 as built).

`holds_nothing_v4(seat, row)`: seat open; `collateral == 0`; every spot balance zero; no inline slot in use and none holding a placeholder; `overflow_count == 0`; `shared_count == 0`; `cross_open == 0`; no flag bit 0, 1 or 4. This replaces `holds_nothing` (code `crates/engine/src/state.rs:473`) at every release.

`is_pinned_v4(seat, row)`: `row.taker_mask != 0` or `seat.blocked != 0`. This replaces `is_pinned` (code `crates/engine/src/state.rs:481`) in `release_if_empty` (automatic release). The owner leaving (`close_seat`) still releases a pinned seat, as in NWX3.

A maker budget is **not** part of emptiness: it binds `(seat, incarnation)`. A seat with `shared_count == 0` is released even while flag bit 2 is set; release clears the row, and the budget account becomes an orphan: `close_budget_v4` accepts an orphan when the seat is not open OR the incarnation differs, and clears `flags` bit 2 only when both `(seat, incarnation)` equal the sidecar's (a successor's flag is never cleared by an orphan close). A budget with `shared_count > 0` forbids release because the live shared orders make the seat not empty.

A flat slot with a waiting stop entry, a flat slot with isolated cash and a flat slot with unreaped records are all in use. They can be neither retagged nor released.

As built (exits on inline slots and on overflow positions): an inline slot whose bucket lists an exit is a husk once its position is flat and it holds no order, as is one that holds only placeholders until they are released (above). `Seat::claim_slot` (through `Tx::claim_slot`, which reads the bucket counts from the sidecar) never retags it: a new market takes an untagged slot or an empty slot that lists nothing, and otherwise goes to the pool (an overflow position) or fails as it does when every slot is in use. Its own market still finds it, since a claim looks for the slot tagged with the market first. The husk is undone by `cancel_trigger_v4` (the owner), by `reap_exits_v4` (anyone, 12.6), or by a fire pass that pops the record as stale. A liquidation takeover does not undo it: it names no heap, so it cannot release a record, and a liquidator's husk on another market costs it that slot (the takeover goes to the pool, or is `LiquidatorSlotsFull`). The keeper therefore reaps its own seat beside each sweep: with the pool on and all four of its inline slots tagged, one `reap_exits_v4` for each market with a heap whose slot it holds flat with no order and, while its seat keeps a position in the pool, for each market with a heap it holds no inline slot for (its view does not say which markets those are), all in one transaction while eight fit (`ops/keeper-layout.ts`, `ownReaps`, `reapTransactions`); nothing when no slot can list such an exit. The reaps are started and not waited for (`ops/upkeep.ts`, `startReaps`), so a reap that fails or never answers neither stops nor delays a liquidation. Beside them the keeper walks every other seat and market with a heap, eight pairs a sweep in one transaction, one sweep's step at a time (`nextReaps`): it cannot read who lists an exit, and a reap that finds nothing changes nothing. For release, emptiness is the NWX3 test (`holds_nothing`) plus no inline slot listing an exit (3.5).

As built, a position's exits end with it. A position ends when an order closes it to flat or flips it, when a liquidation closes it or takes it over, or when a fire closes it; each of these raises the generation of its slot or body (6.5), so every record bound to it is stale from that instruction on (6.7): a fire never places an order for it, and a position opened later in the same slot or body, the liquidator's taken-over lots included, never inherits it (`crates/engine/tests/exits.rs`: `a_full_close_by_an_ordinary_order_kills_both_exits_and_one_pass_releases_both`, `a_flip_kills_both_exits_and_neither_fires_on_the_new_side`, `a_takeover_leaves_the_old_owners_exits_dead_never_firing_on_the_liquidators_lots_and_frees_the_slot`, each inline and in the pool). A partial reduce ends nothing: a whole exit then closes what is left, a fixed-size one no more than what is left (`a_partial_reduce_keeps_a_whole_exit_and_a_fixed_one_closes_no_more_than_is_left`). Where the call that ends the position names the heap, the records go in that call: a fire that closes a position releases its other records on that list in the same step (12.4 as built). `place_order_v4` and `liquidate_v4` name no heap and take no new account for this: the heap is one more writable account in calls that sit near the transaction's limits, and releasing a record needs the heap to remove its entry. So after them the dead records keep their slots and heap entries, each holding its list's slot or body as a husk, until one of these frees them: `reap_exits_v4`, from anyone (the keeper's walk above reaches every seat), about 40,000 compute units for a stale stop (12.6 as built); the owner's next set on that market, which releases them before it asks for room (12.3 as built); or a fire pass that meets one at a heap root, at most 8 a pass beside its fires and uncounted against them. A seat can still close and its slots be retagged once they are freed, and until then a husk costs its owner that slot (3.6 above) and the market one heap entry each.

An overflow position whose body lists an exit (`exit_count != 0`, body offset 72) is kept the same way. The relink at commit (4.1 item 5) does not release a body that lists an exit, even with no base, no quote, no open lots and no order, and Seat byte 122 counts it, so its seat is not empty. The body keeps its market: a position opened again on that market opens in the same body, under the `economic_gen` its end raised, so a record bound to the earlier position never protects it, and no other market takes the slot. When a release of a record (`cancel_trigger_v4`, `reap_exits_v4`, or a fire pass that spends the record or pops it as stale) leaves an overflow body's list empty, that call links the seat again at once (`release_unused`): a body that is no longer in use goes back to its page, Seat byte 122 falls to the positions the row still chains, and the seat's `version` rises by one. A body that is still in use stays. A body that holds placeholders and lists no exit is not kept for them: once it is no longer in use the relink releases it and its placeholders together.

---

## 4. Pool page

Seed `["pool", page u32 LE]`, tag `nwpool__`, `aux` = page id (1..=`Root4.home_pages`), schema 1, read: program only, written by every claim and release and by growth. Layout: `Header` 16, `PoolHeader` 48 (code `crates/engine/src/pool.rs:29-42`), then `capacity` slots of 128. The pool code is used as it is, with `limit_position = limit_exit = capacity` and `reserve = Root4.pool_reserve`. **The only privileged claim is a liquidation takeover's** (9.6): no other claim spends the reserve, so it is slack against an accounting bug, a floor for best-effort claims, and the room that keeps a liquidation possible on a page every other claim finds full.

Length `64 + 128 * capacity + tail`, with `0 <= tail < 128`. The loader requires `len >= 64 + 128 * capacity` and `len - 64 - 128 * capacity < 128`; it ignores the tail (as code `crates/engine/src/pool.rs:176-195` does). The create call at 10,240 bytes (code `ephemeral.rs:73`: `initial = min(full, GROWTH_STEP)`) holds `capacity` 79 (derived: 64 + 79 * 128 = 10,176, tail 64); every grow call adds `slots * 128` bytes, so the tail stays 64. Launch (4,400 slots): `64 + 128 * 4,400 + 64` = 563,328 bytes, rent `(563,328 + 60) * 32` = 18,028,416 lamports per page, 144,227,328 for eight, 4,506,624 bytes for eight (derived). Maximum (32,768): 4,194,432 bytes with the tail, rent 134,223,744; eight 33,555,456 bytes (derived). Loaded-byte figures below use these lengths.

`SlotHeader` (16, code `crates/engine/src/pool.rs`): `tag u8` (0 unused, 1 free, 2 live), `kind u8` (1 position, 2 conditional record), `flags u8` at byte 2, `pad u8`, `generation u32`, `next_free u32`, `owner_seat u32`. `flags` bit 0 `reserve` marks a slot a privileged claim took from the page's reserve (9.6): the claim sets it only when it found no free slot above the reserve; bits 1 to 7 are zero. A claim leaves the generation as it is; a release adds one, clears body, kind, flags and owner, and retires the slot (tag 0) when the generation was `u32::MAX`. So the mark lives exactly as long as the slot's claim and never outlives the position. The maximum generation is usable.

Counters: `bump` is the number of slots ever handed out. On every page `bump = free_len + live_position + live_exit + retired`, `unused = capacity - bump`, and `free_len` equals the length of the list from `free_head`. `retired` is derived, never stored. A retired slot reduces the real supply: the pool's own `available` (free list plus unused, excluding retired) is the only supply figure, and every claim checks it (9.1), so a retirement can never be hidden behind a promise.

The slot bodies are read by byte codecs. Every body below is laid out so its u64 and i64 fields are multiples of 8 from the body start, and the body start is a multiple of 8 from the account start (16 + 48 + 16 + 128 k), so a Pod view is legal whenever the account data is 8-aligned. It is not relied on.

**Growth.** `add_pool_page_v4` creates a page at 10,240 bytes; `grow_pool_page_v4` adds `slots` (1..=80) whole slots per call, never past `max_page_slots`; one call is one growth step. Both calls raise `PoolHeader.capacity` in the same instruction. Reaching 4,400 slots is 1 create (79 slots) and 55 grow calls (79 + 54 * 80 = 4,399, plus one more slot in the last call: 55 calls, derived).

### 4.1 As built: overflow positions only

The pool as built stores overflow positions, exit records (12.2 to 12.6 as built) and the placeholders of the protection places (6.4a, 6.6) and nothing else. The other conditional records and the take and release hooks of 3.5 are not built; when they are, they use bytes this build leaves zero. Where this subsection and the rest of the file disagree about what runs, this subsection is what the code does (code `crates/engine/src/overflow.rs`, `programs/noirwire-orderbook/src/pool.rs`, `programs/noirwire-orderbook/src/instructions/v4_pool.rs`).

1. **Bound.** A seat holds at most `MAX_POSITIONS` = 12 markets, 4 inline and 8 in the pool (code `crates/engine/src/overflow.rs:24-25`); a thirteenth is `SlotsFull`, refused before anything is written. The bound keeps a seat's working copy (the seat with its eight overflow entries) small enough for the program's 4,096-byte stack frames, which hold two such copies during a fill. The transaction figures at 12 positions are in item 9.
2. **Turning the pool on.** `Root4.home_pages` (offset 36) is 0 until the sidecar is complete. While it is 0 every remaining account of a call is a risk page, as before the pool existed, and a fifth market is `SlotsFull`. The admin creates the eight pages with `add_pool_page_v4` (1 to 79 slots, one growth step), grows them with `grow_pool_page_v4` (1 to 80 slots a call, to at most 32,768), then creates the sidecar with `dev_sidecar_v4` (file 06 4.4), whose last call needs the eight ready pages and sets `home_pages` to 8. All three are admin only, and the exchange pays the rent: a page of `c` slots is `64 + 128 * c + 64` bytes at `(len + 60) * 32` lamports, and each page and the sidecar carry the permission of a sealed account, 68 bytes, 4,096 lamports (measured). At launch size, 4,400 slots a page, the eight pages hold 35,200 positions for 144,227,328 lamports (4) and 32,768 more for their permissions, and the sidecar of 2,048 seats costs 8,393,600 (3.1) and 4,096; at 32,768 slots a page, 262,144 positions for 1,073,789,952 (derived: 8 * 134,223,744).
3. **The accounts a call names.** After the risk pages, which are the leading remaining accounts that carry the risk page tag (so a risk page left out is `RiskPageMismatch` and is never read as a pool account), come the sidecar and pool pages, each page once, in any order (a page twice is `PoolPageMismatch`).
   - A call that may value or fill a seat other than the caller's (`place_order_v4`, `liquidate_v4`, `liquidate_range_v4`, `reconcile_shortfall_v4`, `reconcile_shortfall_range_v4`) names the sidecar and all eight pages while the pool is on: none is `ChainIncomplete`, fewer pages `PoolPageMismatch`. Whether it succeeds therefore never depends on where any seat keeps its positions.
   - A call on the caller's own seat (`transfer_between_balances_v4`, `cancel_order_v4`, `cancel_all_v4`, `sync_view_v4`, `set_seat_access_v4`) names the sidecar with any pages, or no pool account. `withdraw_v4` and `withdraw_by_key_v4` name the sidecar among their fixed accounts (3.5 as built), so their remaining accounts after the risk pages are pool pages only, any of them or none. `cover_shortfall_v4` and `cover_shortfall_range_v4` name the pool or not, all eight pages when they do; without it a seat with a pool position is passed over as not flat. `close_trader_v4` names none: Seat byte 122 mirrors the row's `overflow_count`, and the seat is not empty while it is non-zero.
   - Security: a seat with a pool position is never read without the sidecar and its home page; that is `ChainIncomplete` (code `crates/engine/src/overflow.rs:296`), so leaving an account out never hides a position.
4. **Admission.** One pool slot per overflow position, and two more for the places of every market slot that comes into use while places are open (6.6 P1), with a reserve of 0 and page limits of `u32::MAX`; Root4's `max_page_slots` and `pool_reserve` are not written. A position takes a free inline slot first (an empty inline slot is retagged as before), else an overflow entry. The page's check (`PoolFull`, `PoolReserveOnly`, `PoolKindLimit`) runs when the order is planned, before matching, counting the claims the call already holds on that page, places included, so an order that would open a pool position on a home page that cannot hold it is refused whole, whether or not it would fill, and nothing changes. Places never refuse an order: a market slot whose page cannot give its two places comes into use without them (6.6 P1). A liquidator that needs a new slot is checked the same way, first as an ordinary claim; only when the reserve alone refuses that (`PoolReserveOnly`) is it a privileged claim, which the reserve does not stop, unless the liquidator already holds a slot marked as taken from the reserve on its page, or has a privileged claim pending in the same call (9.6). A page with no free slot at all, the kind limit, `MAX_POSITIONS` markets held, or a second reserve slot is its outcome `LiquidatorSlotsFull`, not an error (9.6). As built a page's reserve is the number of seats homed on it, written by `migrate_pool_page_v4` when the page reaches its target size (file 06 9.6), so every seat keeps one takeover slot on its home page; on a test network that did not migrate it is 0 unless the test seam `dev_pool_reserve_v4` (file 06 4.4) sets it. Reductions, closes, cancels, withdrawals and liquidations of a market the seat already holds claim nothing and are never refused for space.
5. **Write-through and commit, in place of the staging of 14.1 and 14.2.** A fill writes an existing pool position's body in place, first keeping the body it overwrites in an undo list of at most `OVERFLOW_UNDO_ENTRIES` = 44 bodies (`MAX_FILLS` 32, the 4 more seats a placement journals and the 8 overflow entries, code `crates/engine/src/overflow.rs:31`); a refused fill or a failed call puts them back. A new pool position stays pending in the call, at most two, and is claimed at commit. At commit each seat the call touched is linked again: the positions it kept in their order, a position with no base, no quote, no open lots and no order released (its slot generation rises by one, its kind, owner and body are zeroed, and it heads the free list), then the positions it opened; `overflow_head` is the first and `overflow_count` the length. A body that lists an exit is kept even when it holds none of those (3.6 as built). A commit cannot fail for space; a failure part way through is a hard error that reverts the transaction.
6. **Bodies.** As in 5, with `pflags` zero and `held` the places its placeholders hold (6.6); `exit_head` and `exit_count` head and count the position's list of exits as an inline slot's bucket does (12.2 as built). `incarnation` is copied from the row, where it stays 0 because no take hook runs yet. `economic_gen` starts at 0 at each claim and rises when the position ends or flips, as an inline slot's generation does. `market` is the market id. A reused slot keeps nothing of its earlier position: a release zeroes the body and a claim writes it whole.
7. **The view.** `sync_view_v4` with the pool copies the synced market's pool position into the snapshot's seat reserve as a 48-byte block of tag 2 (code `crates/engine/src/snapshot.rs`); without the pool the view shows `overflow_count` (Seat byte 122) and no position.
8. **Walks.** Every walk of a seat's positions visits the inline ones, then the overflow ones in chain order: equity and both margins, the freshness of the marks, funding settled on touch, the liquidation target's valuation and the liquidator's own margin and marks, the flatness a shortfall cover or reconcile reads, and the open interest a fill adds to Stats4.
9. **Measured** (local rollup, `tests/v4/pool.ts`). With the pool on, `place_order_v4` and `liquidate_v4` name 25 accounts (10 of the call, 6 risk pages, the sidecar and 8 pages), 17 of them writable with the fee payer (limit 37), and `withdraw_v4` names 17 (10 with the sidecar, 6 risk pages and the home page). Compute units, by the seat's positions (inline plus pool):

   | Call | 4 (4 + 0) | 8 (4 + 4) | 12 (4 + 8) |
   | --- | --- | --- | --- |
   | `place_order_v4` (the seat's own order, nothing filled) | 140,362 | 159,356 | 178,236 |
   | `withdraw_v4` (one atom; 1,500 more in another run, with another home page) | 95,570 | 103,273 | 110,957 |
   | `liquidate_v4` (valuing the target, nothing taken) | 138,794 | 148,052 | 157,272 |

   Each pool position adds about 4,700 units to an order, 1,900 to a withdrawal and 2,300 to a liquidation's valuation (derived from the table: 37,874, 15,387 and 18,478 over eight positions); an order at four positions with the pool on costs about 50,000 units more than one with the pool off and four risk pages (90,153, `tests/v4/many-markets.ts`). A takeover that writes positions costs 159,649 units inline and 159,703 from the pool, and 171,758 when the liquidator claims a pool slot, at five positions. The accounts an order names held 1,137,836 bytes with the small test pages; with eight pages of 4,400 slots and a sidecar of 2,048 seats that is 5,562,028 bytes, and with the ledger, the sidecar and the eight pages at their maximum (10,485,616, 4,415,072 and 33,555,456) 48,626,668, plus the program's 1,102,656 (a test build): 49,729,324, 74 percent of 67,108,864 (derived).

   **Calls that value many seats at twelve positions** (the same test, 108 seats, 40 of them homed off the trader's page holding all twelve markets; 25 accounts, 17 writable, 1,137,836 bytes; heap not measured: the engine allocates nothing on the heap, every seat is valued in a fixed-size working copy on the stack):

   | Call | Seats in the range | Of them at 12 positions | Takeovers | Compute units |
   | --- | --- | --- | --- | --- |
   | `liquidate_range_v4` | 64 | 40 | 0 | out of compute at 1,400,000 |
   | `liquidate_range_v4` | 32 | 28 | 0 | 1,063,103 |
   | `liquidate_range_v4` | 16 | 14 | 0 | 598,425 |
   | `liquidate_range_v4` | 8 | 7 | 0 | 366,086 |
   | `liquidate_range_v4` | 64 | 40 | 4 at its end | out of compute at 1,400,000 |
   | `liquidate_range_v4` | 32 | 28 | 4 at its end | 1,220,132 |
   | `place_order_v4` filling 32 makers at twelve positions | | | | out of compute at 1,400,000 |
   | `place_order_v4` filling 16 makers at twelve positions | | | | 1,189,169 |

   A range call costs about 134,000 units and 33,000 for each seat at twelve positions it values (derived: (598,425 - 366,086) / 7 = 33,191, the same from 16 to 32), and about 39,000 for each takeover at twelve positions (derived: (1,220,132 - 1,063,103) / 4). So the 400,000 units the keeper's call has (`extend_compute`) cover about 8 seats when all of them hold twelve markets and none is taken over, and 3 when each of them is taken over (derived: 134,000 + 3 * (33,000 + 39,000) = 350,000); a seat with fewer pool positions costs less (four positions: about 18,000 less, from the valuation row above). The keeper therefore does not fix its range: it starts at `KEEPER_RANGE` (64 by default) and sends a range that runs out of compute again as its two halves, down to one seat, which always fits (a takeover of a target at twelve positions is under 210,000 units by this table); a single seat that still runs out is a failed call (`rangesAfterFailure`, `ops/upkeep.ts`). An order fills makers at about 63,000 units each when they hold twelve positions (derived: (1,189,169 - 178,236) / 16), so with `max_steps` at its bound of 32 an order that walks 32 such makers cannot complete in one transaction even at 1,400,000; it fails whole and the taker sends a smaller order. The test exchange's `max_steps` is 16.

---

## 5. Overflow position body (kind 1)

A position of a market on a seat that already holds four. Cross margin only (the money part).

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 40 | PerpSlot | base i64 (0), quote i64 (8), funding_checkpoint i64 (16), open_bid_lots u64 (24), open_ask_lots u64 (32) (code `crates/engine/src/state.rs:127-139`) |
| 40 | 8 | | reserved, zero (isolated cash is inline only) |
| 48 | 8 | handle | next_position: next overflow position of the seat |
| 56 | 8 | handle | exit_head: first member of this position's list |
| 64 | 4 | u32 | economic_gen: bumped when a nonzero position ends or flips (6.5) |
| 68 | 4 | u32 | incarnation: must equal the sidecar row's |
| 72 | 1 | u8 | exit_count: **real** members, exits and stop entry together |
| 73 | 1 | u8 | order_count: resting orders of the seat in this market, at most 32 |
| 74 | 1 | u8 | market |
| 75 | 1 | | reserved, zero (mode: cross) |
| 76 | 1 | | reserved, zero |
| 77 | 1 | u8 | pflags: bit 0 `has_stop` |
| 78 | 1 | u8 | held: bit 0 take profit place is a placeholder, bit 1 stop loss place is a placeholder |
| 79 | 33 | | reserved, zero |

Total (derived): 79 + 33 = 112. Slot header `owner_seat` is the seat; `kind` is 1. (The mode byte is 75, matching file 02 4.1.)

A position with `base = 0`, `quote = 0`, no open lots, `order_count = 0`, `exit_count = 0` is not in use. If `held != 0` it is a **husk** (3.6); the position slot and its placeholders are released at the end of any call that touched it with its page and the market heap present, and by `reap_exits_v4`. A husk keeps its slots until released.

---

## 6. Conditional records (kind 2)

### 6.1 Lots and fields

Lots in a record are u32. They fit because a position never exceeds `position_cap <= OI_CAP_CEILING` = 2^17 (file 02 0.1; the code bound today is 2^24, `crates/engine/src/state.rs:684`), and a placement that would store a larger value is refused with `ExitInvalid`: an attached order must have `lots <= u32::MAX`, a standalone `size <= u32::MAX`.

### 6.2 Common tail

Every kind-2 body ends with the same four bytes, so the subtype is read first and then the rest is decoded:

| Offset | Size | Field |
| --- | --- | --- |
| 107 | 1 | reserved, zero |
| 108 | 1 | flags (subtype-specific, below) |
| 109 | 1 | where: 0 not in the heap, 1 exit above, 2 exit below, 3 stop above, 4 stop below, 5 retry |
| 110 | 1 | market |
| 111 | 1 | subtype: 1 exit, 2 stop entry, 3 placeholder |

`where` is the region of the record's one heap entry, or 0.

### 6.3 Exit body (subtype 1)

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | u64 | trigger_price |
| 8 | 8 | u64 | worst_price: bound of the market close |
| 16 | 8 | i64 | expiry (0 none; expired when `now > expiry`, as code `crates/engine/src/triggers.rs` `is_expired`) |
| 24 | 8 | i64 | next_attempt |
| 32 | 8 | u64 | parent_seq: order sequence of the parent (flag bit 4 clear) or the `tie` of the parent stop entry (flag bit 4 set); 0 for a standalone exit |
| 40 | 8 | u64 | tie: ordering number from the market's counter (7.2), unique, kept for life |
| 48 | 16 | bytes | secret |
| 64 | 8 | handle | next: next member of the same position's list |
| 72 | 4 | u32 | size: lots, used by a standalone exit; **zero for whole and for parent-bound** |
| 76 | 4 | u32 | cum_opening_fills: lots of the parent that opened or added to the position since binding |
| 80 | 4 | u32 | executed_lots: lots already closed by this record; **ignored when flag bit 0 (whole) is set** |
| 84 | 4 | u32 | economic_gen: the position generation protected; as built every exit is bound when it is made, an exit an order carries to its slot's generation when the order is placed (12.3a), so `0xFFFF_FFFF` (unbound) is never written |
| 88 | 4 | u32 | key_epoch: `seat_epoch` at creation |
| 92 | 4 | u32 | ent_id: id of the heap entry plus one; 0 when `where = 0` |
| 96 | 2 | u16 | share_bps: share of the parent's opening fills, 1..=10,000 (0 for standalone and whole) |
| 98 | 1 | u8 | exit_kind: 1 take profit, 2 stop loss |
| 99 | 8 | | reserved, zero |
| 107..111 | 5 | | common tail |

Total (derived): 107 + 5 = 112. Flags (byte 108): bit 0 whole position; bit 1 fires when the mark is at or below the trigger (never recomputed, so a retry keeps it); bit 2 `place` (this record occupies the protection place of its `exit_kind`: 6.6 P2 to P5); bit 3 reserved, as built `guaranteed` (the first exit of its kind on a slot that holds no place of that kind: it claimed a slot of its own and is one of its position's two that the heap keeps room for, 7.4 as built); bit 4 `parent_is_stop`; bit 5 `parent_done` (the parent left the book, or the stop entry has fired and its order has left the book); bit 6 `unfillable` (the last attempt placed nothing for want of size); bit 7 `blocked` (the last attempt was refused for want of margin that the owner's own resting orders hold). Bits 6 and 7 carry the NWX3 warning state (code `crates/engine/src/triggers.rs` `UNFILLABLE`, `BLOCKED`). The three encodings are **mutually exclusive**: whole (bit 0, `size = 0`, `share_bps = 0`, `parent_seq = 0`), standalone (`size >= 1`, `share_bps = 0`, `parent_seq = 0`), parent-bound (`share_bps >= 1`, `size = 0`, `parent_seq != 0`); a record that mixes them is `SchemaUnknown` on load. The closing side is not stored: it is the opposite of the sign of the position of the same generation, so the NWX3 `LONG` flag has no bit here; file 06 7.4 maps `WHOLE`, `BELOW`, `UNFILLABLE` and `BLOCKED` onto bits 0, 1, 6 and 7 and checks `LONG` against the position sign at count.

As built, an exit sent with an order (12.3a) is parent-bound with `share_bps` its share, 10,000 for a whole spec (bit 0 clear), `parent_seq` the order's sequence while it rests, and `parent_seq` 0 with `parent_done` set when the order did not rest; `cum_opening_fills` counts the lots the order opened, and `parent_is_stop` is never set. Whether a resting parent is still on the book is read from the book where the record is judged, by its sequence, seat and side, so the order's terminal path writes no record (`credit_parent_fills` credits a maker's fills; engine `exits.rs`).

### 6.4 Stop entry body (subtype 2)

A stop entry is a conditional order that has not entered the book. It is stored at placement and is an ordinary order when it fires.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | u64 | trigger_price |
| 8 | 8 | u64 | limit_price: the order price (stop limit) or the worst-price bound (stop market, required non-zero) |
| 16 | 8 | i64 | expiry: when the trigger stops being valid |
| 24 | 8 | i64 | next_attempt |
| 32 | 8 | u64 | tie |
| 40 | 8 | i64 | order_expiry: the `expiry` of the order it becomes (`OrderInput.expiry`, code `programs/noirwire-orderbook/src/instructions/trading.rs:72-83`) |
| 48 | 16 | bytes | secret |
| 64 | 8 | handle | next |
| 72 | 4 | u32 | lots |
| 76 | 4 | u32 | key_epoch |
| 80 | 4 | u32 | ent_id (plus one; 0 when `where = 0`) |
| 84 | 1 | u8 | child_count: dormant exits whose `parent_seq` is this entry's `tie` and `parent_is_stop` set |
| 85 | 1 | u8 | side: 0 bid, 1 ask |
| 86 | 1 | u8 | order_type: 0 limit, 1 post only, 2 immediate or cancel, 3 market (as `OrderInput`) |
| 87 | 1 | u8 | margin_mode: 0 cross only at launch; a stop entry that names isolated margin is refused with `StopEntryInvalid` (file 02 4.1 cuts it: the entry stores no `isolated_fund`) |
| 88 | 1 | u8 | entry_flags: bit 0 reduce only |
| 89 | 18 | | reserved, zero |
| 107..111 | 5 | | common tail |

Total (derived): 107 + 5 = 112. Flags (byte 108): bit 1 fires at or below (a stop sell). A stop entry has **no `economic_gen`**: it is never compared with a position generation. No resulting order sequence is stored: the entry is released when it fires, so nothing could read it. A stop entry never holds a protection place.

Per position: at most one stop entry (`STOP_PER_POSITION`), at most `exit_limit` exits, at most two placeholders, so at most `exit_limit + 1 + 2 <= 66` list nodes. The 66-node walk bound of 6.8 follows. A stop entry with eight children is legal at `exit_limit` 8 (nine real members); this is why the stop entry is counted apart.

### 6.4a Placeholder body (subtype 3)

A placeholder is a real pool slot of kind 2 that holds a protection place for a market slot until a live exit of the same kind takes it. Offsets 0 to 63 are zero; 64 `next` handle (8); 72 to 97 zero; 98 `exit_kind` (1 take profit, 2 stop loss); bytes 99..107 zero; the common tail with subtype 3, `market`, `where = 0`, flags zero. A placeholder has no heap entry, no key epoch and no generation, is never stale, is never fired, and is counted neither in the heap's `records` (7.1) nor in `exit_count`. It is no exit to any call: a handle that names one is `ExitNotFound` to `cancel_trigger_v4`, its owner's included, and a reap or a fire never meets one (`a_placeholder_is_never_found_as_an_exit_by_its_owner_or_anyone_else`).

### 6.5 Generations (the transitions)

The generation of a position rises by one **when a nonzero position ends (to flat) or flips**, and at no other time. A flat to open does not bump it. This is the NWX3 rule for inline slots (code `crates/engine/src/margin.rs:194-197`, `crates/engine/src/state.rs:369-380`) and it is the rule for overflow positions: `economic_gen` starts at 0 when the position slot is claimed and rises by the same rule.

- Inline: `Seat::generation(slot)`, 24 bits. At `GENERATION_MAX` the next end or flip raises `seat_epoch` and returns every inline generation to 0 (code `state.rs:369-380`). Overflow positions are not touched by that reset.
- Overflow: `economic_gen`, 32 bits, maximum usable value `0xFFFF_FFFE` (the value `0xFFFF_FFFF` means unbound). At the maximum the next end or flip raises `seat_epoch` (refused with `SeatEpochExhausted` when it cannot) and sets this position's `economic_gen` to 0.
- A record created when the position slot was claimed holds `economic_gen = 0xFFFF_FFFF` until it is bound. The slot's generation is never read from a record that is unbound. As built no record is unbound: an exit an order carries is bound when the order is placed, to the generation its slot has then, so a position that ends or flips while the order rests makes the order's remaining exits stale (6.6 rule 4 as built).
- A flip counts only the lots beyond flat toward `cum_opening_fills`, under the **new** generation. The lots that closed the old side count nothing.
- **Within one matching invocation** every fill of one seat goes the same direction, because makers all sit on one side and the taker on the other, so the position moves monotonically; before a flip an order's fills are closing and count nothing, after it they are all opening under one generation, so the staged opening delta of 14.1 never spans two generations. This does **not** hold across the fires of one `fire_triggers_v4` pass: a stop entry can buy and a later fire of the same seat can sell. Each fire is therefore its own matching invocation with its own staging and its own apply (14.2): staged deltas, generation changes and list changes are flushed after every successful fire, before the next root is selected.

### 6.6 Life cycle of a record

States, by `where` and binding:

| State | Condition |
| --- | --- |
| DORMANT | exit, `economic_gen = 0xFFFF_FFFF`, `where = 0`: waiting for the parent's first opening fill (not built: as built an exit an order carries is bound at once and waits as WAITING) |
| WAITING | exit, bound, `where = 0`: bound but its entitlement is spent or zero, so nothing to fire; waits for more opening fills |
| ARMED | `where` 1..=4 |
| RETRY | `where` 5 |
| PLACEHOLDER | subtype 3 |

**Protection places.** Places are **open** for market `m` while the gate `attached_exits` is open, its prerequisites set with it (file 06 3.2), and `m` has a heap (`Root4.heap_steps[m] != 0`, file 06 4.2); `place_order_v4` and `liquidate_v4` read both from the root record they already name and open them for the call's market (`open_places`, `instructions/v4_triggers.rs`). A market slot (an inline slot or an overflow position, of a seat other than seats 0 and 1) that came into use while places were open for its market has two places on its seat's home page, kind 1 (take profit) and kind 2 (stop loss). Each place is held either by a placeholder (the `held` bit is set) or by one live exit of that kind (its `place` flag, byte 108 bit 2, is set), never by both. No place is in the heap: a placeholder has no entry and is not counted in `records` (6.4a, 7.4). Rules (engine `crates/engine/src/overflow.rs` and `exits.rs`):

- **P1 Claim with use.** A call that opens places and claims a seat's slot of the market (an order, or a liquidator's takeover) claims its places when the slot's list holds nothing, neither an exit nor a placeholder: the seat holds no slot of the market, or holds one, in use or not (3.6), whose list is empty; a husk keeps the placeholders it has and claims none. Its places are admitted when the slot is claimed, before anything is written, by the pool's own rule on the home page with the two places counted among the claims the call already holds there (9.1): free slots above the reserve, and the page's exit limit. **No call is refused for its places**: when they do not fit, the slot is claimed without them, its exits are best effort (9.1), and a later call of the seat that claims the slot with its list still empty (its next order on the market, or a takeover there) claims them once the page has the room. So no seat can stop another seat homed on its page from opening a market (`a_seat_whose_places_fill_its_page_never_blocks_another_seat_homed_there_from_opening_a_market`, `an_order_whose_page_cannot_hold_its_places_goes_on_without_them_and_a_later_order_claims_them`). The heap is not asked. The places are claimed at the end of the call, once it has succeeded, and only if the slot is still in use with its list still empty: two slots of kind exit, the stop loss placeholder and then the take profit placeholder ahead of it on the list, `held = 0b11`, `exit_count` 0. The keeper's pool alert (file 07) counts placeholders as used slots, so a page that runs too low to give places raises it.
- **P2 Take a place.** A standalone exit of kind k (12.3 as built) on a slot whose `held` bit k is set takes the placeholder's slot where it stands on the list, under a new handle (the slot's generation rises, `Pool::reissue`, so no handle ever given out for the placeholder names the exit), with `place` set and `held` bit k cleared. It claims no slot, so the page has no say in it: neither a full page, nor its reserve, nor its exit limit refuses it. It still counts one record in the heap (7.4). An exit of kind k on a slot whose bit k is clear claims a slot of its own, best effort (9.1). As built a position holds up to `EXIT_LIMIT` = 8 exits: of kind k, the first on a slot whose bit k is clear and whose place no exit holds is `guaranteed` (6.3 bit 3) and needs no best-effort room in the heap, and every other exit of kind k is best effort, claiming a slot of its own and one of the heap's best-effort records (7.4 as built), so it may be refused for room, as a result only the owner reads.
- **P3 Dormant children** of an order or a stop entry (not built) never take a place: places are for standalone exits only. As built, the exits an order carries (12.3a) take places by P2 as standalone ones do; stop entries are not built.
- **P4 Give a place back.** A record with `place` that is released, by its owner's cancel, a fire that spends it or pops it as stale, a reap, or a set that first releases the seat's stale records on the market (12.3 as built), becomes the placeholder of its kind again where it stands on the list, under another new handle (`held` bit set; its heap entry and its record count go). So a handle of a spent exit is never found again, and the place waits for the next exit of its kind.
- **P5 End of use.** When the slot is no longer in use (no position, no open lots, no resting order, no isolated cash and no exit), its placeholders are released: an inline slot's at the end of a call that names the seat's home page, or after the release of a record that left its list with no exit; an overflow position's with its body at the relink (4.1 item 5). Until then the slot is a husk (3.6). A seat holds places only while it holds a position or an order on that market: the places come back when the position ends by a close, a fire or a liquidation and nothing else keeps the slot in use.
- **P6 A slot that came into use while places were closed** (the pool off, `attached_exits` clear, the market without a heap, or a call that opens no places: as built only an order and a liquidation open them, so a slot brought into use by any other call holds none) holds no places until a call that opens them claims the slot while its list is empty, by P1: the seat's next order on the market does. While its list holds an exit, best effort, it claims none, and its exits stay best effort (9.1) (`a_slot_in_use_before_places_opened_claims_them_with_its_next_order_while_its_list_is_empty`).
- **P7 A liquidator's takeover** claims the slot's places by P1, and like an order only above the reserve: it never takes the reserve for places, and it is never refused for them (`a_takeover_takes_its_places_only_above_the_reserve_and_is_never_refused_for_them`).
- Seats 0 and 1 hold no placeholders (seat 0 has no positions; seat 1 holds only pinned positions and never attaches an exit).

Security (tests in `crates/engine/tests/exits.rs` and `tests/v4/protection.ts`): other seats filling the page cannot get a holder's pair refused, inline or in the pool (`other_seats_filling_the_page_never_refuse_a_holders_pair_inline_or_in_the_pool`, `a_pages_kind_limit_never_refuses_a_pair_into_its_places`, against `without_places_the_same_crowd_refuses_the_holders_pair`), and other seats filling the heap cannot either (7.4 as built); a seat spends its places only on its own pair of a position it holds: a third exit takes no place (as built it is best effort, P2, and a ninth is `ExitLimit`), an exit on a market where it holds an order and no position, or after its position ended, is refused, and a placeholder is no exit to cancel (`a_seat_spends_its_places_only_on_its_own_pair_of_a_position_it_holds`, `a_placeholder_is_never_found_as_an_exit_by_its_owner_or_anyone_else`); places come back on a cancel, a fire, a reap and at the end of the position (`a_place_goes_back_to_a_placeholder_when_its_exit_is_cancelled_or_fired_and_its_handle_is_never_found_again`, `a_market_slot_claims_its_two_places_as_it_comes_into_use_and_gives_them_back_as_its_use_ends`); a page grow and a heap grow move no place and no exit (`a_page_grow_and_a_heap_grow_keep_every_place_and_every_exit_where_it_is`); and under any interleaving of sets, cancels, fires, reaps, closes, flips, liquidations and takeovers by any seats, with the heap at two entries per seat, wherever places are held the pair is never refused for room, an order of a seat whose list is empty sent while its page has the room leaves it holding both places, and every page's live exit slots equal the exits and placeholders its seats' rows count (`with_a_heap_twice_the_ledger_a_holders_pair_is_never_refused_for_room`).

Transitions (the whole of them):

1. **Create.** Exit attached to an order: DORMANT, `parent_seq` = order sequence (a best-effort slot, P3). Exit attached to a stop entry: DORMANT, `parent_is_stop`, `parent_seq` = entry `tie`. Standalone exit on a non-flat position: bound at creation to the position's current generation, takes the place by P2, `where` set by arming (rule 3). Stop entry: ARMED at once (`where` 3 or 4), a best-effort slot.
2. **Bind** (the parent's first opening fill since creation): `economic_gen := position generation after the fill`, `cum_opening_fills := lots counted`, then P3 and rule 3.
3. **Arm:** compute `armed_lots` (10.1). If it is greater than 0 and `where = 0`, insert into the exit region by direction (flag bit 1), `where` := 1 or 2. If it is 0, the record stays WAITING. Arming never fails for space (7.4).
4. **More opening fills** (parent order still resting): `cum_opening_fills += lots` if the record is bound under the current generation; then rule 3. A parent that fills again after the position went flat or flipped does not re-bind: records bound to the old generation are stale; unbound DORMANT records stay DORMANT and bind at the next opening fill. As built every record an order carries is bound when it is made, so **if a position ends or flips while a parent order with attached exits still rests, the parent's remaining attached exits are released with it** (as stale records, by the next fire pass or reap that meets them, 12.5), and the parent's later fills open a position with no exits (`a_position_that_ends_while_its_add_order_rests_takes_that_orders_exits_with_it`, `a_parent_that_fills_again_after_its_position_closed_opens_a_position_with_no_exits`).
5. **Fire** (a fire step): outcome rules of 12.4a. A record that stands again goes to RETRY with `next_attempt = now + TRIGGER_RETRY_SECONDS`, whether the order filled part or none of its size, so a record that cannot fill never holds up the others (code `crates/engine/src/triggers/fire.rs:416-467`).
6. **Promote:** a RETRY record whose `next_attempt <= now` and whose trigger is no longer crossed returns to its region by subtype and direction (12.4).
7. **Parent leaves the book** (`on_order_terminal`, or the stop entry converts and its order leaves): first bind every record that the call's staged opening deltas bind (the final lots are applied before the flag), then set `parent_done` on every member whose `parent_seq` names it. Then DORMANT unbound members are released (no fill ever came; no heap entry exists, so a release here needs no heap operation); bound members stay, protecting the lots that exist; a WAITING member whose entitlement is spent is released. Every path that removes a stop entry (a fire, a reap, an expiry, an explicit cancel, an eviction) runs the same cascade over its children.
8. **Stop entry fires:** the order is placed first. If the order is refused for a temporary reason (no usable mark, session not open, stale funding, a page missing) **nothing changes**: the entry stays armed with its children and their links exactly as they were. If it is accepted: remap every child (`parent_seq := the new order's sequence`, clear `parent_is_stop`) before the first fill of the order, then release the entry (`child_count` is gone with it). If it is refused for a terminal reason (margin, size, band) release the entry and all its DORMANT children once, in the same step, and the children of the entry are never remapped.
9. **Release:** unlink from the list, remove the heap entry if `where != 0`, release the slot (or convert it to a placeholder by P4), decrement `exit_count`, adjust `records`.

### 6.7 Structural membership versus eligibility

- **Member:** a record on exactly one position's list. Membership is structural and is judged by: the slot header (`owner_seat`, kind), `market` equal to the list's, and a reachable chain. A record that cannot act now is still a member. A waiting stop entry on a flat position is a member and is not stale. A DORMANT or WAITING exit is a member and is not stale. A placeholder is a member and is never stale.
- **Eligible to arm or fire** now: exit: `key_epoch == seat_epoch` and not expired and bound and `economic_gen == position's current generation` and `armed_lots > 0`; stop entry: `key_epoch == seat_epoch` and not expired.
- **Stale** (can never become eligible again, reapable by anyone): `key_epoch != seat_epoch`; or expired; or (exit) bound and `economic_gen != current generation` (the position ended or flipped); or (exit, parent-bound) `parent_done` and `executed_lots >= entitlement` (spent); or (exit, standalone, whole clear) `executed_lots >= size`; or (exit) DORMANT with `parent_done`. A **whole** exit is never spent: it is stale only by the first, second and third conditions.
- Not stale: a stop entry because the position is flat; an exit with `armed_lots = 0` while its parent can still fill; any record because the market is closed or the mark unusable.

The generation of a position is **not** compared for a stop entry and **not** for an unbound exit (sentinel). As built every exit is bound and its generation is always compared: a parent-bound exit of a resting order on a flat slot of its own generation waits; of another generation it is stale. A stop entry on a market where the seat has no position is stored on a flat position slot (11.3).

### 6.8 Walk bound

A list is walked at most `MAX_LIST` = 66 nodes (real members plus placeholders). A walk that reaches 67 nodes, meets a null before `exit_count + popcount(held)` nodes, repeats an index, or meets a record of another position is `ChainIncomplete`.

---

## 7. Trigger heap

### 7.1 Account

One per market. Seed `["heap", id]`, tag `nwheap__`, `market_id` = id, schema 1, read: program only, written by arming, firing, cancel, reap, claim and creation. The structure is an **indexed priority queue**: each heap entry has a stable id, and the record stores that id, so removing a record from the middle of a heap needs no scan and no dead entries (the choice, and why, in 7.5).

Layout: `Header` 16; `HeapHeader` 48 (offsets from the account start); the entry table; the five region arrays.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 16 | 4 | u32 | cap: entries and ids per region array |
| 20 | 20 | u32[5] | len: entries in regions 1..5 |
| 40 | 4 | u32 | records: conditional records of this market that exist (DORMANT, WAITING, ARMED, RETRY); a placeholder is not one (6.4a) |
| 44 | 4 | u32 | ent_bump: entry ids ever handed out |
| 48 | 4 | u32 | ent_free_head: free entry id plus one; 0 none |
| 52 | 4 | u32 | ent_free_len |
| 56 | 8 | u64 | next_tie: the next ordering number, in bits 0 to 62; as built bit 63 says which lane leads the next step of a fire pass (12.4), and no tie reaches it (`MathOverflow` first) |

As built, bytes 12 to 16 of the 16-byte `Header` (padding in every other account kind) hold `best_effort`, a u32: the records of this market that hold neither a place nor a guarantee (6.3 bits 2 and 3). Creation writes 0, growth keeps it, and a heap whose `best_effort` exceeds `records` is `HeapCorrupt` on load.

Then at offset 64 `cap` entries of 32 bytes; then five arrays of `cap` u32 ids (an id is an entry index, 0-based). Region `r` array starts at `64 + 32 * cap + 4 * cap * (r - 1)`. Length `64 + 52 * cap + tail` with `0 <= tail < 52`; the loader requires `len >= 64 + 52 * cap` and `len - 64 - 52 * cap < 52`. The create call at 10,240 bytes holds `cap` 195 (derived: 64 + 195 * 52 = 10,204, tail 36); two growth calls of 196 entries give 587 (derived), and every growth call keeps the tail. At `cap` 512: 26,688 bytes, rent 855,936 lamports; provisioned at 587: 30,588 bytes (+36 tail: 30,624), rent 981,888; at 8,192: 426,048 bytes (+36: 426,084), rent 13,636,608 (derived). As built an entry with its ids is 52 bytes: at 16,463 entries (8,192 seats) 856,140 bytes (+36: 856,176), rent 27,399,552; at the most, 68,991, 3,587,596 bytes (+36: 3,587,632), rent 114,806,144 (derived). Loaded-byte figures below use the length without the tail; the tail adds at most 51 bytes per heap.

Entry (32 bytes):

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 8 | u64 | key |
| 8 | 8 | u64 | tie |
| 16 | 4 | u32 | seat |
| 20 | 4 | u32 | slot: pool index plus one; 0 means this entry is free |
| 24 | 4 | u32 | generation: slot generation of the record |
| 28 | 4 | u32 | link: position in its region array while live; next free id plus one while free |

### 7.2 Keys, ties, order

Min-heap on `(key, tie)`; the root is at array index 0. Keys:

| Region | `where` | Key | Due when mark is |
| --- | --- | --- | --- |
| exit above | 1 | `trigger_price` | at or above |
| exit below | 2 | `!trigger_price` (bitwise not, so a higher trigger is a smaller key) | at or below |
| stop above | 3 | `trigger_price` | at or above |
| stop below | 4 | `!trigger_price` | at or below |
| retry | 5 | `next_attempt` as u64 (must be at least 0) | `next_attempt <= now` |

`tie` is unique per market and ascending by creation: `tie := next_tie; next_tie += 1`. `next_tie` starts at `TIE_NEW_BASE` = 2^50 in every heap. A record converted from NWX3 carries the tie packed by file 06 7.4 from its old 32-bit sequence and its old entry index, which is below 2^50 (derived there: the largest is 1,125,899,906,718,451). So every new record sorts after every migrated one (at equal price a migrated record is served before a new one) and the old order between migrated records is kept. A tie is never shared with an order sequence; a child names a stop entry by its tie only with `parent_is_stop`.

### 7.3 Operations

- `insert(region, record)`: allocate an entry id (free list first, else `ent_bump`; none free is `HeapFull`, unreachable when 7.4 holds); write key, tie, seat, slot, generation; put the id at `len[region]`, `link = len[region]`, `len += 1`; sift up; set the record's `where` and `ent_id`.
- `remove(record)`: **the region is the record's own `where`** (never derived from `link`, which is only a position inside some region, so five different roots can all carry link 0). Decode `id = record.ent_id - 1`; require `id < ent_bump`, the entry's `(seat, slot, generation)` equal to the record's handle, `pos = entry.link < len[where]`, and `array[where][pos] == id` (else `HeapCorrupt`). Move the last id of the region into `pos` and fix its `link`; shrink; **skip the sift when `pos` was the last position**, else sift up or down from `pos`; free the entry (`slot = 0`, `link = free_head`); clear the record's `where` and `ent_id`.
- A sift step swaps two ids in one region array and rewrites their two entries' `link`. **It writes nothing outside the heap account.** A swap never needs another seat's page.
- Depth at most `ceil(log2(cap))`: 9 at 512, 13 at 8,192, 15 at 16,463 (8,192 seats) and 17 at 68,991, the most (derived).

### 7.4 Capacity is reserved before acceptance

`records` counts every conditional record of the market from creation to release; a placeholder is not a record of the heap. A call that creates `n` records requires `records + n <= cap`, else `HeapFull` and nothing is stored. A record has at most one entry, so entries never exceed `records <= cap`, and every region array (at most `cap` ids) has room. Arming never fails for space. No place is reserved in the heap, for a market slot or for anything else: an exit that takes its place (6.6 P2) adds one record like any other, and what keeps the heap from refusing a holder's pair is the heap's size (below).

As built, `records` counts exit records only, and a set needs `records + n <= cap` for its `n` new records, counted after it has reaped the seat's own stale records on the market (12.3). The guarantee comes from the heap's size instead. A seat holds at most one take profit and one stop loss of a market at a time, stale ones included, because every set reaps the seat's own stale records on that market before it counts; so a heap of at least **two entries per ledger seat** (`2 * Exchange.seat_capacity`) never refuses a holder's pair for room, whatever every other seat does. The rule holds at three points, each refused with `HeapShort` (207): `set_features_v4` does not newly set `attached_exits` unless every created perp market's heap, as `Root4.heap_steps` publishes it (12.8, file 06 4.2), holds two entries per seat, a market with no heap holding none; `set_trigger_v4` refuses while its own market's heap holds fewer, which covers a perp market created after the bit was set until the admin grows its heap; and the ledger cannot grow under the next layout: `extend_ledger`, `create_ledger` and `finalize_ledger` belong to the current layout and refuse with `LayoutAlreadyActive`, and nothing else writes `Exchange.seat_capacity`. An instruction that grows the ledger under the next layout, when one is built, must refuse unless every perp market's heap already holds two entries per seat of the grown ledger **and** its best-effort records fit beside them, `best_effort <= cap - 2 * new_seats` for every heap, so the admin grows heaps first. Two entries a seat of the grown ledger alone is not enough, because best-effort records reserved beside the smaller ledger keep their room: a heap of 4 entries beside 1 seat that holds that seat's first stop loss and 2 best-effort stops passes two entries a seat for a ledger grown to 2 seats, and the second seat's first stop loss then finds the last entry and its first take profit none. The check is `HeapReader::holds_ledger_of(new_seats)` (`crates/engine/src/trigger_heap.rs`), which reads the heap's own `best_effort` (the root record publishes only its capacity), with the test `a_ledger_grows_only_while_every_heap_keeps_two_entries_a_seat_of_it_beside_its_best_effort_records` (`crates/engine/tests/trigger_heap.rs`). No order call and no `liquidate_v4` names the heap or the root record for this rule. At the launch ledger of 2,048 seats a heap needs 4,096 entries: 21 steps, 4,115 entries, 214,044 bytes, created and grown in 21 calls (derived). The keeper reads the root record at its release cadence and alerts for each perp market whose heap has fewer than one growth step (196 entries, `HEAP_SPARE_MARGIN` in `ops/upkeep.ts`) beyond two entries per seat.

As built with up to eight exits a position (6.6 P2 as built), the one take profit and one stop loss of a market a seat holds at a time are its `place` and `guaranteed` records: at most one of each kind per seat and market, since every set and every order that carries exits reaps the seat's own stale records on the market before it counts. Every other record is best effort and is counted in `best_effort` (7.1), which a call may raise by its `n` best-effort records only while `best_effort + n <= cap - 2 * seat_capacity` (0 when the heap holds fewer than two entries per seat), else `HeapBestEffortFull` (208), a refusal for room the trader's view reports and nothing is stored. So the records other than best effort are at most `2 * seat_capacity` and the best-effort ones fill only the rest: `records <= cap` still holds, and no number of best-effort exits of any seats takes the room that keeps every seat's pair, nor the page's reserve, which a best-effort claim never takes (9.1). The rule leans on the ledger not growing past its heaps, best-effort records included, as above (`holds_ledger_of`). Tests: `best_effort_records_never_take_the_entries_two_a_ledger_seat_keeps` (`crates/engine/tests/trigger_heap.rs`), `best_effort_exits_never_take_the_heap_room_that_keeps_every_seats_pair`, `a_best_effort_exit_never_takes_the_reserve_of_its_page_and_a_pair_into_places_needs_none` and the property test `with_a_heap_twice_the_ledger_a_holders_pair_is_never_refused_for_room`, whose interleavings include best-effort exits and exits sent with orders (`crates/engine/tests/exits.rs`).

### 7.5 Why an indexed heap, not lazy deletion

Lazy deletion leaves dead entries inside the heap. A dead entry can only be recognised by reading the record's page, and the call that must make room (a placement) holds only the pages it was given, not the home pages of other seats' entries. So bounded compaction cannot be guaranteed from the calls that need it. With the entry id stored in the record, removal is O(log cap) in the heap account alone, there is nothing dead to count, and no cleanup pass exists. The id table costs 52 bytes per capacity unit (against 96 for three 32-byte regions).

### 7.6 Compute bound

A removal or insertion is at most 13 sift steps at the largest size; at about 300 compute units a step that is `HEAP_OP` = 4,000 compute units (proposed, to measure). `MAX_HEAP_OPS` = 64 per transaction bounds heap work at 256,000 compute units. The setter floor is 16: one worst legal atomic step is the pop (1), up to 8 arms for the maker order in the fill (8) and the retry insert (1), 10 operations, plus 6 for cleanup; a lower value would stop every crossing before its first fill. Every heap operation, including the removal of an armed entry by a stale release, a promotion and an automatic reap, is counted against the budget **before** it is taken (14.3). A placement with 33 maker orders each arming 8 exits could need 264 inserts: the bounded-execution rule of 14.3 stops matching before the budget is exceeded, so the transaction is never refused for it.

### 7.7 Integrity (checked by `audit_heap_v4`, 12.7, locally)

Every live entry in the audited range names a record whose `where` equals the entry's region, whose `ent_id` equals the entry id plus one, and whose `(seat, slot, generation)` equal the entry's; each region range is a valid heap (parent not greater than child); `link` of each audited id equals its position. The **totals** (`len[1..5]` sum to `ent_bump - ent_free_len`, `records` equals the number of conditional records of the market) are not provable by an on-chain scan of the regions, because a dormant record and a placeholder change no heap array; they are checked by an off-chain census of the pool pages and the heap, which needs no additional on-chain account.

---

## 8. Home pages, handles, references, complete chains

### 8.1 Home page

Every pool record a seat owns (overflow positions, conditional records and placeholders of inline and overflow positions alike) lives on **one** page: `home_page(seat) = 1 + (seat mod Root4.home_pages)`, with `home_pages` = 8 and never changed. Page id is the page's `aux` and its seed.

- Page and seat are tied by arithmetic on public values: a keeper derives the page of any seat from its index. No private list, sidecar read or heap read is needed.
- A transaction can always name every page: `home_pages = max_tx_pages = 8`. A call given all eight pages cannot be refused for a missing page. A call given fewer succeeds if the pages it needs are present and otherwise reports the missing page. As built (4.1), a call that may value or fill a seat other than the caller's names the sidecar and all eight pages whenever the pool is on.
- The page is identified by its PDA, tag, `aux`, owner program, schema 1, ready 1 and length, never by position in the account list; two supplied pages with the same `aux` fail with `PageMismatch`.
- Unions: no instruction names more than 8 distinct pages.

### 8.2 Handles and typed references

A handle is `(slot = index + 1, generation)`; it is valid only on the home page of the seat that holds the reference. Nothing else references a slot.

| Holder of the reference | Field | Points to | Kind |
| --- | --- | --- | --- |
| sidecar row | `overflow_head` | first overflow position | 1 |
| overflow position | `next_position` | next position of the same seat | 1 |
| sidecar bucket `i` | `exit_head` | first member of an inline position's list | 2 |
| overflow position | `exit_head` | first member of its list | 2 |
| conditional record | `next` | next member of the same list | 2 |
| heap entry | `(seat, slot, generation)` | the record, a non-owning copy | 2 |

The book, the view, the NWX3 records and the vault never hold a handle. A snapshot in a view is a copy; it never keeps a slot alive.

### 8.3 Checks on every dereference

A dereference resolves the page by PDA, requires `page == home_page(owner_seat)`, then `resolve` (code `crates/engine/src/pool.rs:338-345`, which checks tag, kind and generation only). In addition, in this order:

1. `slot_header.owner_seat` equals the seat that holds the reference;
2. subtype (byte 111) read first for a kind-2 slot;
3. for an overflow position: `incarnation` equals the sidecar row's, `market` equals the market sought, and the market is not also an inline tag of the seat;
4. for a conditional record: `market` equals the list's market;
5. before unlinking or cancelling: the predecessor's `next` (or the list head) equals the handle removed, full pair equality;
6. uniqueness is established **locally**, not by a seat-wide scratch set: every node checked by 1 to 4 has the checked owner, the checked market and subtype, and is reached through a bounded path (the head of one position's list, at most 66 nodes, a repeated index within that walk is `ChainIncomplete`); the overflow chain is walked at most 52 positions with the same checks; the market of each overflow position is unique by 8.5. No array is claimed to hold every index of a seat (3,636 slots would not fit the scratch). A full-graph audit is an off-chain census;
7. the terminal `next` is null exactly at the counted length (`exit_count + popcount(held)` for a list);
8. a stale or mismatching handle is `PoolStaleHandle` or `ChainIncomplete`, never silently skipped. A heap entry that disagrees with its record is `HeapCorrupt`.

### 8.4 Complete chains

Nothing may be hidden by leaving an account out of a call.

1. **A seat's positions.** `overflow_count` in the row. Any instruction that values the seat walks `overflow_head` through `next_position` and visits exactly `overflow_count` positions, each checked per 8.3, on the home page. Fewer, a cycle or a missing page is `ChainIncomplete`. The flat-debt tests of file 02 do not walk: they read `cross_open` (3.3).
2. **A position's list.** `exit_count` in the bucket or body plus the placeholders in `held` equals the walked length wherever it is walked. A position with `exit_count != 0` is in use.
3. **A market's heap.** One heap account per market; `fire_triggers_v4` requires it.
4. **The seat.** A seat is released only when `holds_nothing_v4` (3.6).
5. **Fill-time exception, the only one.** A maker whose home page the caller did not supply and who has overflow positions or conditional records in this market is not valued and not filled: matching stops before that maker (14.3). A maker with neither needs no page. A maker is never treated as having no positions.

### 8.5 Uniqueness by market

A seat has at most one position record per market, inline or overflow. Before claiming any position slot for market `m`, the call checks the four inline tags and walks the overflow chain (at most 52) for `m`, and an **existing inline tag of `m` in any mode** ends the search: the claim uses that slot or fails with `MarginModeLocked`; it never opens a second record in another slot. It is checked by market, not only by index.

---

## 9. Admission: capacity follows use

### 9.1 The rule

There is no per-seat limit on pool slots and no commitment. A seat that holds nothing holds nothing. Admission is by use, in two tiers:

1. **The guaranteed tier: the market slot and its two protection places, claimed together where the page has the room.** While places are open for its market (6.6), a call that claims a market slot of a seat other than seats 0 and 1 whose list is empty claims the slot (an inline tag, or an overflow body) **and** the two placeholders of 6.6 P1 on the seat's home page; the heap is not asked. The page rule is the pool's own: the places need `available - reserve >= claims` for every slot the call takes on the page (2 for an inline slot's places, 3 for an overflow position's body and places), where `available` is the free list plus unused slots of the page, retired slots excluded, and `reserve` the page's, and the page's exit limit must hold the places. If the places do not fit, the slot is claimed without them, an order and a takeover alike, and its pair is best effort until a later call claims them (6.6 P1, P7); only the overflow body itself refuses an order, with `PoolFull`, `PoolReserveOnly` or `PoolKindLimit` before any byte is written (4.1 item 4). A slot that comes into use while places are closed claims its body alone, as 4.1 item 4 says.
2. **Best effort: everything else.** A further exit, an exit on a slot that holds no place of its kind (6.6 P6, P7), a dormant child, a stop entry: one pool slot each, claimed only when the page rule above holds for it and `records + 1 <= cap`, the limits of 6.4 hold and the gates are set. Each can be refused with `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`, `HeapFull`, `ExitLimit` or `FeatureGateClosed`, nothing stored, and no other seat's behaviour appears in the refusal other than a full page or heap. A placement that would exceed `exit_limit` first reaps the owner's own stale members of that market (bounded by 6.8), then checks.

### 9.2 Guarantee (a), stated exactly

A seat that holds a market slot (inline or overflow) with its two places (6.6), while the gate `attached_exits` is set and the call's mark purpose of 12.2 is satisfied, can set one standalone take profit and one standalone stop loss on a non-flat position there **without any admission check on the page**: each takes its place (P2) and claims no slot, so no state of the page refuses it, whatever other seats hold there. The heap still counts them (7.4), and a heap of two entries per ledger seat, which `set_features_v4` and `set_trigger_v4` require (7.4 as built, `HeapShort`), always has room for them: a seat holds at most one take profit and one stop loss of a market, stale ones included, because a set first releases the seat's own stale records on that market. So what other seats do, on the page or in the heap, never refuses the pair; only the specs themselves (`ExitInvalid`), the limit of one exit of each kind (`ExitLimit`) and the gates can. Not guaranteed: more than that pair per position (refused, `ExitLimit`), exits on a slot that holds no places (6.6 P1, P6, P7: a slot whose page could not give its places when it was claimed holds none until a later call claims them), stop entries, and dormant children of an order. As built, more than the pair is allowed, up to eight exits a position, and is best effort (6.6 P2 as built): a best-effort exit takes neither a place, nor the page's reserve, nor the heap entries kept two a ledger seat (7.4 as built), so it never makes another seat's pair, or a takeover, refused for room; a ninth is `ExitLimit`, and "the limit of one exit of each kind" above reads as that limit. The first take profit and the first stop loss an order carries (12.3a) take the places too.

This is weaker than a reservation per seat: it does not promise that a seat's later optional requests succeed, and a page full of other seats' slots and best-effort records can refuse a new open until a page is grown or stale records are reaped. It is also what makes capacity follow use: an empty seat costs nothing, and the operator grows a page only when use requires it.

### 9.3 Heap holders per market

A market slot takes no heap place: its places are on its page, and a placeholder has no entry (6.4a). The heap holds exits alone, at most two of each seat on the market that are not best effort (12.3 as built, with up to eight exits a position: 6.6 P2 as built), and best-effort records only in the entries beyond two a ledger seat (7.4 as built), so a heap of `2 * Exchange.seat_capacity` entries holds the pair of every seat at once, whoever holds what and however many best-effort exits anyone sets, and the heap never limits who may hold a market slot (7.4 as built). The largest heap as built holds 68,991 entries (`HEAP_MAX_STEPS` 352 growth steps, `HEAP_MAX_ENTRIES`), two a seat for a ledger of the most seats the program allows, 34,492, which need 68,984; 351 steps would hold 68,795, short of it, and the build fails unless the maximum holds them. The launch ledger of 2,048 seats needs 4,096 entries, 21 steps and 214,044 bytes; a ledger of 8,192 seats needs 16,384, 84 steps, 16,463 entries and 856,140 bytes; the most, 3,587,596 bytes (7.4 as built; `crates/engine/tests/trigger_heap.rs`, `a_heap_grown_in_steps_to_two_entries_a_seat_of_the_largest_ledger_keeps_its_entries_and_fills`). Ids are u32 and the heap's index arithmetic is in u32 and usize, so none needs a wider field. Root4 publishes the steps in `heap_steps` (the low eight bits) and `heap_steps_high` (the ninth, file 06 4.2).

### 9.4 Counting

Slots held by a seat on its home page (derived): inline slots in use with places `u`, overflow positions `o` of which `p` hold places, exits that hold no place `b`: `2u + o + 2p + b` pool slots, and one heap entry per exit. An exit that takes its place adds no slot. Worst case as built (`MAX_POSITIONS` = 12: four inline and eight overflow positions, all with places): `8 + 8 + 16 = 32` slots, whether no exit is set or a take profit and a stop loss are set on every position (24 heap entries); the same seat with no places holds 8 bodies and one slot per exit, 8 to 32.

**What the places cost, and who pays** (derived; a slot is 128 bytes, 16 of header and 112 of body, at 32 lamports a byte of rent as in 4). Per market slot: two slots of its seat's home page, 256 bytes or 8,192 lamports of the page's rent, held for as long as the slot is in use whether or not an exit is set, and nothing in the heap. Per seat: at most twelve market slots, so at most 24 places, 3,072 bytes or 98,304 lamports. Per market: the places of its holders, 256 bytes each (524,288 bytes, 16,777,216 lamports, if all 2,048 seats hold it), spread over the eight pages; and the heap of two entries per seat that the guarantee rests on (7.4 as built), 52 bytes an entry, 104 a seat: at 2,048 seats 21 steps, 214,044 bytes and (214,044 + 60) * 32 = 6,851,328 lamports, paid whether or not anyone sets an exit. The exchange pays all of it, as the rent sponsor of `add_pool_page_v4`, `grow_pool_page_v4`, `add_heap_v4` and `grow_heap_v4` (12.8), which only the admin sends; a trader pays no rent and no fee for its places, and a set of its pair writes no new account. The places draw on the pages' supply, so their cost shows as page growth (9.5): a page of the launch's 4,400 slots holds 137 seats at twelve markets each with their places (4,400 / 32), against the 256 seats of 2,048 homed on it, and the operator grows it as use requires, to at most 32,768 slots; until it does, a page that cannot hold a slot's places refuses the order that would open it (6.6 P1), never the pair of a slot that holds them.

### 9.5 Provisioning

The launch provisioning is 8 pages of 4,400 slots (4,506,624 bytes, 144,227,328 lamports). It is not allocated to seats. The operator grows a page when its free supply (free list plus unused, minus reserve) is below 20 percent, one call per 80 slots; a page of 32,768 slots is the maximum and 8 of them are 33,555,456 bytes. The loaded bytes of eight pages at the maximum already take half of the 64 MiB limit with the ledger and sidecar (13.3), which is why the page size is the limit, not the format maximum.

As built, the growth goes through `make local-pool-pages`, `make rehearsal-pool-pages` and `make mainnet-pool-pages` (`ops/pool-pages.ts`): without arguments each prints every page's free slots above its reserve; with `PAGE=<1 to 8>` and `SLOTS=<1 to 80>` (80 unless given) it simulates `grow_pool_page_v4` as the admin, stops on a refusal, and sends only with `APPLY=yes`. A page is sealed (read: program only), so the supply is read where anyone can read it: `publish_pool_supply_v4` (12.9) copies each page's capacity and free slots above its reserve into the root record. While the pool is on, the keeper sends that call at its release cadence, then reads the root record and alerts on a page with under 30 percent of its slots free above the reserve (the alarm at 70 percent used of 18, item 2), until a read finds it grown. When the pool is on and the keeper can read no page's supply (the call failed, or the root record holds none), that is an alert of its own, so a keeper that cannot watch the pages never reads as one whose pages are fine. The tool reads a page itself where the network serves it, which the local network's port does, and otherwise shows the supply the root record holds, as last published.

### 9.6 What a full page or an exhausted heap does

| Event | Needs a new slot | When refused |
| --- | --- | --- |
| A fill on an existing position (maker or taker) | **Never.** The market slot and its placeholders were claimed when the seat's first order or stop in that market was admitted; records exist, dormant, from placement. A taker's fill that opens a position where the seat has none stages a body and claims at apply (14.2); it is refused up front by step 1 of placement (the tier-one rule of 9.1) before any fill. | Never after admission |
| An armed exit firing (a reduce-only order) | **Never.** | Never |
| A reduction or close | **Never.** It may release slots. | Never |
| A stop entry firing and converting to an order | **Never.** Its market slot was claimed at placement; the order rests on it. | Never |
| Setting the take profit and the stop loss of a position whose slot holds its places | **Never**: each takes its place (P2); one heap record each, which a heap of two entries per seat always has (7.4 as built). | Never for room (gate `attached_exits` and the mark purpose permitting) |
| Setting an exit on a slot that holds no place of its kind (6.6 P6, P7), a dormant child or a stop entry | One record slot and one heap place. | `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`, `HeapFull`, `ExitLimit`, `FeatureGateClosed` |
| Opening a position or resting an order in a market where the seat has no slot in use | The market slot (an overflow body when no inline slot is free) plus, while places are open, two placeholders: 2 or 3 slots, no heap place. | `PoolFull`, `PoolReserveOnly`, `PoolKindLimit`, `FeatureGateClosed` (`new_claims`) |
| A stop entry on a market with no position | The market slot plus two placeholders, then the entry's own slot. | as above |
| A liquidation takeover | When the liquidator holds no slot of the market and no inline slot is free: one slot of its home page, an ordinary claim while the page has a free slot above its reserve, else claimed **privileged**, so it may use the page's reserve. Anyone may liquidate, and a page that has reached its reserve never blocks a liquidator's first reserve slot; no other claim is privileged. A slot the takeover brings into use claims its two places too while places are open, but only when they fit above the reserve beside the takeover's own claims, never from the reserve (6.6 P7). | A page with no free slot at all, the kind limit, a liquidator already at `MAX_POSITIONS`, or a liquidator that already holds a reserve slot when the takeover would need another: the outcome `LiquidatorSlotsFull`, never an error, so the target's call still succeeds (the backstop of the money part is not built). Places that do not fit are never a refusal: the slot holds none. |

A privileged claim is reachable only inside a takeover that moves a position from a liquidatable target, and its slot goes back through the ordinary release when the liquidator's position there is flat. **One seat holds at most one reserve slot at a time.** The mark is `flags` bit 0 of the slot's header (4), set by a privileged claim that took a slot from the reserve and cleared by the release that frees the slot, so it lasts exactly as long as the position. A takeover that would need the reserve while its liquidator holds a marked slot on its home page, or has a privileged claim pending in the same call, is `LiquidatorSlotsFull` and changes nothing; a takeover that finds a free slot above the reserve claims an ordinary slot, which is not marked and counts against nothing; and the seat's ordinary claims above the reserve are not affected by the mark. So one owner holds at most as many reserve slots of a page as it has seats homed there at once. A reserve slot does not cost a liquidation of its own: one target below maintenance at the mark can be taken over in each market it holds, and so feed several takeovers, but a liquidator seat that took one of them from the reserve takes the others only from slots above it, and gets a second reserve slot only after the first is released. What one target can put into the reserve is therefore bounded by the number of liquidator seats homed on that page, one slot each, not by the number of markets the target holds; each takeover still pays the penalty share to the insurance seat.

If a page ever reports a corrupt counter, the call fails with `PoolCorrupt` and changes nothing.

---

## 10. Protection quantity

### 10.1 Formula

`live` = absolute lots of the position the record sits on, when the position's current generation equals the record's `economic_gen` and `key_epoch == seat_epoch` and the record is bound; else 0. All arithmetic is in u64 with saturating subtraction.

- **Whole position** (flag bit 0): `armed = live`, whatever `executed` and `size` are; both are ignored and are zero at placement.
- **Standalone** (`parent_seq = 0`, whole flag clear, `size >= 1`): `armed = min(live, size - min(size, executed))`.
- **Parent-bound:** `entitlement = floor(cum_opening_fills * share_bps / 10,000)`; `armed = min(live, entitlement - min(entitlement, executed))`.
- **Unbound:** `armed = 0` (as built no record is unbound, 6.5).

`executed_lots` is subtracted once, from the entitlement, never from `live`. The rounding is on the cumulative total, so it never accumulates per fill; the unassigned lot of an uneven share stays unprotected (dust). Placement requires `floor(order_lots * share_bps / 10,000) >= 1` for every parent-bound record (and for a stop entry, `lots`), else `ExitInvalid`. The sum of take-profit `share_bps` of one parent is at most 10,000; stop losses are independent.

### 10.2 Release

- Standalone: released when `executed >= size` (`size >= 1`).
- Whole: never spent, whatever its counters say; released only when stale by the first three conditions of 6.7.
- Parent-bound: **zero entitlement is not spent.** If `executed >= entitlement` and `parent_done` the record is released; if `parent_done` is clear it is WAITING (kept, not in the heap) and arms again when `cum_opening_fills` rises.

### 10.3 Vectors (every one a required test)

1. Entitlement 10 (cum 10, share 10,000), executed 6, live 4: `min(4, 10 - 6)` = 4.
2. Entitlement 10, executed 6, live 3: 3.
3. Entitlement 10, executed 6, live 20: `min(20, 4)` = 4 (exits do not grow with the position).
4. Whole position, live 20: 20, any `executed`; a whole record with `size = 0` and `executed = 0` is **not** stale (the old test `executed >= size` read `0 >= 0` as spent).
5. Standalone `size` 5, executed 5: 0, record released.
6. Standalone `size` 5, executed 2, live 3: `min(3, 3)` = 3; live 2: 2.
7. Parent order 10 lots, share 3,333, cumulative fills 7: `floor(7 * 3,333 / 10,000)` = 2. At cumulative 10: `floor(33,330 / 10,000)` = 3. Fills of 3, 4 and 3 give 0, 2 and 3 by the cumulative rule; rounding each fill alone would give 0, 1 and 0. The rounding is only ever on the cumulative.
8. Zero entitlement: cum 1, share 3,333: `floor(3,333 / 10,000)` = 0, armed 0. Parent still resting: record WAITING, not released. After `parent_done`: released.
9. Eight children of a stop entry, take profits of 1,250 bps each (sum 10,000), entry `lots` 8: each `floor(8 * 1,250 / 10,000)` = 1, accepted. With `lots` 7: `floor(8,750 / 10,000)` = 0, `ExitInvalid`. After the entry fires and fills 5 of 8: `floor(5 * 1,250 / 10,000)` = 0 each, armed 0; at 8: 1 each.
10. Flip: a long 10, parent sells 14 in one fill. Counted lots 4 under the new generation (position short 4), generation bumped once. A record bound earlier under the old generation is stale.

---

## 11. Claiming, releasing and the flat stop

### 11.1 Claim and release of a position

1. Claim an overflow position (never before checking the inline slots and the market, 8.5): require gate `new_claims`, then the tier-one rule of 9.1 (3 slots while places are open, 1 otherwise; the heap is not asked). `Pool::claim::<PositionKind>(seat, privileged = false)` on the home page; zero body; set `market`, `incarnation`, `economic_gen = 0`; `next_position = row.overflow_head`; `row.overflow_head = handle`; `overflow_count += 1`; at the end of the call, while places are open, claim the two placeholders and set `held = 0b11` (6.6 P1).
2. An inline claim (`claim_slot`) takes a free inline slot (never a husk) and is refused only by the tier-one rule (its 2 places while places are open) or `new_claims`. A cross order takes a free inline slot before an overflow one (money part).
3. Release an overflow husk or an ended position: walk from the head to find the predecessor (at most 52), relink, release its placeholders (P5) and `Pool::release`, `overflow_count -= 1`. Seat 1's positions (the only pinned ones) are never released. A position with `exit_count != 0` is never released.

### 11.2 Claim and release of a record

Claim: gate `attached_exits` (exit) or `stop_entries` (stop entry), gate `new_claims` for a best-effort record; `records + n <= cap`; the limits of 6.4 and 9.1 tier two. A placement that would exceed `exit_limit` first reaps the owner's own stale members of that market (bounded by 6.8), then checks. Order of effects: position slot first, record slots next, then heap inserts. The record is pushed at the head of the list: `next = head`, `head = handle`, `exit_count += 1`.

### 11.3 A stop entry on a market where the seat holds nothing

It takes an inline slot if one is free, else an overflow position (flat), by 11.1 and with the placeholders. The slot is claimed at **placement**, never at fire. The stop entry and its children are members of that position's list. The slot stays in use until the list is empty, so the flat stop survives. Uniqueness by market holds (8.5).

---

## 12. Instructions of this part

Notation: `(s)` signer, `(w)` writable, `(r)` read only. `W` counts writable accounts including the fee payer. Keys count the program. `X` is exchange (r), root4 (r). Every instruction is `ActiveOnly` and needs `core4`; more gates are named. Arguments are in order, with byte widths.

### 12.1 Order-key common arguments

`expires_at i64` (8), `replacement Pubkey` (32), `client_order_id u64` (8), `market_id u8` (1): 49 bytes, then the instruction's own.

### 12.2 `ExitSpec` (48 bytes)

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | kind: 1 take profit, 2 stop loss |
| 1 | 1 | flags: bit 0 whole position |
| 2 | 2 | share_bps (0 for standalone and whole; 1..=10,000 for an order's exit) |
| 4 | 4 | size lots (standalone, otherwise 0; a whole spec with a non-zero size is `ExitInvalid`) |
| 8 | 8 | trigger_price |
| 16 | 8 | worst_price (0 means default) |
| 24 | 8 | expiry |
| 32 | 16 | secret |

Total (derived): 48, including the standalone `size`. Eight specs are 384 bytes. The list is `exits_len u8` then specs.

Validation (each failure `ExitInvalid` and nothing stored): kind valid; trigger and worst price non-zero, on tick, at most `MAX_PRICE` (code `crates/engine/src/state.rs:80`); trigger on the correct side of the usable mark (not already crossed); worst price on the adverse side of the trigger; a worst price of 0 becomes 25 bps from the trigger for a take profit and 1,000 bps for a stop loss, **rounded away from the trigger to the next tick** (a take profit sell at trigger 1,000 on tick 10 gives 997.5, which rounds to 990), and the spec is refused when that tick is below tick one or above `MAX_PRICE`; trigger within 80 percent of the mark; standalone: a non-flat position, `1 <= size <= live` or the whole flag; order-bound: `share_bps` set, `floor(lots * share_bps / 10,000) >= 1`, the sum of take-profit shares at most 10,000, count at most `min(exit_limit, ATTACH_MAX_PER_CALL)`; a close below the market minimum is allowed when it closes the whole position and refused as `unfillable` otherwise (as code `crates/engine/src/triggers/rules.rs:155-168`); expiry zero or later than now; a usable mark (D4); the gate `attached_exits`. A take profit and a stop loss on the wrong sides of each other are refused, as in NWX3 (the crossed-pair rule, code `crates/engine/src/triggers/rules.rs`). The order band is **not** checked at placement: the band moves with the mark, and a default stop loss sits 1,000 bps past its trigger, outside a 500 bps band at any mark, so a band test here would refuse every default stop. The fire pulls a worst price that lies past the band around the mark it fires at back to the band's edge (12.4 step 4): a sell's floor below the band rises to it, a buy's ceiling above the band falls to it. A worst price inside the band, or on the far side of the mark (a sell's floor above the mark, a buy's ceiling below it), is left as it is, so such a close fills only once the book reaches it and the record waits in the retry region until then (12.4a). A whole-position close that cannot be clipped is a permanent refusal there.

**Malformed input or refusal.** A spec whose bytes contradict themselves is malformed and fails the transaction with `ExitInvalid`: a kind other than 1 and 2, a flag bit other than bit 0, a whole spec with a non-zero `size`, a non-zero `share_bps` in a standalone call, or a list of the wrong length. These depend on no private state. Every other refusal depends on the seat's position, records, page or the market heap, and is written to the trader's view as the call's result (`status` refused, `code` the error number), with the transaction succeeding and nothing else stored, so a failed transaction tells a prober nothing about the seat (DESIGN 3, as NWX3 `set_trigger` does): a refused spec (`ExitInvalid`), the list limit (`ExitLimit`), a full page (`PoolFull`, `PoolReserveOnly`, `PoolKindLimit`) and a full heap (`HeapFull`).

As built: the list is an Anchor vector, a `u32` length then the specs, in place of the `exits_len u8` byte, and it holds one to eight specs (`EXITS_PER_CALL` = 8); a list of none or of more than eight is malformed. A set naming `r` risk pages is `859 + 33 r + 48 m` bytes with `m` specs, one signer, the order key paying (derived), so a base-chain packet of 1,232 bytes holds `floor((373 - 33 r) / 48)` specs, two at seven pages and seven at one, 40 bytes fewer beside a compute budget instruction; a rollup transaction holds all eight. Standalone exits only: a take profit or a stop loss, of the whole position or of a fixed `size`, on a position held in an inline slot or in the pool. An inline slot's list is headed by its sidecar bucket and an overflow position's by its body (offsets 56 and 72, as the bucket's 8 and 16), and the record binds the generation of the one that holds the position: the slot's `slot_gen`, or the body's `economic_gen`. A position carries at most `EXIT_LIMIT` = 8 exits, of any mix of kinds, that still protect it or wait for their order's fills: the specs of the call are counted with the exits already on the position, so a ninth is refused with `ExitLimit`, exactly as several calls would refuse it. Several take profits at different prices with fixed sizes ladder a position out, and several stop losses fire on their own; their sizes may sum past the position, since each closes at most what is left when it fires (10.1). Of each kind, the first exit takes its place or is guaranteed (6.6 P2 as built); the others are best effort. The crossed-pair rule compares the specs of the call with each other and with the exit of the other kind the position still holds: a long's take profit must be above its stop loss and a short's below it, else `ExitInvalid` (between two specs of one call it cannot fail, since both are judged at one mark and neither may be crossed). The worst price of 0 is the kind's default above; a fixed `size` of 0 or above the position's lots is `ExitInvalid`, as is a fixed size below the market's smallest order at the trigger or at the worst price (`max(min_size, ceil(min_notional / price))`) unless it is the whole position. A list's specs are judged one by one, then the limits, then room for all of them on the home page and in the heap, and they are stored all or none. A spec whose kind's place its slot holds takes it (6.6 P2) and claims no slot, so the page is asked only for the specs that do claim one, and a pair that goes into its places is never refused by the page; every spec counts one heap record. Any other exit is a best-effort record (9.1), which needs one of the heap's best-effort records too (`HeapBestEffortFull`, 7.4 as built).

### 12.3 `set_trigger_v4` (order key)

Adds exits to an existing non-flat position. Gates: `attached_exits`, `new_claims` (the latter only for a best-effort record).

Accounts: order_key (s, w), view (w), exchange, root4, ledger (r), sidecar (w), market_ext (r), heap (w), risk page of the market (r), the seat's home page (w). `W` = order_key, view, sidecar, heap, page = **5**; accounts 10; keys 11 (derived). Arguments: the common 49 bytes, `exits_len u8`, `ExitSpec[exits_len]` (at most `ATTACH_MAX_PER_CALL` = 8; at most 8 * 48 + 1 + 49 = 434 bytes with the 8-byte discriminator 442).

Work: validate every spec (no state changes); reap the position's stale members (always when the place of a kind is not held by a placeholder, and when the limit would be reached); check limits, `records + n <= cap` for all `n` new records, those that take a place included (7.4), and the page for the slots claimed; convert placeholders (P2) and claim the remaining record slots best effort and link; bind standalone exits to the current generation; arm (heap insert) each. All or nothing. The ledger is read only: this call changes no byte of the Seat (the seat `version` does not move).

Worst case (derived): `n = 8`: list walk 66 * 450 = 29,700, 8 claims 5,600, 8 inserts 32,000, total about 67,300 compute units. Loaded bytes: ledger 10,485,616 + sidecar 4,415,072 + one page 563,328 + heap 30,588 + view 4,856 + exchange 596 + root4 256 + extension 256 + risk page 800 = 15,501,368 at launch; with the maximum page and a heap of 8,192 entries (4,194,432; 426,048) 19,527,932, and with the as-built largest heap (3,587,596) 22,689,480 (derived).

As built (`instructions/v4_triggers.rs`), the account list is chosen so that no public account's signature list tells an exit call from an order (DESIGN 1, limit 5): the ten accounts of `place_order_v4`, in its order and with its flags (order_key (s), view (w), exchange, root4, ledger (w), market (w), book (w), price feed (r), tape (w), stats4 (w)), then the market's heap (w), which is sealed and so names nothing anyone outside can read; then the remaining accounts of `place_order_v4`, the risk pages by rising page number and, the pool being on, the sidecar and all eight pool pages (w). The pool must be on: without it the call fails with `ChainIncomplete`. The market account and price feed are read for the tick, the band and the usable mark (`MarketRisk::usable_mark`, until the sessions of file 05 give the purpose `exit_fire`); there is no market extension yet, so the list limit is a constant. The ledger is writable for the list's sake. A set changes no byte of the Seat and does not move its `version`. The release of stale records below never gives a body back either: it releases only records of the seat on the set's market, where the seat holds one position (8.5), and a set is refused before it unless that position is live, so a body it empties is still in use. Gates: `attached_exits` (bit 2), open only while `new_claims` and `core4` are set too, else `FeatureGateClosed` 194, a transaction error since Root4 is public (file 06 3.2); and the call runs while the exchange is paused, as NWX3 `set_trigger` does: a pause stops trading, and an exit set under it waits. A set writes one result a spec, in the order of the list, and each result's `order_seq` is its record's stored handle as one u64, `slot | generation << 32` (3.3), which `cancel_trigger_v4` takes back; a refusal writes one result. The list's limits count only the exits that still protect the position (6.7), so a stale exit never answers a set with `ExitLimit`; a refusal found by the specs or by the limits writes nothing. Then the set releases the seat's own records on the market that no longer protect a position (engine `set_exits` through `reap_exits`), which leaves room on the page and in the heap for the new ones, a stale exit that held its place giving it back as a placeholder (6.6 P4), and only then asks for that room; a refusal for room keeps that release. The page is asked only for the slots the set claims (engine `no_room`): a spec that takes its place claims none, so a set whose specs all go into their places is never refused by the page, whatever its free slots, reserve or exit limit, and the heap check that remains cannot refuse it at two entries per seat (7.4 as built). The set also refuses with `HeapShort` 207 while its market's heap holds fewer than two entries per ledger seat (7.4 as built), a transaction error since the root record is public. Measured (local, `tests/v4/protection.ts`): with all seven risk pages and the pool, 27 accounts and the program, 28 keys, 18 writable with the order key paying, for one spec or two, on a position inline or in the pool. Compute units: 123,459 for one stop loss at 111 seats; 132,979 for a take profit and a stop loss in one call at 121 seats; 131,005 for one stop loss on a position held in the pool at 125 seats.

### 12.3a Exits sent with an order (as built)

`place_order_v4` carries up to eight exits after its `OrderInput` (file 07 3.2 as built), open only while `attached_exits` is (`FeatureGateClosed` otherwise, a transaction error). The order then names the market's heap (w) as its last remaining account; an order with no exits names none and reads no bit for them, and `liquidate_v4` names no new account. Each spec is an order's spec of 12.2: `share_bps` of what the order opens, or the whole of it (`share_bps` 10,000 as stored, 6.3 as built), and the take profits' shares sum to at most 10,000.

- **Judged before the order runs** (engine `check_attached`): the specs on their bytes (`ExitInvalid`, more than eight `ExitLimit`: transaction errors), then on the seat: an order that would close or reduce the held position is `ExitOnClosingOrder` (209), and the limits and room of 12.2 as built, counted as if the order opened the position, with the seat's own stale records reaped first. A refusal on the seat refuses the whole order as one `place` result only the owner reads, `status` refused and `code` the error, and nothing but that reap is stored. A reduce-only order with exits is `InvalidOrderFlags` (file 07 R1).
- **Given to what the order did** (engine `attach_exits`): each spec covers its share of the lots the order opened (`floor(opened * share_bps / 10,000)`), armed in the heap at once and bound to the generation the order's slot has when the order is placed; an order that rests carries the rest to its fills, each maker fill crediting `cum_opening_fills` of its records (`credit_parent_fills`) of that generation only, and the resting order is marked as carrying exits (`ORDER_FLAG_ATTACHED`; no count is stored with it). A spec whose share of an order that does not rest rounds to no lot is not stored; an order that opened nothing and does not rest stores none. Once the order has run, each spec is judged again for its own room (engine `no_room`), since the order's own fills may have claimed on the same page: a spec that no longer has it is not stored and gets its refusal as its result, and the order and its fills stand; nothing refused here fails the order (`claims_that_land_on_the_page_after_the_check_refuse_an_exit_never_the_order_that_ran`).
- **Waiting records hold no best-effort room.** Of an order that rests having opened nothing, a spec that would be best effort (beyond the position's two places) is not stored and its result is `HeapBestEffortFull` 208: a record that waits for fills holds only the seat's own place or guaranteed heap entries, which every seat has whatever others do (7.4 as built), so no group of seats can lock a market's best-effort room with orders that never fill; the bound is zero best-effort records a resting order that has filled nothing, at no cost an attacker can pay to raise it (`an_order_that_rests_with_nothing_filled_holds_no_best_effort_room_for_its_exits`). An order that opened lots gets its best-effort exits as a set does. A waiting record takes no fire step either (12.4 as built).
- **Released** when the order is gone and nothing filled: a cancel, an expiry, a self-trade that takes it, the liquidation of the seat that cancels it or a flip of the position leaves its records judged stale by the next set, reap or fire on the seat's market, which releases them; a cancel after a partial fill leaves them covering the part filled. **If a position ends or flips while a parent order with attached exits still rests, the parent's remaining attached exits are released with it** (judged stale, 6.6 rule 4 as built), and its later fills open a position with no exits. No record of an order that never fills outlives a reap (`exits_sent_with_an_order_that_never_fills_hold_nothing_once_the_order_is_gone`), and one that has not filled never fires (`exits_sent_with_an_order_that_has_not_filled_never_fire`).
- **Results.** The order's `place` result, then one `set_trigger` result a spec in the order of the list: `order_seq` the record's stored handle, or 0 for a spec not stored for want of lots, or a refused result with the code for a spec refused for room once the order ran.
- **Sent in more than one transaction** (the SDK's `orderWithExits`, when the specs do not fit one packet): the order carries what fits and the rest follow as sets on the position, sized to the order's whole size; the SDK builds them from the order's result and sends none for an order that rested or filled in part.
- **Who may call, and what a hostile caller can try.** The order key of the seat, as for any order. Exits ride only on the caller's own order and position, a fill credits only the records of the resting order's own seat whose `parent_seq` names it, and a record of another seat is never read; the outcomes of another seat's exits show in no result or error of the caller's. The order's instruction data shows the number of specs, as a set's does.

### 12.4 `fire_triggers_v4` (no signer beyond the fee payer)

Accounts: payer (s, w), exchange, root4, ledger (w), sidecar (w), market (w), market_ext (w), book (w), tape (w), stats4 (w), heap (w), price feed (r), the seven risk pages (the market's page w, six r), home pages 1..8 (w). `W` = 1 + 2 + 6 + 1 + 8 = **18** (derived); accounts 27, keys **28** (derived: 12 fixed, 7 risk pages, 8 home pages, the program). Arguments: `market_id u8`, `max u8` (1..=`MAX_FIRES_PER_PASS` = 4; any other value is refused with `InvalidSettings` and changes nothing, as NWX3 `fire_triggers` refuses it).

Pass, in order:

1. Do nothing (success) unless the exchange is not paused, the market is perp, not paused and its heap and book match.
2. **Budget.** Before each step below the pass checks one combined remaining-work figure: heap operations used + the step's reservation `<= max_heap_ops` (a fire step reserves 2: the pop and the retry insert, plus the arms of the first maker that the fill loop will count by 14.3), list visits, distinct pages, and a compute floor. A step that does not fit is not started: the pass ends, success.
3. **Lanes.** A pass takes up to `max` fire steps. Each step takes the first eligible root in this order: the lane that leads first, the **retry lane** or the **depth lane** as the lead the heap keeps names it (as built below; the lane a step takes from hands the lead to the other), and the other lane when the leading one has nothing due; and, when `max >= 2`, the last step of the pass goes to the **stop lane** first if a due stop root exists.
   - **Retry lane:** the root of region 5 with `next_attempt <= now`, ordered by `next_attempt` then `tie` (first in, first out). If its trigger is currently crossed it fires; if not, it is moved back to its region (a promotion, counted against `PROMOTE_PER_PASS`, not against `max`) and the lane is tried again.
   - **Depth lane:** of the roots of regions 1 and 2, those that are due; take the **deeper** crossing (`mark - key` for region 1, `!key - mark` for region 2), ties by older `tie`, then lower seat.
   - **Stop lane:** regions 3 and 4, same rule, only when the session allows (`entry_fire`, D4).
   Exit lanes come before the stop lane except in the reserved step.
4. For a taken root: resolve (8.3). If the record is stale, release it and its heap entry (counts against `STALE_POPS_PER_PASS` = 8, not against `max`). Else compute `armed` (10.1) and, for an exit, place one reduce-only market order of `armed` lots at the clipped worst price (code `crates/engine/src/triggers/fire.rs:202-233`). A whole-position close that cannot be clipped is refused permanently; a raised order size (the market minimum) goes through the live reduce-only clamp before it is placed, so the order never exceeds the live position. Side opposite the position, up to `FIRED_ORDER_STEPS` = 10 fills and removals (or the exchange's step limit, capped at `TRIGGER_MAX_STEPS` = 16, where that is lower), validated and committed per fill as the order part defines; an order that stops on that budget is a partial fill (12.4a). Under a stop (the core switch closed, a market whose status is reduce-only, or a closed session), where a fill may only shrink its maker (file 07, R1), a resting order whose maker the fill could only grow is passed, and the passing shares the order's step budget: a step is 12 units, a fill or a removal of 3.6 costs 12, the first `FIRED_ORDER_REMOVALS` = 10 such orders cost 3 each (a quarter of a step, `HOLDS_PER_STEP` = 4) and are **held back**, and every later one, and any resting under a shared budget, costs 1 (`SKIPS_PER_STEP` = 12 a step) and is left as it was. The held-back orders are removed from the book, as an expired one is, their open lots back to their makers exactly as a cancel gives them, **only once the fired order fills behind them in the same attempt**, so an attempt removes only what stood between it and a fill, and an attempt that fills nothing removes nothing: a dust exit cannot clear a book. An order resting under a shared budget (order flag 4, the house maker) is never removed. So a fired order passes up to `FIRED_ORDER_PASSES` = 88 such orders and still fills the one behind them (10 removals at 3 and 78 skips at 1 are 108 units, nine steps, and the fill takes the tenth), more than the 64 that two seats may rest on a market (`MAX_OPEN_ORDERS` = 32 each). While the exchange is paused nothing fires (step 1). A record behind 89 or more such orders waits in the retry region until the wall thins (its makers cancel, its orders expire) or the stop lifts. **Compute (stated, measured by the story step below):** a fill of a maker at twelve positions costs about 78,000 units, so a unit about 6,500; a skip costs about 5,200 (README 5.1, the reduce-only walk) and a removal reads the maker as a fill does and gives back the order's open lots, about 15,000, under the 19,500 of its 3 units; so a fired order whose whole budget goes on removals and skips costs no more than one of ten fills. The removed order's maker gets no result in its view from the pass (the pass names no view of another seat); it sees the order gone from its open orders. For a stop entry, convert (6.6 rule 8) and place the order.
5. **Settle** (12.4a below). Each fire is a step with its own checkpoint, its own staging and its own apply (14.2): a refused fire restores only itself and the pass continues; after every successful fire the staged deltas, generation changes and list changes are flushed before the next root is selected.

12.4a Outcomes (preserving NWX3, code `crates/engine/src/triggers/fire.rs:416-467`): the **permanent refusals** are a closed set: `ExitInvalid`, the whole-position clip failure above, a band refusal of the price, a position that is gone or of another generation, and a margin refusal for a stop entry; a permanent refusal releases the record. `executed_lots += filled` (never for a whole record); if the record is then spent (10.2) it is released; otherwise it goes to RETRY with `next_attempt = now + TRIGGER_RETRY_SECONDS`, whether it filled part or nothing; no fill because the order is below the minimum sets `unfillable`; a refusal for margin sets `blocked`; a later success clears both. A stop entry that is refused for margin, size or band is released with its children, no retry. A **resource stop** (a missing page, the heap-operation budget, the list-visit budget, the compute floor, no usable mark, a closed session) is not an outcome of the record: the record keeps its place, is never released and gets no `unfillable` or `blocked` flag; a step that already popped the root reinserts it into RETRY with the same trigger and no flag, which the reservation of step 2 pays for.

A fire never claims. Fires on a usable mark only; a closed market fires nothing; a reopening market fires exits with the fresh synced mark and no stop entries (`exit_fire`, `entry_fire`: file 05 7.6).

Waiting bound (derived, with the assumptions stated): with a crank at least every `TRIGGER_RETRY_SECONDS`, the needed pages present, the mark crossing the record's trigger and a usable mark, a record in the retry lane waits at most `2 * ceil(R / max)` passes where `R` is the number of due retry records ahead of it, because the retry lane gets the first position on every second step and a retried record always returns to the back of the lane. **Not promised:** a bound against continuously arriving deeper crossings in the depth lane, and a bound for stop entries other than the one reserved step per pass. Both are weaker than the NWX3 cursor, which this part removes.

As built (`instructions/v4_triggers.rs`, engine `exits.rs`):

- **Accounts.** exchange, root4, ledger (w), market (w), book (w), price feed (r), tape (w), stats4 (w), heap (w), the instructions sysvar (r); then the risk pages of every perp market by rising page number (the market's writable) and the sidecar and all eight pool pages (w), as `place_order_v4` names them. There is no market extension yet. The fee payer signs the transaction and is no account of the instruction, as NWX3 `fire_triggers`; nothing is paid to it and nothing it names moves value.
- **Arguments.** `market_id u8`, `max u8`. A `max` outside 1..=4 is refused with `InvalidSettings` and changes nothing, as NWX3 `fire_triggers` refuses it: a scheduler's wrong constant fails loudly instead of looking like a market with nothing due.
- **What the caller chooses.** The market and how many fires, at most four. The program picks every record from the heap, the order of each is the owner's own (its seat, its secret, its reduce-only close at its worst price clipped into the bands), and the fills are at book prices. What bounds a fill is the worst price clipped into the bands, not the book a moment before: a fired sell fills no lower than the higher of its worst price and the band's floor (the mark less `band_bps`), a fired buy no higher than the lower of its worst price and the band's ceiling, and a caller who rests liquidity there can take the close at that price.
- **Alone in its transaction.** The call is refused with `FireNotAlone` unless the instruction the transaction is running is this program's `fire_triggers_v4` itself (one reached by another program, or by another instruction of this program, is refused) and every other instruction of the transaction is this program's `sync_price_v4` or an instruction of the compute budget program. Any other program is refused, so no other program can call `place_order_v4` beside the pass. So no caller can, in the transaction of a pass, sell into the better bids, directly or through another program, and then fire a stop into its own lower bid, or send a second pass. What it does not cover: a neighbouring transaction. A caller who sends an order in one transaction and the pass in the next can still arrange the book the close fills into; across transactions the program cannot tell who rested what, and what bounds the fill is the clipped worst price (above). NWX3 `fire_triggers` is unchanged.
- **Mark.** `MarketRisk::usable_mark` (healthy, fresh, above zero), read from the market's own price feed, the test liquidation uses; the session purposes of file 05 7.6 come with the sessions. No usable mark, a paused exchange or market, or a market that is not a perp: the pass does nothing and succeeds.
- **Lanes.** The retry lane and the depth lane of step 3; there is no stop lane yet. The heap keeps which lane leads the next step in bit 63 of `next_tie` (7.1), and a step whose leading lane has nothing to give takes the other's. The lane a step takes its record from hands the lead to the other for the next step, in the same pass or the next one, whoever sends it and whenever, so while both lanes have a record due they take steps in turn and neither waits more than one step: a sender who fires one step a pass, at times of its choosing, cannot keep either region waiting (`crates/engine/tests/exits.rs`, `passes_of_one_step_serve_retried_and_fresh_stops_in_turn_in_either_window`). A rule read from the clock alone could not promise that: with `max` = 1 a sender firing only in one half of the clock's cycle always got the same lane first. The retry lane is the root of region 5 once its `next_attempt` is not after now; a root whose trigger the mark no longer crosses goes back to region 1 or 2 by its direction (a promotion, at most `PROMOTE_PER_PASS` = 4 a pass and not a step) and the lane is tried again. The depth lane is, of the roots of regions 1 and 2 that are due, the deeper crossing, ties by the older tie, then the lower seat. A record tried in a pass goes to the back of region 5 at least `TRIGGER_RETRY_SECONDS` ahead, so no record is tried twice in one pass and none holds up the records behind it in either region. While the depth lane has a record to give, retried records take at most `ceil(max / 2)` steps of a pass: 2 of 4.
- **Stale roots** (6.7: epoch, expiry, generation, a position that is flat, gone, held elsewhere or on the side the record does not close, a fixed-size record whose `executed` has reached its `size`, a record no longer on its position's list) are released with no order, at most `STALE_POPS_PER_PASS` = 8 a pass, not counted against `max`. A release, of a stale record or of a spent one, that leaves an overflow body's list empty gives the body back once it is no longer in use (3.6 as built). Whenever a record goes because its position ended (a stale root, or a fired order that closed the position), the other records on that position's list that no longer protect a position go with it in the same step, uncounted against both budgets, up to `COMPANIONS_PER_PASS` = 12 in a pass: a list holds at most eight exits, so one close releases its other seven, and a pass whose closes would release more leaves the rest, which died with their position's generation, never fire and are released by the next set, reap or pass that meets them (`closes_in_one_pass_release_at_most_their_budget_of_other_exits_and_the_rest_wait_to_be_reaped`). A due root that waits for fills of the order it rides on (6.7: its position flat and of its generation, its order still resting) goes to region 5 with no order, at most `WAITING_POPS_PER_PASS` = 8 a pass, not counted against `max`: it never takes a fire step from a live exit behind it (`exits_waiting_for_their_order_take_no_fire_step_from_a_live_stop_behind_them`, `waiting_pops_have_their_own_budget_and_a_pass_that_spends_it_says_so`). Each of these four kinds of work keeps its own budget, and together they are also at most `CHORES_PER_PASS` = 12 a pass: stale releases, companions, waiting pops and promotions, about 15,350 units each (the measured worst pass, four promotions and eight stale releases beside a fire of ten fills, 1,152,987, less a pass of the fire alone, 968,781, over twelve, README 5.1); a pass that runs out of it with work due says so as `saturated` (`every_kind_of_work_beside_the_fires_shares_one_budget_a_pass`). Deciding whether an exit waits for the order it rides on reads the book side for that order; a pass reads at most `PARENT_ORDERS_PER_PASS` = 4,096 resting orders so, and a look that budget cannot pay for ends the pass, marked `saturated`, with the record left in its place in the heap, neither fired nor moved to waiting, so the next pass reaches it first: at about 25 units an order compared, at most about 102,400 units beside the 1,152,987, under 1,400,000. The bound (derived, to measure): twelve releases of about 5,150 units each (resolve, release and a heap removal) add about 62,000 to a pass, about 50,000 beyond the two-exit walk, so the costliest pass measured below, 864,006, becomes about 915,000, under 1,400,000. A released record that held its place gives it back as a placeholder (6.6 P4), and a slot that is then no longer in use releases its placeholders in the same step (P5), so a fire that closes a position leaves neither its exits nor its places behind.
- **The order.** A take profit of a long and a stop loss of a short fire when the mark rises to the trigger (region 1), the others when it falls to it (region 2); the order is the reduce-only close of the record's `armed` lots (10.1): the whole live position for a whole record, `min(live, size - executed)` for a fixed size. A close of the whole live position is raised to the market's smallest order at the clipped worst price, which the reduce-only clamp brings back to the position; a part of the position is never raised, so no order closes more than its record may, and a take profit and a stop loss of one position never close more than it holds between them.
- **Outcomes.** The fired order runs through `place_order_under` with the pool and `MinimumNotional::ClosingExempt` under the stop rule of the exchange's core switch, as a reduce-only `place_order_v4` does. An error of the order is judged by its class (engine `after_refusal`, `fails_the_pass` and `attempt_place`): (1) an error that came once the journal concluded, from the commit of the seats and the pool or from writing the book, which may have left either part way, fails the pass; so does (2) an error that says the call or the bytes are wrong and not the record: `MathOverflow`, `InvariantBroken`, `InvalidMarketParams`, `MarketMismatch`, `JournalFull`, `StepLimitTooLarge`, `MarketDataMissing`, `PoolStaleHandle`, `PoolCorrupt`, `PoolCapacity`, `HeapCorrupt`, `HeapCapacity`, `ChainIncomplete`, `RiskPageCorrupt`, `RiskPageMismatch`, `RiskRowMissing`. A failed pass is a failed transaction and changes nothing; retrying the record instead would hide the fault, and a caller who left a market's data out would push every due record back by the retry delay. Every other error is a refusal before the journal concluded, which put every seat and pool position back as it was, and the record is released or retried as follows. Tested per class in `crates/engine/tests/exits.rs`: `an_order_that_fails_for_the_call_and_not_the_record_fails_the_pass` (class 2, with a step limit, a journal and a market's risk row), `a_close_refused_for_margin_is_marked_blocked`, `a_part_below_the_smallest_order_places_nothing_and_is_marked_unfillable_until_it_fills`, `an_order_refused_for_a_reason_that_may_pass_is_retried_with_no_mark_and_fires_once_it_has` (a dislocated market of the owner), and `an_error_as_the_fired_order_is_concluded_fails_the_pass` (class 1, on a position inline and one in the pool: the owner's seat `version` at the top of its range, so the journal's conclusion cannot bump it). That error, `MathOverflow`, is in class 2's list too, as is every error the conclusion and the book's writes can raise, so the test shows the pass failing on an error raised once the journal concluded, not which of the two classes judged it. A permanent refusal has no test that reaches it: it needs a close of a live position on the side the record closes that the engine refuses for good, which a reduce-only market order at a worst price clipped into the bands never meets; it holds by the shape of the code (`after_refusal` releases). A fired order that stops on its own fill budget (`FIRED_ORDER_STEPS`) with lots left is an order that left part of its lots standing, below (`a_fired_order_fills_at_most_its_own_step_budget_and_its_record_is_retried`); under a stop it passes the resting orders it could only grow within its step budget, removes the first ten once it fills behind them, and the owner's own order on the same book still walks past them and leaves them (`under_a_stop_a_fired_order_removes_the_bids_it_cannot_fill_and_reaches_the_bids_behind_them`: 8 such bids and 2 lots behind them close in one attempt, each removed maker's money as it was; `a_fired_order_passes_every_order_two_seats_can_rest_and_fills_behind_them`: 64 such bids of two seats, 2 lots behind them fill, 10 removed and 54 left; `a_fired_order_fills_behind_as_many_blocking_orders_as_leave_it_one_step`: behind 88 one lot fills; `a_fired_order_that_reaches_nothing_it_can_fill_removes_nothing`: a wall of 89 stays whole over three attempts; `a_fired_order_walks_past_a_shared_budget_order_it_cannot_fill_and_never_removes_it`; `on_a_reduce_only_market_a_fired_order_removes_the_bids_it_cannot_fill_and_none_rests_again`; `under_a_stop_the_owners_own_order_still_walks_past_the_bids_it_cannot_fill_and_leaves_them`). A fixed-size record adds the lots its order filled to `executed` (offset 80); a whole record's is never touched. If the position is flat or of another generation afterwards, or a fixed-size record's `executed` has reached its `size` (10.2), the record is spent and released. A permanent refusal (the NWX3 set of `triggers/fire.rs`, a band refusal, or a worst price that cannot be clipped) releases the record. Any other outcome moves the record to region 5 with `next_attempt = now + TRIGGER_RETRY_SECONDS`, written at offset 24 of its body (6.3); it costs the step, and the pass goes on to the next due record in either lane. Those outcomes are: an order that left part or all of its lots standing; a part of the position below the market's smallest order at the clipped worst price, for which nothing is placed and the record is marked `unfillable` (flag bit 6), as it is for a refusal for size (`SizeTooSmall`, `NotionalTooSmall`); a refusal for margin, marked `blocked` (bit 7); and any other refusal that may pass, with no mark. Each attempt writes its own mark in place of the last, and an accepted order clears both. A marked record keeps its trigger, its size and its place on its list, and goes to the back of region 5 as any retried record does, so a mark never gives it a place ahead of another trader's due record: while the depth lane has a record to give, retried records, marked or not, take at most `ceil(max / 2)` steps of a pass (2 of 4), and each is tried at most once a `TRIGGER_RETRY_SECONDS`. Only a fired order that filled moves a public counter: the order count, the fills, the volume, the open interest and the tape do not change for one that filled nothing or was not placed. Beside them a pass that may have left work (engine `ExitPass::saturated`: it took every step it was given, or a budget for stale, promoted or waiting records ran out with a record due) adds one to Stats4's saturated-pass count, a u32 little endian in bytes 12..16 of its header (file 06 header aux; wrapping), counted over every market (`count_saturated_pass`, `a_saturated_pass_counts_in_the_stats_header_alone_and_wraps`). It tells anyone one bit a pass: that the market had at least that much due work. A resource stop cannot happen to a record as built: the call names every pool page, and the budgets of step 2 are the fixed counts above.
- **Measured** (local, `tests/v4/protection.ts`): with all seven risk pages and the pool, 26 accounts and the program, 27 keys, 17 writable with the fee payer (the instructions sysvar is read only). One stop that fills against one resting bid: 155,211 compute units at 111 seats. Four stops on inline positions in one pass, each filling against one bid: 240,150 at 116 seats. Four stops on positions held in the pool in one pass, each filling against one resting bid and giving its body back: 313,090 at 125 seats. A pass whose deeper stop fills nothing and goes to the retry region while the stop behind it fills against one bid: 177,027 at 118 seats. A pass of one fire whose order takes its whole fill budget, 10 one-lot bids of makers at twelve positions, the holder at twelve positions too (`tests/v4/pool.ts`, 108 seats): 806,774 on an inline position, 864,006 on a position held in the pool. On a reduce-only market the same story fires a stop behind 10 one-lot bids of long makers at twelve positions, which the first attempt removed and filled 10 behind them at its retry, each attempt reported by its line in `tests/v4/pool.ts`. That figure was measured before a removal waited for a fill in the same attempt; as built the first attempt passes the 10 bids (30 units of its 120), fills behind them and removes them, and the pool story also fires a stop through a wall of `FIRED_ORDER_PASSES` = 88 such bids, its line the measure of a fire whose budget goes on removals and skips. A pass fires at most `MAX_FIRES_PER_PASS` = 4 records and pops at most 8 stale ones beside them. Fires per transaction: at most four, one call a transaction (a second call is another instruction of this program, which `FireNotAlone` refuses).
- **Worst case, and the compute a caller asks for.** The costliest fire is an order that spends its own budget on fills against makers at twelve positions: a removal under a stop reads its maker as a fill does and then only gives back the order's open lots, with no valuation, no fill and no receipt, so it costs less than a fill. Measured in one transaction with `max` = 1 (above), the largest is 864,006 units, on a position held in the pool: 535,994 under the 1,400,000 a transaction may have. Beside its fire a pass may also promote up to 4 retried records and pop up to 8 stale ones, which those passes did not: about 116,000 more by the work below (34,000 and 82,400, derived), which leaves about 420,000. The whole of it in one pass with `max` = 1, four retried take profits moved back, eight stale stops of seats at twelve positions held in the pool released and a stop whose order fills its whole budget from makers at twelve positions, is the pool story's costliest pass (`tests/v4/pool.ts`), which must stay under `FIRE_COMPUTE_UNITS`. The order's own budget is what makes one fire fit: an order allowed the exchange's step limit of 16 such fills costs 1,189,169 alone (`place_order_v4` filling 16 makers at twelve positions), and a reduce-only sale that walks past an order's 96 bids costs 693,902 before it fills one (both measured, `tests/v4/pool.ts`). Four fires that each spend their budgets do not fit either, about four times the figure above, and two do not. So a caller asks for the whole 1,400,000 (`ops/keeper-layout.ts`, `FIRE_COMPUTE_UNITS`), and a pass that runs out of compute, which changes nothing, is sent again with half its `max`, down to one (`ops/upkeep.ts`, `passHalving`). Against such a book a caller can rely on one fire a pass, so the waiting bound above then holds with `max` = 1.
- **The crank.** The ops crank sends the pass on the next layout (`ops/crank.ts`): on each perp market whose heap exists with the pool on (its permission, which is public, says so: `ops/keeper-reads.ts`, `marketsWithHeaps`), with the market's price sync in the same transaction when the round has a newer observation to sync, the market has no pass in flight and its last such transaction did not fail, so nothing lands between the mark the sync sets and the pass (`syncedWithPass`), and otherwise alone at most every `FIRE_EVERY_MS`. Each pass asks for the fires the market's last pass that landed asked for (4 until one has). That transaction is sent once and waited on for at most half the round's deadline (`bundleWaitMs`). If it lands it was the market's pass for the round; Stats4's saturated-pass count read around it (`passCounter`, the SDK's `saturatedPassesOf`) says whether it may have left work, judged by the pass itself and not by how many orders it placed, and if it did the next passes follow on their own in the same round, up to 4 counting it, with the alert when the fourth is saturated too; another market's saturated pass in the same moment can only send one pass more than needed. On any failure of it (the program refusing the pass, the pass running out of compute, no answer in that time) the sync is sent alone at once, so a price never waits on a pass and a failed pass never counts toward giving up on prices; the market's next syncs go alone until one of its passes on its own lands, and its pass is started on its own with the round's other passes, after every sync, and halved if it runs out of compute (`passHalving`). A sync the program refused inside that transaction is logged as the sync's refusal and does not count against the pass. Each market's pass is its own transaction and its own task: a pass that fails is logged, holds back the crank's ping, and stops no other market. Measured on a market bound to a price account (`tests/v4/protection.ts`): the sync carries the mark past a stop no pass closed before it, and the pass in its transaction closes the position on that mark, 201,353 compute units for the two at 139 seats.

Work (derived, units of section 1): per fire 1 pop 4,000 + resolve 450 + release 700 + maybe a retry insert 4,000, about 9,200, and, when its order ends the position, the walk that releases the position's other record (resolve 450 + release 700 + its heap removal 4,000 = 5,150), about 14,350 outside the fills; 4 fires 57,400; promotions 4 * 8,500 = 34,000; stale pops 8 * 5,150 = 41,200, each with the same walk for its position's other record, 41,200 more; total about 174,000 compute units plus the fills (NWX3 measured about 173,000 per fire of 16 fills, three fires of four due placed, code `docs/DESIGN.md:367-373`). Heap operations at most 4 * 2 (pop, retry insert) + 4 * 2 (promote pop, insert) + 8 = 24 <= 64 before the arms of the fills, which 14.3 counts. Loaded bytes: ledger 10,485,616 + sidecar 4,415,072 + eight pages 4,506,624 + heap 30,588 + market 160 + extension 256 + book 131,160 + tape 28,712 + stats4 928 + feed 176 + seven risk pages 5,600 + exchange 596 + root4 256 = 19,605,744 at launch; at the maximum (eight pages 33,555,456, heap 426,048) 49,050,036, and with the as-built largest heap (3,587,596) 52,211,584 (derived). Under 67,108,864 (the 64 MiB limit, measured, local).

### 12.5 `cancel_trigger_v4` (order key)

Accounts: order_key (s, w), view (w), exchange, root4, ledger (w), sidecar (w), heap (w), the seat's home page (w). `W` = **6** (derived: the ledger is writable because a cancel of the last record of an overflow position no longer in use gives the body back and lowers Seat byte 122, as a reap does, engine `cancel_exit`; a record never holds or releases a bucket's cash, which only a position, open lots and resting orders keep, file 02 4.9 item 3); accounts 8; keys 9. Arguments: the common 49 bytes, handle (8: `slot u32`, `generation u32`). Never claims. Allowed with every optional gate clear.

Work: resolve the handle (8.3); require `owner_seat` and `market` match; walk the list to the predecessor (at most 66); unlink; remove the heap entry if `where != 0`; release or convert to a placeholder (P4); decrement `exit_count`, `records`. Cancelling a **stop entry** releases its DORMANT children in the same instruction (walk once, at most 66, children at most 8). Cancelling a **child** of a stop entry decrements that entry's `child_count` (found by `tie`). Cancelling a bound child of a resting order is allowed and changes nothing else. If the slot ends its use, the slot and its placeholders are released (P5). Worst case (derived): walk 29,700 + 8 children * 1,150 = 9,200 + heap 4,000 + release 700 = about 43,600 compute units. Loaded: 15,500,312 at launch (the ledger is the same size writable), 19,526,876 at maximum (derived).

As built (`instructions/v4_triggers.rs`, engine `cancel_exit`):

- **Accounts.** Exactly those of `set_trigger_v4` (12.3, as built), so a set and a cancel cannot be told apart by their account lists either: the ten accounts of `place_order_v4`, the market's heap (w), the risk pages of every perp market and, the pool being on, the sidecar and all eight pool pages. Without the pool the call fails with `ChainIncomplete`. The ledger is writable for the list's sake. No byte of the Seat changes, except when the cancel leaves an overflow body's list empty and the body is no longer in use: the body goes back and Seat byte 122 falls, and the `version` rises by one (3.6 as built).
- **Arguments.** The common 49 bytes, then `handle u64`: the stored form `slot | generation << 32` that the set returned as its result's `order_seq` (3.3).
- **Gates.** None: the call reads no feature bit and runs while the exchange is paused, so a closed gate or a pause never strands an exit.
- **Outcomes.** A handle that names no exit of the caller's seat on the market (never set, released since, another seat's or another market's, a slot given out again) is the outcome `ExitNotFound` in the view, and nothing is written. A done cancel's result has `kind` 11, `cancelled` 1. The record leaves the heap and its list, and its slot goes back to the page, or, when it held its place, becomes that place's placeholder again under a new handle (6.6 P4), so the cancelled handle is never found again and the place waits for the next exit of its kind. A handle that names a placeholder is `ExitNotFound` (6.4a).
- **Measured** (local, `tests/v4/protection.ts`): the keys of `set_trigger_v4`, 28 with the order key paying, 18 writable; 120,221 compute units for one stop loss at 116 seats.

### 12.6 `reap_exits_v4` (anyone)

Accounts: payer (s, w), exchange, root4, ledger (w), sidecar (w), market_ext (r), heap (w), the seat's home page (w). `W` = 5; accounts 8; keys 9. Arguments: `seat u32`, `market u8`, `max u8` (1..=`REAP_PER_CALL` = 32).

Work: one pass over the list of that position, releasing stale members (6.7) up to `max` with the predecessor held, converting a stale place holder into a placeholder (P4); a position that has ended its use is released with its placeholders (P5, the husk case of 3.6); a flat isolated bucket whose last record was released returns its positive cash (the ledger write); staleness is judged against the **current** `seat_epoch`, so it needs no old key. Never needs a signature. Bound: walk 66 * 450 = 29,700, 32 * (700 + 4,000) = 150,400, about 180,100 compute units; heap operations 32 <= 64. Loaded 15,495,712 (launch), 19,522,276 (maximum) (derived).

As built (`instructions/v4_triggers.rs`, engine `reap_exits`):

- **Accounts.** exchange, root4, ledger (w), heap (w), the market's book (r), which says whether the order an exit sent with an order rides on still rests (12.3a); then the sidecar (w) and the seat's home page (w). Without them the call fails with `ChainIncomplete`, before any record is read: a call whose pages leave out the seat's home page fails alike for a seat that lists an exit on the market and a seat that lists none. The fee payer signs the transaction and is no account of the instruction, as for `fire_triggers_v4`. There is no market extension and no isolated bucket yet. The ledger is writable because a reap that releases the last record of an overflow position no longer in use gives the body back and lowers Seat byte 122 (3.6 as built); it is the only Seat write of the call. Keys 8 with the program and the book; 9 with the fee payer; 4 writable, 5 with the fee payer.
- **Arguments.** `seat u32`, `market_id u8`, `max u8`; a `max` outside 1..=`REAP_MAX` = 32 is refused with `InvalidSettings` and changes nothing.
- **Stale** (6.7, the part that exists): the seat is not open, the record expired (`now > expiry`, an expiry of 0 never expires), the list it is on no longer holds the seat's position on its market (an inline slot no longer tagged with the market), the seat's epoch or the generation of the slot or body that holds the position moved, the position is flat or on the side the record does not close, or a fixed-size record's `executed` has reached its `size`. A record that still protects a position is left as it is and the call reports nothing. A released record that held its place becomes its placeholder again (6.6 P4); then the seat's inline slot of the market, once no longer in use, releases its placeholders (P5), which is how a husk left by a call that did not name the home page goes (3.6); the husks of the seat's other markets go with a reap or release on their own market. The call walks only the named market's list, and for a market the seat holds inline it reads none of the seat's positions in the pool. Whether the call succeeds does not depend on whether the seat lists an exit, but its compute units do, so a sender who reads them learns whether the seat lists a record on the market. A whole exit is never spent.
- **Gates.** None: no feature bit is read and the call runs while the exchange is paused. It never claims and moves no value.
- **Measured** (local, `tests/v4/protection.ts`): 40,043 compute units for one stale stop at 116 seats, with the exchange paused. At 128 seats, one after the other: 36,430 for a seat whose stop still protects its position, 40,045 for one whose stop outlived it (released), 35,707 for a seat that lists no exit on the market. All three succeed, write nothing a stranger reads and move no public counter, so the units are the whole difference: a sender who reads them learns whether the seat lists an exit on the market (about 700 units more than none), and so that it holds or held a position there, which the sealed ledger otherwise hides; and whether that exit outlived its position (about 3,600 more again), that is, whether the position ended since the exit was set. It learns this once per release: the stale record is gone after the reap, and the next reap of that seat reads as one that lists nothing. Neither the price, the side nor the size of the exit shows. A call releases at most 32 records; a set reaps a position's stale records before it adds its own and a position holds at most eight exits that protect it or wait for their order (12.2 as built), so a position lists at most eight records and a call releases at most eight. The walk passes over the placeholders of the market's own list and over no other list, and gives back the husk of that market alone (`a_call_that_names_no_home_page_leaves_a_husks_places_to_the_next_call_that_does`), so the units do not say how many markets the seat holds slots in; for a market the seat holds in the pool the load of its pool positions still varies with how many it holds there, which a pooled market already implies is more than the inline slots. The figures above were measured before market slots held places, and the story prints them again.

### 12.7 `audit_heap_v4` (anyone)

Read only. Accounts: heap (r), the home pages (r, up to 8), payer (s, w). Arguments: `region u8`, `cursor u32`, `count u16` (at most 256). Checks the local links and order of 7.7 on the range and returns the next cursor in return data; a mismatch is `HeapCorrupt` (hard error). It does **not** claim to check totals (7.7). It sets no flag: the operator pauses the market with the existing restriction call. W = 1; keys at most 11 (payer, heap, 8 pages, the program). It needs gate `core4`.

As built (`instructions/v4_attached_exits.rs`, engine `audit_heap_range` and `HeapReader`): **admin only**, since a range's length, its errors and its compute units would tell anyone else how many exits a market holds and where a seat's records sit. Accounts: admin (s), exchange (r, `has_one = admin`, else `NotAdmin`), the market's heap (r); then the pool pages (r), each once (`PoolPageMismatch` for a second), the home pages of the seats whose records the range names. Arguments: `market_id u8`, `region u8` (1 to 5), `cursor u32`, `count u16` (1 to `AUDIT_RANGE_MAX` = 256). A region, count or cursor out of range (a cursor past the region's length) is `HeapAuditRange` (210); a range that runs past the end stops there. For each position it checks the entry's `link` and its parent's order, then that the entry's `(seat, slot, generation)` name a live exit slot of that seat on its home page whose record is an exit of the market and says that region and entry id (`exit_body_of`), else `HeapCorrupt`; a home page not named is `ChainIncomplete`. It reads no feature bit, runs while the exchange is paused (file 06 3.2, `Exit`) and writes nothing; the position after the last one checked is its return data, a little-endian u32. The sealed heap hides return data from the hosted rollup's private endpoint, so an operator who cannot read it steps the cursor by `count` until the call answers `HeapAuditRange`.

### 12.8 Admin calls

Rent convention (file README, "Rent sponsor"): an instruction that creates or grows an account lists `exchange (w, sponsor)`, `rent vault (w)` and `magic program (r)`, as the live `extend_ledger` and `grow_account` do (code `programs/noirwire-orderbook/src/instructions/setup.rs:567-585`, `376-395`). `exchange` is therefore writable here.

| Instruction | Accounts | Arguments | W | Keys |
| --- | --- | --- | --- | --- |
| `add_pool_page_v4` | admin (s, w), exchange (w, sponsor), page (w, init), page permission (w), permission program, rent vault (w), magic program | `page u32` (1..=8, not existing, else `PoolPageMismatch` or `AccountExists`), `slots u16` (1..=79, else `InvalidGrowth`) | 5 | 8 |
| `grow_pool_page_v4` | admin (s, w), exchange (w, sponsor), page (w), rent vault (w), magic program | `page u32`, `slots u16` (1..=80, never past 32,768, else `InvalidGrowth`) | 4 | 6 |
| `add_heap_v4` (at market creation) | admin (s, w), exchange (w, sponsor), root4 (w), heap (w, init), heap permission (w), permission program, rent vault (w), magic program | `market_id u8` (a market the root record names as a perp, else `RiskRowMissing` or `NotPerpMarket`; not existing, else `AccountExists`) | 6 | 9 |
| `grow_heap_v4` | admin (s, w), exchange (w, sponsor), root4 (w), heap (w), rent vault (w), magic program | `market_id u8` (one growth step per call; never past 8,192, else `InvalidGrowth`) | 5 | 7 |

There is no per-seat limit call (9). The pool calls do not list the sidecar.

`grow_heap_v4` adds up to `HEAP_GROW_UNIT` = 196 to `cap`, never past 8,192 as proposed (as built never past `HEAP_MAX_ENTRIES` 68,991); it moves the five id arrays back to front (region 5 first), copying only the used prefix, and writes whole entries only. Creation at 10,240 bytes holds `floor((10,240 - 64) / 52)` = 195 entries; two growth calls give 587 (derived). A market has **one** heap and each heap needs two growth calls to reach the provisioned size.

As built (`instructions/v4_triggers.rs`): the heap is **sealed**, as the pool pages and the sidecar are: `add_heap_v4` creates its permission with no member in the same call, paid by the exchange, so nobody outside the program reads a trigger price, a side or a seat from it. The growth call takes the market id, which the heap's address is derived from, in place of `steps` (a call is always one step). Neither call needs the sidecar or a page. Each call ends by publishing the heap's capacity in the root record, `Root4.heap_steps[market_id]` (file 06 4.2), one byte a market in growth steps: `add_heap_v4` writes 1, `grow_heap_v4` reads the capacity back from the heap it has just grown and writes its steps, and nothing else writes the byte, so the published figure is the heap's own (7.4).

**Creation and the first entry.** `create_market_v4` (file 05) claims seat 1's pinned position slot (inline for the first four markets, an overflow body on page 2 after that) and so lists the ledger, the sidecar and seat 1's home page writable; the heap is created by `add_heap_v4` in its own transaction. A market takes no order, no stop and no exit until its heap exists and is ready: `resume_market_v4` requires the heap ready (file 05). As built, the heap is a precondition of the exit calls only (`set_trigger_v4` and `fire_triggers_v4` name it and fail without it); orders and `resume_market_v4` do not name it. A market slot's places are on its seat's page, not in the heap (6.6), and an order or a liquidation reads only whether its market has a heap, from `Root4.heap_steps` in the root record it already names, to know whether places are open; so a market without a heap trades, and its slots hold no places (6.6 P6).

### 12.9 `publish_pool_supply_v4` (anyone)

Copies each pool page's supply into the root record, where anyone reads it (file 06 4.2, `pool_supply`). A page is sealed (4), so on a hosted rollup this is the one supply figure an operator can read, and the private endpoint shows no logs or return data of a transaction that names a sealed account, so a call that only returned the figure would return it to nobody.

Accounts: exchange (r), root4 (w), then the eight pool pages, each once, in any order (r). `W` = root4 and the fee payer = 2; accounts 10; keys 11 (derived). No arguments. Gate: `Exit` (it changes no seat, no page and no balance, so no bit stops it, and it runs while paused). Work: for each page `p`, `pool_supply[p - 1]` = (`capacity`, `open`), where `open` is the free list plus the unused slots, retired slots excluded, less the page's reserve, and 0 when the reserve covers them: the slots every claim but a liquidation takeover's may take (9.6). A page left out or named twice is `PoolPageMismatch`; an account that is not a ready page fails the loader's check. Nothing else is written. It does not need the pool on. Measured: 33,808 compute units for the eight pages (`tests/v4/pool.ts`).

What it makes public: per page, the capacity and the free count as of the last call, and nothing about any seat. A page's count moves when a seat homed on it claims or releases a slot (an overflow position or a best-effort exit record), so two calls show how many claims and releases the page had between them, never whose; anyone may send the call, so that resolution is the sender's to choose.

---

## 13. Mandatory operations and worst-case work

### 13.1 The list, and what each reaches

Never blocked by `new_claims`: cancel, cancel all, cancel trigger, reduce or close, fire, withdraw, reap, release, funding and price calls, shortfall calls, vault settlement, inbox credit, every fill, every liquidation. None of them claims a slot, except a liquidation's takeover below.

The operations that claim: `place_order_v4` and `set_trigger_v4` (best-effort records), the open of a market slot by an order or a stop with its places (6.6 P1), a liquidation takeover (its slot, 9.6, and its places only above the reserve, 6.6 P7), `create_market_v4` (seat 1's pinned slot), `vault_init_v4`. A liquidation takeover claims without reading `new_claims`, by design: it is a protection of the exchange, never an admission, and a clear gate never stops a liquidation (file 02 M18).

| Operation | Seats | Pages | Positions walked | Records walked |
| --- | --- | --- | --- | --- |
| withdraw | 1 | 1 (home) | at most 4 + 52 | none |
| liquidation | target, liquidator, insurance, fee | up to 3 | at most 56 per seat | the target's list in the liquidated market, once, at most 66 nodes, setting `parent_done` on the members of released orders and releasing the dormant unbound ones (the market's heap record count is written, so the heap and the target's home page are writable) |
| 33-seat fill | up to 33 | up to 8 | at most the matching budget | at most `MAX_LIST_VISITS` = 512 nodes, one walk per distinct position |
| fire | up to 20 | up to 8 | per fill | the fired position's list, at most 66 |
| reap | 1 | 1 | none | at most 66 |
| cancel trigger | 1 | 1 | none | at most 66 |

### 13.2 Work per walk (derived from section 1 units)

| Walk | Bound | Compute units |
| --- | --- | --- |
| Position chain of one seat | 4 inline (no page) + 52 overflow | 52 * 450 = 23,400 |
| One position's list | 66 nodes | 66 * 450 = 29,700 (the default setting, 9 real members plus two places, is 4,950) |
| Heap insert or remove | 13 levels | 4,000 |
| All list reads of one transaction | 512 nodes | 230,400 |
| All heap writes of one transaction | 64 | 256,000 |
| Fire pass, own part | see 12.4 | about 174,000 |
| Reap | see 12.6 | about 180,100 |

The apply step of a 33-order placement (14.2) is at most 230,400 + 256,000 + claims = about 500,000 compute units, so together with matching it must be measured against 1,400,000 (open point 3).

### 13.3 Loaded bytes

Given in each instruction of section 12; the largest is the fire at the maximum pool size, 49,050,036 (derived), 73 percent of 67,108,864, with a heap of 8,192 entries; with the as-built largest heap of 68,991 entries (3,587,596 bytes) it is 52,211,584, 78 percent.

---

## 14. Deferred writes and scratch

### 14.1 What is staged during matching

The order part's per-fill loop validates a fill on copies and commits it only if accepted. This part adds the records of its own to the same commit:

- **Staged position bodies**, keyed by `(seat, market)`: a copy of the 112-byte body of the overflow position of the order's market for each touched seat, or an all-zero `new` body for a taker that has no position yet. At most 34 (taker, 32 makers, one evicted maker, derived). 8 key bytes + 112 = 120 bytes each.
- **Staged bucket fields**, never the cash: the seat's bucket fields at bucket offsets 8..24 (`exit_head`, `exit_count`, `mode`, `bflags`, `held`) for the order's market for each touched seat that has an inline position there (16 bytes, key 8 = 24 bytes each). At most 34. **Bucket `cash` has one writer, the journal of file 02 5.2**; the apply writes the journaled cash and these 16 bytes, never a staged cash, so a staged copy can never restore an older cash over a fee-adjusted one.
- **Staged opening deltas**: `(parent_seq u64, seat u32, lots u32)` = 16 bytes, merged per `(seat, order sequence)`, at most 33. Lots fit u32 (6.1). The delta's generation is the position generation after the seat's last fill of the call, which is unique per order per call (6.5).
- **Removal and delta plan**: one entry per distinct position touched, `(seat u32, market u8, flags u8, pad u16, first delta u16, delta count u16, removal count u16, pad u16)` = 16 bytes, so each position's list is walked **once** per apply with all of its deltas and removals (14.2). At most 34.
- Counters: heap operations used, list nodes visited (charged per distinct position list, not per delta), `records` added.
- The extension accumulators of file 05 (the house net lots, the funding integral and its touch time) are staged in the same plan object and committed once, with the last refusable step (file 05 5.4), together with the sidecar counts, the heap's `records` and the heap heads and mode of the call.

Everything else happens at apply from the committed staging: no record, list head, row count or heap entry is written during matching. A refused fill leaves no trace. A refused whole call discards the staging; a hard error reverts the transaction (no receipt on compute exhaustion).

### 14.2 Apply (after the last fill)

In order, each step written exactly once:

1. Claim: new position slots (staged `new` bodies) with their placeholders (6.6 P1), then new record slots of the taker. The tier-one rule was checked at step 1 of placement and the best-effort capacity at the preflight of 14.3, so these cannot fail for space.
2. Write staged position bodies and the staged bucket fields (never the cash).
3. **For each distinct position in the plan, walk its list once** (at most `exit_count + 2`, the visits charged to `MAX_LIST_VISITS` once per position): bind DORMANT members whose `parent_seq` and `parent_is_stop` match (6.6 rule 2, with P3), add `lots` to bound members under the current generation, arm what now has `armed > 0`, and collect, in the same walk, the members to release.
4. Release members whose parent left the book in this call (6.6 rule 7) and husks, from the same walk.
5. Heap inserts and removals, in step 3 order, each counted by the preflight.
6. Write `records`, `exit_count`, `held`, `cross_open` and the other counts.

A failure at apply for any reason other than a bug is impossible by the budgets of 14.3; a bug is a hard error that reverts the transaction.

### 14.3 Bounded execution of this part

Before a fill the loop checks that this part's budgets fit: distinct pages named (at most `max_tx_pages` = 8), heap operations (`Root4.max_heap_ops`, counting **every** insert and remove the fill can cause: the maker order's attached count `padding[0]` bounded by 8 as arms, one removal for each armed entry a stale release or a placeholder conversion can drop, and the retry insert and pop of a fire step), list nodes (`MAX_LIST_VISITS` = 512, counting `exit_count` plus placeholders of each **distinct** position the fill would walk, once). A fill that would exceed one stops matching **before** the maker. The order's unfilled remainder is cancelled, the taker keeps committed fills and any earned protection, and the receipt reports `BudgetStopped` with the page wanted (0 when the cause is a budget). The transaction succeeds. A maker whose page is missing is not distinguished from a malformed input: only a missing optional maker page stops matching; any other bad account is a hard error. Automatic reaps of stale members are limited to what still fits the heap-operation budget, and a pass reserves the complete overhead of its step (12.4 step 2) before matching starts. A setting below the floors (`max_heap_ops` 16, `max_visits` 128) is refused by the setter, so one worst legal atomic step and its cleanup always fit a fresh transaction. A fired exit that is stopped by a missing page or a budget keeps its eligibility and is not treated as rejected (12.4a).

Consequence (derived): with 8 reserved for the taker's own exits, `(64 - 8) / 8` = 7 makers that each carry 8 exits arm in one call; a call always fills at least that many makers with full exits, and more when they carry fewer. A maker with 32 attached orders and 66 list nodes costs one list walk of 66, not 32 walks (14.2 step 3).

### 14.4 Scratch memory (default 32 KiB heap, no heap request)

| Area | Count | Bytes each | Bytes | Source |
| --- | --- | --- | --- | --- |
| seat journal entries (`max_steps` 32 + 4) | 36 | 344 | 12,384 | (derived) `JOURNAL_ENTRY_LEN` of file 02 0.1 (312 in code `crates/engine/src/journal.rs:18-24`, plus the four bucket cash values, 32 bytes) |
| `Fills` (len 8 + 32 fills) | 32 | 56 | 1,800 | (derived) below |
| staged position bodies | 34 | 120 | 4,080 | (derived) 14.1 |
| staged bucket fields | 34 | 24 | 816 | (derived) 14.1 |
| staged opening deltas | 33 | 16 | 528 | (derived) 14.1 |
| removal and delta plan | 34 | 16 | 544 | (derived) 14.1 |
| walk "seen" array (one walk at a time) | 66 | 4 | 264 | (derived) |
| valuation cache | 36 | 56 | 2,016 | (derived) `VALUATION_ENTRY_LEN` of file 02 0.1 |
| total | | | 22,432 | (derived) 12,384 + 1,800 + 4,080 + 816 + 528 + 544 + 264 + 2,016 |

This is the one scratch figure of the layout; files 02 and README refer to it. 22,432 bytes is 68.5 percent of 32,768, leaving 10,336. A build-time assertion requires the sum to stay at or below 24,576 (headroom 2,144). The sum covers the named areas only: the handler's other allocations (the parsed arguments, return data, the per-fire journal) are served from **one preallocated reusable arena** of the same size, allocated once per transaction and reused by every fire and every step (no per-fire allocation: four separately allocated 20-entry fire journals plus four `Fills` would use 4 * (6,880 + 1,800) = 34,720 bytes on a bump allocator, which is more than the whole heap). The implementation must measure the allocator high water on the target with a full 32-maker placement and a four-fire pass, and it must fail the build when the high water exceeds 28,672 (open point 4). `Fill` is `{ fill_seq u64, price u64, size u64, taker_side Side, maker_receipt [u8; 8], taker_receipt [u8; 8], maker_seat u32, taker_seat u32 }` (code `crates/engine/src/orders.rs:66-77`): 24 + 1 + 16 + 8 = 49 bytes, 56 with alignment 8 (derived; Rust does not fix this layout, so a compile-time assertion `size_of::<Fill>() <= 56` is required). `Fills` = `len usize` + `[Fill; 32]` = 8 + 1,792 = 1,800. The heap sift needs no scratch; the record walk keeps the predecessor in registers. A liquidation uses 4 journal entries (1,376 bytes) and 3 staged bodies; a fire pass reuses the one arena for every fire (at most 20 journal entries, 6,880 bytes).

---

## 15. Invariants (S)

They hold after every instruction. They replace or sharpen N1 to N7, N23 and N24 of the layout.

- **S1 Pool accounting.** On every page `bump = free_len + live_position + live_exit + retired`, `unused = capacity - bump`, `free_len` equals the free list length; every claim by a seat other than a liquidation takeover's privileged claim leaves `available >= reserve`; a free or unused slot has `flags` zero, and no seat owns more than one live slot with `flags` bit 0 set. Nothing is promised to a seat that holds no market slot.
- **S2 Protection places.** Every market slot in use that came into use while places were open for its market (6.6) has, for each kind k in {1, 2}, exactly one of: a `held` bit k set with one placeholder of kind k on its list, or one live exit of kind k with `place` set. A slot that holds no places (6.6 P6, P7) has `held = 0` and no exit with `place`. A husk has its placeholders and nothing else. Every page's live slots of kind exit equal the exits and placeholders its seats' rows count.
- **S3 Slot ownership.** Every live slot is reachable from exactly one owning reference (8.2) and `owner_seat` is the holder; heap entries are not owners; no slot is reachable twice.
- **S4 Chains.** For every open seat the overflow chain has `overflow_count` positions on its home page, each with the row's `incarnation`; every list has `exit_count + popcount(held)` nodes and ends in null; `exit_count <= EXIT_LIMIT_MAX + 1` (a lower `exit_limit` applies to later attaches only).
- **S5 One position per market**, inline or overflow, never both.
- **S6 Limits.** At most one stop entry per position (`has_stop` equals its presence); at most `exit_limit` exits at the time each was attached; at most 32 resting orders per seat per market.
- **S7 Record validity.** A fireable exit has `economic_gen` equal to its position's generation and `key_epoch` equal to the seat's. Armed lots never exceed `live`. The take-profit shares of one parent sum to at most 10,000. A stop entry has no generation. The three encodings of 6.3 are mutually exclusive.
- **S8 Heap.** Each region is a valid heap on `(key, tie)`; every live entry names a record whose `where`, `ent_id` and `(seat, slot, generation)` agree with it; a record has at most one entry; `len[1..5]` sum to `ent_bump - ent_free_len`; `records <= cap` and equals the conditional records of the market, placeholders not counted.
- **S9 Emptiness.** A released seat satisfied `holds_nothing_v4`; an open seat in use has a non-zero bucket only for a slot in use or a husk.
- **S10 Incarnation.** Each take raises `incarnation` by one; it is never lowered; a reference to `(seat, incarnation)` is used only while the seat is open and the incarnation equals the row's; a key reset changes none of them.
- **S11 Home page.** Every pool record of a seat is on `home_page(seat)`; no instruction names more than 8 pages.
- **S12 Pins.** Seat 1 never loses a position slot.
- **S13 Ties.** Ties are unique per market and strictly increase with creation.
- **S14 Mandatory operations.** Cancel, reduce, close, fire, reap, withdraw, release and liquidation succeed with every gate clear, `core4` included, and claim no slot.
- **S15 Terminal hook.** For every order that leaves a book, `on_order_terminal` ran exactly once, after its lots were accounted once.
- **S16 Cross-open count.** `cross_open` equals the number of the seat's cross positions with `base != 0`.

---

## 16. Errors (names; numbers from the errors table)

Existing and reused: `PoolKindLimit` 82, `PoolFull` 83, `PoolReserveOnly` 84, `PoolStaleHandle` 85, `PoolCorrupt` 86, `PoolCapacity` 87 (code `crates/engine/src/error.rs:82-92`); `ChainIncomplete` 182 (as built 198, code `crates/engine/src/error.rs:122`), `PageMismatch` 183 (as built `PoolPageMismatch` 199 for a pool page, code `programs/noirwire-orderbook/src/errors.rs:328`; file 06 12.3), `HeapFull` 184, `HeapCorrupt` 185, `ExitLimit` 186, `ExitInvalid` 187, `ExitNotFound` 188, `StopEntryInvalid` 189, `SidecarMismatch` 222. New name: 316 `SeatIncarnationRetired` (an incarnation that cannot rise); the numbers 314 and 315 of the earlier range are freed and unused; range 314 to 324 is this part's (file 06 12.3). Used from other parts: `FeatureGateClosed` 194, `SeatEpochExhausted` 94 (code `crates/engine/src/error.rs:79`), `SchemaUnknown` 215, `MarginModeLocked` (file 02), `BudgetStopped` (a receipt status, 8, not an error).

As built, the numbers are those of `programs/noirwire-orderbook/src/errors.rs`, assigned in build order after the last code in use and never renumbered (file 06 12.3), and they win over the numbers above: `HeapFull` 188, `HeapCorrupt` 189, `HeapCapacity` 190 (a heap length or capacity that does not fit the layout), `FeatureGateClosed` 194, `ChainIncomplete` 198, `PoolPageMismatch` 199, `ExitInvalid` 203, `ExitLimit` 204, `ExitNotFound` 205. The engine and the program carry the same number for each. `FireNotAlone` 206 (12.4) is the program's alone: it judges the transaction, which the engine never sees. So is `HeapShort` 207 (7.4): it compares a heap's capacity with the ledger, which the engine is not given. Then the engine's and the program's alike: `HeapBestEffortFull` 208 (a best-effort record the heap has no room for beside two entries a ledger seat, 7.4 as built), `ExitOnClosingOrder` 209 (exits on an order that would close or reduce the held position, 12.3a) and `HeapAuditRange` 210 (12.7 as built); 211 to 219 are this part's, unused. `StopEntryInvalid`, `SidecarMismatch`, `SeatIncarnationRetired` and `PageMismatch` are not built and have no number yet. The protection places add no code: no call is refused for its places (6.6 P1); a best-effort exit the page cannot hold is refused with the page's own `PoolFull` 83, `PoolReserveOnly` 84 or `PoolKindLimit` 82. An exit an order carries that is refused for room once the order has run (12.3a) carries one of those codes or `HeapBestEffortFull` 208 in its result.

---

## 17. What is cut, and the layout room left

| Cut | Room left to add it without a new layout |
| --- | --- |
| Per-seat pool limits, commitments and the calls and errors that went with them (a limit setter, two admission errors, the sidecar commit arrays, the `extra` counter) | sidecar prefix bytes 24..96 and row bytes 116..120 are reserved zero; Root4 offset 92 is reserved |
| Per-kind page limits (`limit_position`, `limit_exit`) | still in the page header, set to `capacity`; a later rule may lower them |
| The protection places of a liquidator's new slot when they do not fit above the reserve | the takeover then claims the position slot alone (6.6 P7); the slot holds places from its next use |
| Places for a slot brought into use by a call other than an order or a liquidation (a shared order, a vault order) | those calls open no places, so the slot holds none (6.6 P6); a call opens them by reading the root record it names (`open_places`). Setting a market to isolated margin brings no slot into use; an isolated slot comes into use with the order that claims it or the first order on its funded bucket, and takes its places then, as a cross slot does (file 02 4.9 item 11) |
| Isolated margin on overflow positions | body bytes 40..48 and 75 are reserved zero (file 02 requires it) |
| Several stop entries per position | `STOP_PER_POSITION` is a rule; `has_stop` becomes a count in the reserved bucket and body bytes |
| A waiting bound for the depth lane against deeper arrivals | a persistent cursor needs a field in the heap header (all 48 bytes are used) or a new account |
| `audit_heap_v4` totals and setting a market flag | read only, local checks only; totals by an off-chain census |
| Page count above 8 | `HOME_PAGES` is fixed; a change is a new layout |

---

## 18. Open points

Only decisions and measurements.

1. **Two protection places per market slot.** Each market slot in use while places are open costs two pool slots of its seat's home page, 256 bytes of the exchange's rent, even when the owner never sets an exit, and no heap place; the heap's part of the guarantee is its size, two entries per ledger seat (7.4 as built; the costs in 9.4). Recommendation: accept; it is what makes the take profit and stop loss guarantee hold against every other seat. Settled as built, to be confirmed: (a) a slot that came into use while places were closed holds none until it next comes into use (6.6 P6); (b) a liquidator's takeover claims places only above the reserve and is never refused for them (6.6 P7); places open only on a market with a heap, and only in `place_order_v4` and `liquidate_v4`.
2. **Operator growth.** The operator grows a page at 80 percent used. Recommendation: a keeper script, alarmed at 70 percent; a full page refuses opens, not fills. Settled: the supply figure is public, per page, in the root record (`publish_pool_supply_v4`, 12.9), which the keeper alarm of 9.5 reads on a hosted rollup too. A read-only call that returned the figure was not chosen: the private endpoint shows no logs or return data of a transaction that names a sealed account.
3. **Compute.** `RESOLVE` 450, `CLAIM` and `RELEASE` 700, `HEAP_OP` 4,000, the apply step of 33 orders (about 500,000), the fire pass (about 174,000 plus fills), reap 32 (about 180,100). Recommendation: measure on the target with all eight pages at maximum size, including the minimum progress of one worst atomic step and its cleanup; lower `MAX_LIST_VISITS` or `MAX_HEAP_OPS` if the total with matching passes 1,400,000.
4. **Scratch and allocator.** 22,432 bytes (14.4) assumes one reusable arena on the default bump allocator. Recommendation: measure allocator high water under a full 32-maker placement and a four-fire pass on the target.
5. **Pool growth trigger.** Open refusals begin when a page's supply reaches the reserve. Recommendation: the operator grows a page at 80 percent used.
6. **Provisioning cost.** 8 pages need about 440 calls (1 create and 55 grows each) and each market's single heap needs 2 growth calls; a script, not a decision. Recommendation: one provisioning transaction batch before activation.
7. **`exit_limit` default 8 plus one stop entry, 2 minimum, 63 maximum, and one stop entry per position.** Recommendation: as written; it changes only a rule if the product wants two stop entries.
8. **Fire results.** The owner learns of a fire from the tape and the seat, not from a stored result. Recommendation: accept at launch.
9. **`HEAP_CAP_MAX` 8,192** admitted 4,096 market slots in use per market. Closed: the as-built maximum is 68,991 entries (3,587,596 bytes), two a seat of 34,492, and the fire at that heap and the maximum pool loads 52,211,584 bytes, below 64 MiB (16).
10. **Sealed pages and heaps.** Whether a pool page or a heap is a sealed account that needs a permission account (the book is, code `programs/noirwire-orderbook/src/instructions/setup.rs:268-277`) decides whether the create calls of 12.8 list one more writable account each. Recommendation: measure on devnet; no limit is near (W 4 against 37). Resolved as built for pool pages and the sidecar: both are sealed, each with a permission account of no member created in the same call and paid by the exchange, so `add_pool_page_v4` lists the permission and the permission program (12.8; W 5). Resolved as built for heaps the same way: an unsealed heap would show every seat's trigger prices and sides, so `add_heap_v4` lists the permission and the permission program (12.8; W 5).
11. **A set over a stale exit.** 12.3 reaps the position's stale members before it checks the limit. As built, `set_trigger_v4` does so too: it releases the seat's own stale records on the market before it counts the limit (12.3, as built), so a position whose slot still lists a stale exit (expired, set under an earlier epoch, or set on a position that ended before this one opened in the slot) takes a new set.
