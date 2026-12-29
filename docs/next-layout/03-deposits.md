# NWX4 part 3: deposits and withdrawals

This part is the contract for how USDC gets from a wallet on the base chain into a seat in the rollup, and back out. It ships two things: the deposit and withdrawal path that exists today with its fee and rent constants corrected (the launch path), and a second, gated-off route through a program-owned vault on the base chain and a numbered inbox the rollup credits from. The base chain decides each inbox record first, bound for credit or refundable, and never changes that mark; the rollup credits only a record bound for credit, and a refund pays only a refundable one, so no deposit is both credited and refunded whatever any key signs (8.3). The cursor decides each number once, and a record it cannot pass has an admin way out that pays nobody (5.5).

Marks on numbers: (code) a value read from source with `file:line`, (derived) arithmetic shown, (proposed) a choice made here, (measured) a value read from a network call or test, with its date and scope. Nothing in this file has been measured on a hosted rollup; section 14 lists what must be.

## 0. The launch design, plainly

The simplest correct launch is today's deposit path with only its fee and rent constants fixed. The inbox route is specified completely enough to build and test on a local rollup, ships in the program, and is off: the base-chain `open` flag is clear and the rollup cursor `mode` is 0 and the `inbox_credit` gate (bit 8) is clear. Turning it on needs the hard preconditions of section 14.1 and the experiments of section 14 to pass, in the order given there. Nothing in the launch path depends on the inbox existing. The inbox has exactly one route (the rollup reads the inbox); the operator-relay route is not built (section 2).

User-visible cost at launch (arithmetic in section 12): first deposit 0.26 USDC (was 0.36), repeat deposit 0.21 USDC. With the inbox route on: 0.05 USDC for a first and a repeat deposit (setup fee rule in 12.1).

## 1. Depends on, Provides

### 1.1 Depends on (what this part needs from the other parts)

| Need | From | Exact field or rule |
| --- | --- | --- |
| Gate bit 8 `inbox_credit`, bit 0 `core4`, and `set_features_v4` to set them | Root4 and gates part | gate bit semantics as in 3.2 of the layout; a clear bit means the instruction does nothing and writes nothing |
| `CustodyMeter` fields `booked` (16), `cap` (24), `high_water` (32), `inflow_total` (40), `outflow_total` (48), all u64 | custody meter part | the meter's own rules: refuse a cap below booked; `booked = booked_at_activation + inflow_total - outflow_total`. This part does not use the meter's `unswept` field (offset 56): the quantity lives in the cursor (3.2) and is derived there. If the meter keeps offset 56 it must equal `cursor.credited_total - cursor.swept_acked_total` after every instruction of this part; the recommendation is to reserve it |
| One take-and-credit function for a view | seats part | `credit_view` as it exists (code `programs/noirwire-orderbook/src/instructions/trader.rs:541-570`): credits the seated view, or takes a seat when the amount is collateral and at least `Exchange.min_seat_deposit`, and returns `SeatTableFull` when the free list is empty. `deposit_v4` and `inbox_credit_v4` call the same function, so whatever the seats part specifies for a take (incarnation increment, sidecar row write) applies to both |
| The view loader and `is_seated` | seats part | a view at `["view", owner]` that records a seat the ledger confirms is the owner's; a view that does not exist is an account owned by the system program with no data |
| `open_trader_signed_v4` (or `open_trader_v4`) creates the view and counts the daily seat limit | seats part | the daily seat limit (`Exchange.max_seats_per_day`, code `programs/noirwire-orderbook/src/state.rs:641-650`) is charged when a view opens, never when a deposit or credit takes a seat; this part relies on that |
| `withdraw_v4` and `withdraw_by_key_v4` margin walk, `debit_check`, destination rule | withdrawal and margin part (5.6) | this part adds one rule to them (6.3, `UnsweptFunds`) and owns their custody leg and meter writes |
| `init_root4_v4` creates the cursor | migration part | cursor is created by `init_root4_v4` with the length, tag and initial bytes of 3.2; the base-chain inbox is created separately by `init_inbox` (4.4), not by the migration |
| Error numbers | errors table | names in section 11 are the contract; numbers are (proposed) |
| The rows of 3.21 and 7.2 | summary and money parts | replacement rows are in 13.4 |

### 1.2 Provides (constants and names others use)

| Name | Value | Mark |
| --- | --- | --- |
| `INBOX_CAPACITY` | 128 records | (proposed) |
| `INBOX_RECORD_LEN` | 48 bytes | (derived) 32 + 8 + 8 |
| `INBOX_LEN` | 6,368 bytes | (derived) 3.1 |
| `CURSOR_LEN` | 88 bytes | (derived) 3.2 |
| `FINAL_SECONDS` | 60 | (proposed) |
| `MAX_CREDITS_PER_CALL` | 8 | (proposed) |
| `INBOX_MIN_DEPOSIT` default | 1,000,000 atoms (1 USDC) | (proposed) |
| Seeds | `["inbox"]`, `["deposit-authority"]`, `["inbox-cursor"]`, `["claim-book"]` | (proposed) |
| Tags | `nwinbox_`, `nwcursor`, `nwclaimb` | (proposed) |
| `CLAIM_BOOK_MAX_ENTRIES` | 8,192 (3.4) | (proposed; E12 sets it) |
| `CLAIM_CREATE_ENTRIES`, `CLAIM_GROW_ENTRIES` | 212 and 213 entries, one growth step each (3.4) | (derived) |
| Claim book admin calls | `add_claim_book_v4`, `grow_claim_book_v4`, `close_claim_book_v4` (5.8) | (proposed) |
| Cursor modes | 0 closed, 1 rollup reads the inbox, 2 reserved (refused with `InboxModeInvalid`; the operator-relay route is not built) | (proposed) |
| Disposition values | base state: 0 pending, 1 bound for credit, 2 refundable, 3 refunded; rollup `disp`: 0 none, 1 credited (to a seat, or to the depositor's claim by `inbox_claim_v4` or `inbox_skip_v4`, 5.8 and 5.5), 2 passed as refundable; 3 reads as a disposition and no call writes it (as built) | (proposed) |
| Error names | section 11 | (proposed numbers 240 to 250; 219 and 221 keep their numbers) |
| Instruction names | `deposit_v4`; base chain: `init_inbox`, `configure_inbox`, `base_deposit`, `ack_inbox`, `sweep_inbox`, `refund_deposit`; rollup: `inbox_credit_v4`, `inbox_skip_v4`, `acknowledge_sweep_v4`, `set_inbox_mode_v4` | (proposed) |
| Requirement on withdrawals | a withdrawal pays at most the custody token balance (`UnsweptFunds`) | 6.3 |

## 2. Scope: what is built, what is cut

Built and live at launch: `deposit_v4` and the withdrawal custody leg (section 6). These are today's instructions with the layout's checks added (root4 gate, meter, cap, sidecar, collateral token only).

Built, shipped in the binary, gated off: the vault, the inbox, the cursor and the ten instructions of sections 4 and 5 (route 1 only).

Cut, with the room left so it can be added without another layout change:

- **Route 2, the operator relay (`inbox_relay_v4`, cursor mode 2).** It trusted the admin key for the contents of a credit, needed its own attestation of base finality, and its cap argument did not hold. It is not built at launch. Room: cursor mode value 2 stays reserved and `set_inbox_mode_v4` refuses it. A later relay needs a stated way for the rollup to learn base finality and a record that proves the deposit, which is a new design, not a switch.
- **Deposit for another wallet through the inbox.** The inbox beneficiary is the signer. (Route T keeps "anyone may deposit for anyone", RULES.md section 11.) Room: none needed; a later record kind would be a new account.
- **Credit of a refundable record.** A record the base chain marked refundable is refund-only for good: a mark never changes, and that is what makes a record unable to be both credited and refunded (8.3). Room: none, by design.
- **A second mint, or a larger ring.** One mint, 128 records. Room: a new inbox account under a new seed; the cursor has a mode byte and spare bytes (3.2).
- **A base-chain outbox (pooled payouts).** Withdrawals stay the rollup's own payout plus the operator's relay (section 6). Room: a second ring account with the same record and state rules.
- **A unilateral depositor exit for a record nobody decided.** Cut deliberately (8.3). Route T is the way to keep a path that needs no operator.
- **Freshness check on the read (`InboxStale`).** Safety never depends on freshness (8.2), so the instruction does not check it. Code 220 is unused.

## 3. Accounts

### 3.0 Conventions

Both accounts start with the 16-byte `Header` of file 06 4.1 (`tag[8]`, `ready`, `market_id` 0, `bump`, `schema` 1, `aux` 0). All integers are little-endian. Layouts are `repr(C)` Pod: every u64 and i64 sits at an offset divisible by 8 and there is no implicit padding. A loader checks owner, address, tag, length, `schema` 1 and `ready` 1, and fails closed on anything else (`SchemaUnknown`).

### 3.1 Inbox (base chain, not delegated, program-owned)

Seed `["inbox"]`, tag `nwinbox_`. Length 6,368 (derived: 224 + 128 * 48). Written only by the base-chain instructions of section 4; read by the rollup through a read of the base account.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 16 | Header | as 3.0 |
| 16 | 8 | u64 | `next_seq`: the sequence number the next deposit takes; the first record has seq 1 |
| 24 | 8 | u64 | `swept_seq`: every record at or below this is either swept (bound for credit) or refunded; always `>= released` (4.7) |
| 32 | 8 | u64 | `credit_ack`: records at or below this have a base mark (bound for credit or refundable) |
| 40 | 8 | u64 | `released`: every record at or below this is resolved (bound for credit and swept, or refunded); the ring may reuse its slot |
| 48 | 8 | u64 | `deposited_total`: sum of every record's amount |
| 56 | 8 | u64 | `credited_total`: sum of the amounts of records marked bound for credit |
| 64 | 8 | u64 | `refunded_total`: sum of the amounts refunded |
| 72 | 8 | u64 | `swept_total`: sum of the amounts swept out of the vault |
| 80 | 8 | u64 | `min_deposit`: smallest `base_deposit` amount in atoms |
| 88 | 4 | u32 | `capacity`: 128 |
| 92 | 4 | u32 | `flags`: bit 0 `open`; bits 1 to 31 reserved, 0 |
| 96 | 32 | pubkey | `admin`: signer of `configure_inbox`, `ack_inbox`, `sweep_inbox`; set at `init_inbox` |
| 128 | 32 | pubkey | `sweep_owner`: `sweep_inbox` pays only a token account of the mint whose owner field is this key (4.5); the owner of the `sweep_to` account given at `init_inbox`, never changed (4.1, 4.2) |
| 160 | 32 | pubkey | `mint`: the collateral mint; the only mint a deposit may carry |
| 192 | 32 | `[u8; 32]` | `states`: two bits per slot, 128 slots; slot `i = (q - 1) mod 128` is at byte `i / 4`, shift `2 * (i mod 4)` |
| 224 | 6,144 | `[Record; 128]` | records; record `q` lives at `224 + 48 * ((q - 1) mod 128)` |

Record (48 bytes, written once at deposit, never changed until the slot is reused):

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 32 | pubkey | `depositor`: the signer, and the beneficiary seat's owner |
| 32 | 8 | u64 | `amount`: atoms of the collateral mint |
| 40 | 8 | i64 | `time`: the base chain's unix time at the deposit |

The record carries no sequence number: its slot and `next_seq` fix it. A reader accepts slot `i` as record `q` only for `q` in `[max(1, next_seq - 128), next_seq - 1]`.

State values (two bits): 0 pending (no mark yet), 1 bound for credit, 2 refundable, 3 refunded. A state moves only forward: 0 to 1, 0 to 2, 2 to 3; nothing moves 1 to 2 or 2 to 1. Appending a record sets its slot's state to 0.

**Base-chain footprint (derived).** Base rent is `(length + 128) * 2,575` lamports (measured: `getMinimumBalanceForRentExemption(165)` returned 754,475 = 293 * 2,575, 2026-12-21, mainnet RPC).

| Account | Bytes | Lamports | At 57 USD per SOL |
| --- | --- | --- | --- |
| Inbox | 6,368 | `(6,368 + 128) * 2,575` = 16,727,200 | 0.95 USD |
| Vault token account (3.3) | 165 | 754,475 | 0.04 USD |
| Total, paid once, never closed | 6,533 | 17,481,675 | 1.00 USD |

For comparison, a 1,024-record ring of 64-byte records (65,600 bytes) costs `(65,600 + 128) * 2,575` = 169,249,600 lamports (derived), ten times as much. The ring is small because it holds only records not yet resolved. **Head-of-line blocking is a stated property, not a rare case:** a record is released only in order, so one record that is decided but unresolved (a refundable record whose refund nobody has paid, or a record bound for credit not yet swept) blocks the append of seq 129 and everything after it until it is resolved. At 1,000 deposits a day the 128 slots last `128 / 1,000 * 24 * 60` = 184.32 minutes with no release at all. Every unresolved state has a way out that needs no program change: the admin marks a pending record (4.4); the admin sweeps a record bound for credit to any token account of the sweep owner, which anyone can create (4.5); anyone refunds a refundable record to any token account the depositor owns with no delegate, which anyone can create, so a frozen or closed associated token account is no obstacle (4.6). Only a depositor every one of whose token accounts the mint's freeze authority freezes leaves a refund that can never be paid; that blocks the ring until the admin takes the inbox out of service, and deposits then use route T (the inbox's own `flags.open` clear refuses new records, so nothing new is trapped). Keepers therefore watch the **oldest unresolved record**, not the average (12.4), and the sweep policy fires on ring occupancy.

### 3.2 InboxCursor (rollup, program-written, public read)

Seed `["inbox-cursor"]`, tag `nwcursor`. Length 88 (derived: 16 + 24 + 8 + 8 + 32). Created by `init_root4_v4`. This is the one deduplication ledger for the inbox route: nothing else decides whether a sequence number has been used. Route T needs none, because its tokens and credit move in one instruction.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 16 | Header | as 3.0 |
| 16 | 8 | u64 | `next_seq`: the next sequence number to decide; every seq below it has a disposition here. Starts at 1 |
| 24 | 8 | u64 | `credited_total`: sum of the amounts of the records bound for credit the cursor has passed since activation: credited to seats or to their depositors' claims (5.8, 5.5), or passed by a move to the window start (5.5 rule 1) |
| 32 | 8 | u64 | `swept_acked_total`: the part of `credited_total` whose tokens have reached rollup custody (acknowledged) |
| 40 | 8 | u64 | `ack_seen`: the highest `credit_ack` of the inbox this cursor has seen; never decreases |
| 48 | 1 | u8 | `mode`: 0 closed, 1 rollup reads the inbox; 2 reserved and refused |
| 49 | 7 | | reserved, 0 |
| 56 | 32 | `[u8; 32]` | `disp`: two bits per slot, same index and shift rule as the inbox `states`; values 0 none, 1 credited (to a seat, or to the depositor's claim, 5.8 and 5.5), 2 passed as refundable; 3 reads and no call writes it. Holds only the latest lap: slot `i` describes the newest sequence number the cursor decided for that slot |

`unswept` (derived, not stored) is `credited_total - swept_acked_total`. Rollup rent is `(88 + 60) * 32` = 4,736 lamports (derived, the rate of 3.3).

A slot of `disp` is written once per sequence number, when the cursor decides that number, and is a record for readers; no instruction reads it to decide anything. Reuse is safe: the cursor decides only numbers at or below `credit_ack`, so slot `i` is rewritten for `q + 128` only after the base chain marked `q + 128`, which needed the ring to hold it. `ack_seen` is written only when it would increase, and route T never touches the cursor.

### 3.3 Deposit vault (base chain)

An SPL token account of the collateral mint at the associated token address of the authority `["deposit-authority"]` (a program address, never holding data, signs transfers out of the vault). The program checks, separately and exactly: the vault address equals the associated token address of the authority for `inbox.mint`; the token program is the SPL Token program; the mint equals `inbox.mint`; the owner field of the token account equals the authority. It is created by an ordinary create-associated-token-account instruction in the transaction that runs `init_inbox`; `init_inbox` only checks it.

### 3.4 ClaimBook (rollup, program-written, public read)

Seed `["claim-book"]`, tag `nwclaimb`, schema 1, not sealed. One account holds every deposit claim (5.8), up to 8,192 entries keyed by depositor. It is created ready and grown ready, as the exit heap and the pool pages are: its capacity is `(length - 24) / 48` at every length, never above `CLAIM_BOOK_MAX_ENTRIES`. It exists before any record can need it, so no call on the deposit route creates an account (5.8 says why that matters).

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 16 | Header | as 3.0 |
| 16 | 4 | u32 | `count`: live entries, at most the capacity |
| 20 | 4 | | reserved, 0 |
| 24 | 48 * capacity | Entry | entries `0..count` live, the rest zero |

Entry (48 bytes): `depositor` [u8; 32], `amount` u64 (above 0 while live), `records` u64 (the records the entry has taken, wrapping; a diagnostic, never an authority to pay). A depositor appears at most once among the live entries. A book whose length leaves a remainder of `(length - 24) % 48`, whose capacity is above the maximum, whose reserved bytes are not 0 or whose `count` is above its capacity is corrupt.

**Creation and growth.** One instruction grows an account by at most 10,240 bytes, and a step adds whole entries only.

| Call | Instruction | Entries after | Bytes after | Rent charged (lamports) |
| --- | --- | --- | --- | --- |
| 1 | `add_claim_book_v4`: creates it at 10,200 bytes, ready, `count` 0 | 212 | 10,200 | `(10,200 + 60) * 32` = 328,320 |
| 2 to 38 | `grow_claim_book_v4(213)`, 37 calls | 8,093 | 388,488 | 37 * 327,168 = 12,105,216 |
| 39 | `grow_claim_book_v4(99)`, the last step | 8,192 | 393,240 | 4,752 * 32 = 152,064 |
| total | 39 calls | 8,192 | 393,240 | 12,585,600 = `(393,240 + 60) * 32` (0.72 USD), returned by `close_claim_book_v4` (derived) |

Each grow zeroes the bytes it adds and refuses a count of entries outside 1 to 213 or past the maximum (`InvalidGrowth`). An interrupted run resumes from the length it reads back; a refused create leaves nothing behind. That the hosted rollup accepts an ephemeral account of this size, and charges 32 lamports a byte on each resize, is not measured (E12).

## 4. Base-chain instructions

The Exchange is delegated, so the base chain cannot read its admin or layout. Base instructions therefore authenticate through the inbox (`admin`, `flags`) and need no Exchange account. They run under the same program id as every other instruction.

All base instructions are small: at most 8 keys (`init_inbox`: 8 accounts, one of them the program itself), one signature (two when a sponsor pays), well under the base packet limit of 1,232 bytes. Derived sizes: `sweep_inbox` with a sponsor, 8 keys (sponsor, admin, inbox, vault, deposit authority, destination, token program, program), 6 account indexes, 8 data bytes (discriminator) plus 8 (`upto_seq`) = 16: `1 + 2 * 64 + 3 + 1 + 8 * 32 + 32 + 1 + 1 + 1 + 6 + 1 + 16` = 447 bytes; `init_inbox` combined with the create-associated-token-account instruction for the vault, 10 keys, about 491 bytes. Both are under 1,232.

### 4.1 `init_inbox`

Signer: the program's upgrade authority (the same proof `initialize_exchange` uses, code `programs/noirwire-orderbook/src/instructions/exchange.rs:31-39`). Accounts: authority (s, w, pays rent), program, program data, inbox (w, created here), mint, deposit authority, vault, system (8 keys, the program among them). Arguments: `sweep_to` pubkey, `min_deposit` u64. Writes the header with `admin` = the signer, `mint`, `capacity` 128, `flags` 0 (closed), `next_seq` 1, all other counters 0. Refuses if the inbox exists (`AccountExists`) or the vault is wrong (`InboxWrongAccount`). `sweep_to` must be an **initialized token account of `inbox.mint` whose owner is not the deposit authority** (so neither the vault nor any other account of the authority), else `InboxWrongAccount`; it is passed as a read-only account, and its owner field is stored as `sweep_owner`, fixed for the life of the inbox (there is no instruction that changes it; replacing it means a new deployment, which a held sweep key cannot do). The account itself is not stored: a sweep may pay any token account of that owner (4.5), so closing one does not stop the sweep. W = 2 (authority, inbox); keys 9 with `sweep_to`.

### 4.2 `configure_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w). Arguments: `open` u8 (0 or 1), `min_deposit` u64. Sets `flags` bit 0 and `min_deposit` (at least 1). Changing these never touches a record or a counter. The sweep owner is not an argument: a stolen or mistaken admin key must not be able to redirect the vault (the sweep key can only move tokens to an account of the owner fixed at `init_inbox`). `flags.open` governs **new deposits only**: clearing it never blocks `ack_inbox`, `sweep_inbox` or `refund_deposit`. W = 2.

### 4.3 `base_deposit`

Signer: the depositor. Accounts, in order: depositor (s, w), inbox (w), vault (w), depositor token account `from` (w), token program. Argument: `amount` u64. A sponsor that pays the fee is one more signer and writable account. W = 4 (5 with a sponsor), keys 6 (7).

Rules, in this order:

1. `inbox.flags` bit 0 is set, else `InboxClosed`.
2. `amount >= inbox.min_deposit`, else `DepositTooSmall`.
3. `next_seq - released <= capacity`, else `InboxFull` (5.1 rule 2).
4. `from` is the associated token account of the depositor for `inbox.mint`, initialized, with at least `amount`; `vault` and the token program are as 3.3; else `InboxWrongAccount`.
5. Move `amount` from `from` to `vault` (the depositor signs the transfer). The tokens move first, then the record is written, as `deposit_tokens` orders its work (code `programs/noirwire-orderbook/src/instructions/trader.rs:505-535`).
6. Write record `next_seq`: `depositor`, `amount`, `time` = the base clock's unix time; set its state to 0; `deposited_total += amount` (checked); `next_seq += 1` (checked).

The depositor must have a view in the rollup before depositing (6.1). The program cannot check that on the base chain; the admin marks a deposit without one refundable (4.4). A deposit whose record then waits for a refund keeps its ring slot until the refund (3.1, head-of-line blocking).

### 4.4 `ack_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w). Arguments: `to_seq` u64, `dispositions` bytes (two bits per record, packed low bits first, for the records `credit_ack + 1 ..= to_seq`). W = 2.

**The base chain decides first.** `ack_inbox` marks each pending record before the rollup sees it: 1, bound for credit, whose tokens only a sweep moves (4.5) and which only the rollup credits (5.2); or 2, refundable, whose tokens only a refund moves, to the depositor (4.6), and which the rollup passes without crediting. A mark never changes.

1. `credit_ack < to_seq <= next_seq - 1`, else `AckRange`. The span `to_seq - credit_ack` is at most 128 because the ring holds at most 128 unreleased records.
2. `dispositions` has exactly `ceil(span / 4)` bytes, each used pair is 1 or 2, unused high pairs are 0, else `DispositionInvalid`.
3. For each record in order: its state must be 0, else `DispositionInvalid`; set the state to the given value; if 1, `credited_total += amount`.
4. `credit_ack = to_seq`.

A repeat of an earlier range fails rule 1 and changes nothing. The operator marks a record 1 when, on its read of the rollup, the depositor has a usable view (5.4 rule 1) and the credit would pass the rest of 5.4; otherwise 2. A record marked 1 that the rollup then cannot credit waits at the cursor (5.4) until it can, or until it moves to its depositor's claim (5.8, 5.5).

As built, the admin command's `inbox-mark` reads the rollup at finalized commitment and takes the records in order, each after the ones before it in the same mark: 2 for a depositor with no usable view (5.4 rule 1); 2 when the amount, on top of the meter's `booked` and of every record bound for credit the cursor has not yet decided, would pass the custody cap or `BALANCE_CAP` (rule 2); 2 for a depositor with no seat whose amount is below `Exchange.min_seat_deposit`, or for whom no free seat is left once the records before it took theirs (rule 3); 2 when the claim book has no slot for it (the mark budget below); 1 otherwise. A seat counts as held when the depositor's view names an open seat of the depositor's at or above seat 2 (`is_seated`), or an earlier record of the same mark credits the depositor. Where the rollup seals the view or the ledger from the admin's reader, the seat is not read: an amount at or above the seat minimum is marked 1, since it is credited whether or not a seat is held, and only a full seat table makes it wait; an amount below it is marked 2, since it would wait unless a seat is held (15.5). Setting the inbox's `min_deposit` at or above the seat minimum keeps that case from arising. Each line the command prints names the mark and, for a 2, the rule the credit would wait on.

**Trust, stated plainly.** The base chain cannot read the rollup, so a mark is an **admin statement**: the program checks range, shape and state, not whether the depositor can be credited. What a wrong mark can do, and what it cannot:

- It cannot pay a record twice. The rollup credits only a record the base marked 1 (5.2), a refund pays only a record the base marked 2 (4.6), and no instruction moves a record between the two. So no key, the base admin's alone or with any accomplice, makes one deposit both a seat credit and a refund. A stale rollup read shows a record pending, which the cursor waits for, or the same mark (8.2). Tested over random interleavings of deposits, marks of any value, credits on stale reads, sweeps, refunds and skips (`crates/engine/tests/inbox.rs`).
- A record wrongly marked 2 is refunded to its depositor: the deposit comes back, nothing is lost.
- A record wrongly marked 1 for a depositor with no usable view, or one a depositor's view closed after the mark, does not hold up the credits behind it for long: anyone moves it to the depositor's claim (5.8), where the depositor credits it to a seat or takes it back. With the route closed the exchange admin skips it to the same claim (5.5). Neither path forfeits the deposit.
- The sweep owner receives the tokens of every record marked 1 (4.5) and is trusted to bring them to custody, as the relay's shuttle is on route T (8.3).

The operator's control is procedural (14.1 precondition 2): the signing tool reads the rollup at finalized commitment and marks 1 only a depositor it found with a usable view.

**The mark budget: the claim book never fills.** A record can take a new entry in the claim book (3.4) only if it was marked bound for credit and the cursor has not decided it yet. So the signing tool binds a record for credit only while the book has room for every such record:

1. It reads the claim book (`count`, length) and the cursor in one `getMultipleAccountsInfo` call, so both are of one rollup slot, and reads the base inbox (marks, `credit_ack`).
2. `undecided` = the records marked 1 with `seq >= cursor.next_seq`. Each may still need a new entry, so each reserves one (a depositor's existing entry can be redeemed before the record is decided).
3. `slots = capacity - count - undecided`. A new record is marked 1 only while `slots > 0`, and each one spends a slot; every record beyond is marked 2, its line naming the claim book. A missing book gives 0 slots; a book that cannot be read stops the mark and nothing is sent.
4. Marks are serialized: one mark transaction at a time, each read back finalized before the next is built. A mark built on an old `credit_ack` is refused by rules 1 and 2 above, so a mark that lands was built on every mark before it.
5. A reservation is released only when the cursor, as read, has passed the record.

Entries are added only by decisions of records marked 1, and the `count` read holds every decision before the cursor read with it, so the live entries at any later time are at most `count + undecided + new marks`, which is at most the capacity. Records behind the ring window are passed by the cursor's move (5.5 rule 1), which adds no entry, and the ring holds at most 128 undecided records, so the budget reserves at most 128 slots. With no slot left, route 1 gives each new deposit back on the base chain instead of stopping the queue, until the admin grows the book (below the maximum) or owners redeem.

**The budget is a procedure, not a program rule.** The base chain cannot read the rollup, so `ack_inbox` cannot refuse a mark that would overfill the book. It is the same trust as marking itself: a key that signs marks outside the tool can fill the book and stall the queue, which it can already do by not marking at all. It still cannot pay a record twice or forfeit one.

### 4.5 `sweep_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w), vault (w), deposit authority, destination (w), token program. Argument: `upto_seq` u64. W = 4.

1. `swept_seq < upto_seq <= credit_ack`, else `SweepRange`. A sweep proves no credit: it can only cover records that already have a base mark. Because `swept_seq >= released` always holds (4.7), every record read here is still in its slot (`released < seq <= upto_seq < next_seq`), and the scan covers at most 128 records.
2. `destination` is a token account of `inbox.mint`, owned by the token program, initialized and not frozen, whose owner field is `inbox.sweep_owner` and that has no delegate (its close authority may be anyone: the token program closes only an empty account); vault and program as 3.3; else `InboxWrongAccount`. Any such account will do, so a closed destination is replaced by creating another for the same owner, which needs no signature of the owner.
3. `amount` = sum of `amount` over records `swept_seq + 1 ..= upto_seq` whose state is 1. Records in state 2 or 3 add nothing and their tokens stay in the vault until refunded.

**Sweep no further than the cursor.** The base chain cannot see how far the rollup has credited, so a sweep may cover records bound for credit the cursor has not yet passed. If a record bound for credit then waits at the cursor (5.4) while sweeps, refunds and new deposits go on, the ring can lap the cursor: the cursor falls behind the ring window and stops with `InboxGap`, and the only way on is `inbox_skip_v4`, which passes every record bound for credit it missed into custody and credits none of them (5.5). The operator's rule is therefore that `upto_seq` is at most the cursor's `next_seq - 1` as read at finalized commitment; then `released` never passes the cursor and the window never leaves it behind (`crates/engine/tests/inbox.rs`, the skip tests). Not a defect of this build, and not reachable today: the base program cannot read the rollup's cursor, so the rule cannot be the program's; the route is off (gate bit 8 clear), and no bot sends `sweep_inbox`: the admin command's `ACTION=inbox-sweep` (`ops/next-admin.ts`) builds it and prints it for the inbox admin to sign in its own wallet. It reads the cursor at finalized commitment, clamps `upto_seq` to the cursor's `next_seq - 1`, and builds no sweep when it cannot read the cursor or the cursor leaves nothing to sweep. (Without the invariant of 4.7 a refund-driven release could leave `swept_seq` below `released`, and this scan would read a slot already reused by a newer record and pay it a second time.)
4. If `amount > 0`, transfer `amount` from `vault` to `destination` signed by the deposit authority.
5. `swept_seq = upto_seq`; `swept_total += amount`; advance `released` (4.7).

### 4.6 `refund_deposit`

Signer: anyone (the fee payer). Accounts: payer (s, w), inbox (w), vault (w), deposit authority, depositor token account (w), token program. Argument: `seq` u64. W = 4.

1. `max(1, next_seq - 128) <= seq <= next_seq - 1` and the record's state is 2, else `RefundNotDue`.
2. The depositor token account is a token account of `inbox.mint`, owned by the token program, initialized and not frozen, whose owner field is `record.depositor` and that has no delegate; its close authority may be anyone (the token program closes only an empty account, so a close authority can never move what the refund pays); the vault and program as 3.3; else `InboxWrongAccount`. It need not be the associated token account: if that one is frozen or closed, the caller creates any token account with the depositor as owner, which needs no signature of the depositor.
3. Transfer `record.amount` from the vault to it, signed by the deposit authority; state to 3; `refunded_total += amount`; advance `released` (4.7).

The refund is authenticated by the record itself: the depositor key and amount were written by a transaction the depositor signed, the payee must be an account only that key can move tokens out of (owner field the depositor, no delegate), and the state value 2 can only be set by `ack_inbox`. Nobody can redirect it, and it can be paid once.

### 4.7 Advancing `released`

After a sweep or a refund: while `released < credit_ack` and record `released + 1` is resolved, `released += 1`. A record is resolved when its state is 3, or its state is 1 and its seq is at most `swept_seq`. At most 128 steps (derived). Then, in the same instruction, `swept_seq = max(swept_seq, released)`: everything at or below `released` is resolved, so it is either swept or refunded, and a later sweep must start above it. This keeps `swept_seq >= released` as an invariant of the base chain (DI4).

Vector (the old text pays twice): ring capacity 128; seqs 1 to 128 are deposited (10 each), `ack_inbox(128)` marks all refundable, and `swept_seq` stays 0. All of 1 to 128 are refunded: `released` goes to 128 and, with the rule above, `swept_seq` to 128. Seq 129 is deposited for 10 and takes slot 0 (it replaced seq 1), then is marked bound for credit (`credit_ack` 129). `sweep_inbox(upto 129)` now scans only seq 129 and pays 10, once. Without the rule `swept_seq` was 0 and the scan read seqs 1 to 129, found slot 0 in state 1 for seq 129 at the position of seq 1, and paid its 10 again at the position of seq 129: 20.

As built (`instructions/v4_inbox.rs`, engine `crates/engine/src/inbox.rs`), the six base calls read no Exchange, so their gate is `Always`, and each takes the accounts above with these differences. Only the signer that pays is writable: `configure_inbox`, `ack_inbox` and `sweep_inbox` list the admin (s), not (s, w), and `refund_deposit` lists no payer, only inbox (w), vault (w), deposit authority, destination (w), token program (5 accounts, W 3); its sender is the transaction's fee payer. `init_inbox` lists authority (s, w), program, program data, inbox (w), mint, deposit authority, vault, `sweep_to`, system program (9). It also refuses a `sweep_to` argument that is not the `sweep_to` account passed, a mint that is not an initialized SPL mint, a vault not yet created, and a `min_deposit` of 0 (`DepositTooSmall`); lamports sent to the inbox address beforehand are kept and topped up, so they cannot stop the creation. Every refused call writes nothing: the engine works on a copy of the inbox, which is written back only as the instruction's last step, after its transfer. A record is decided once: `ack_inbox` refuses a range already given (`AckRange`) and a record not in state 0, a sweep pays only records in state 1 above `swept_seq`, to an account of the sweep owner, and a refund only a record in state 2, to an account of the record's depositor, and leaves it in state 3. A payee of another owner, with a delegate, of another mint, frozen, or not of the token program is `InboxWrongAccount` (`crates/engine/tests/inbox.rs`, `programs/noirwire-orderbook/src/inbox_tests.rs`).

## 5. Rollup instructions

Common: `inbox_credit_v4` needs gate bit 8 set (else `FeatureGateClosed`, 194 as built) and `cursor.mode` equal to 1 (else `InboxModeInvalid`). `inbox_skip_v4`, `acknowledge_sweep_v4` and `set_inbox_mode_v4` are admin calls behind no gate (class `Exit`), so a switched-off route can always be wound down. The unsuffixed `deposit` is replaced by `deposit_v4` (section 6).

### 5.1 The ring rule (base side, restated for readers of the cursor)

1. A new record takes slot `(next_seq - 1) mod 128`; that slot last held `next_seq - 128`.
2. It may be reused only when that record is resolved (4.7), that is, `next_seq - 128 <= released`. Equivalent form: the ring accepts a deposit iff `next_seq - released <= capacity`.
3. `released` rises only through `sweep_inbox` and `refund_deposit`, only over a contiguous run of resolved records, and never past `credit_ack`.
4. So a record is overwritten only after it was marked, and, if bound for credit, swept, and, if refundable, refunded. A refundable record awaiting its refund blocks reuse of its slot and nothing else: the cursor passes it at once. A record bound for credit is released by its sweep whether or not the cursor has passed it, which is why a sweep goes no further than the cursor (4.5).

### 5.2 `inbox_credit_v4` (route 1: the rollup reads the inbox)

Signer: anyone. Mode 1. Accounts, in order: payer (s, w), exchange (r), root4 (r), meter (w), cursor (w), inbox (r, a base-chain account), ledger (w), sidecar (w), then `n` views (w), `1 <= n <= 8`, one per record to try. W = 5 + n, at most 13 (derived); keys at most 17 with the program. No arguments: `n` is the count of views.

1. Checks: gate and mode; the inbox account address is the program's `["inbox"]` address and its owner is the program, with tag, length 6,368, schema 1, ready 1, **and `inbox.mint` equals the exchange's collateral mint** (else `InboxWrongAccount`: a different mint would credit atoms of another token); ledger, sidecar, root4, meter, cursor as their loaders require. The base read must be at **finalized** commitment (14.1 precondition 3); if the rollup cannot read the account at that commitment the call fails closed (`InboxWrongAccount`) and credits nothing. The 60-second `FINAL_SECONDS` below is a freshness margin for clock skew and is **not** evidence that the base transaction is rooted.
2. `if inbox.credit_ack > cursor.ack_seen { cursor.ack_seen = inbox.credit_ack }` (written only when it increases).
3. Window: let `h = inbox.next_seq`. The lower ring bound is saturating: if `cursor.next_seq < max(1, h - 128)` (computed as `h.saturating_sub(128).max(1)`) the ring has reused slots the cursor never decided, and the call fails `InboxGap` and credits nothing; the way on is `inbox_skip_v4` (5.5). If `cursor.next_seq > inbox.credit_ack` there is nothing the base chain has marked and the call succeeds, writing only `ack_seen` (a stale read is harmless, 8.2).
4. For view `v` in order, with `s = cursor.next_seq`, stop (success, keep what was done) at the first of: `s > inbox.credit_ack` (the base chain has not marked it); the record is not final (`now < record.time + FINAL_SECONDS`, `now` the rollup clock); a record bound for credit that cannot be credited now (5.4). On the first lap (`s <= 128`) the term `s - 128` is never formed, so nothing underflows.
5. A record the base chain marked refundable (state 2, or 3 once refunded) is passed: `disp = 2`, nothing credited, its view account not read.
6. For a record bound for credit (state 1), a view whose address differs from the program address `["view", record.depositor]` fails `InboxViewMismatch` (the whole transaction fails; the caller cannot make a good deposit look uncreditable by passing a wrong account). A view at the right address that is **malformed, or whose owner field differs from the depositor**, is not a failure: the record waits (5.4 rule 1).
7. Decide the record bound for credit with `credit_or_wait` (5.4). On a credit write `disp = 1` and advance `cursor.next_seq` by 1.

Work bound: at most 8 records; each is one view check and one credit; no ledger scan. Loaded bytes (derived): ledger 10,485,616, sidecar 4,415,072, exchange 596, root4 256, meter 88, cursor 88, inbox 6,368, eight views 38,848 = 14,946,932 (14.25 MiB), under the 64 MiB limit. Compute is not measured (E3).

### 5.3 Route 2 is not built

The operator relay (`inbox_relay_v4`, mode 2) is cut (section 2). Its section number is kept so references stay stable.

### 5.4 `credit_or_wait` (one function)

For a final record `(depositor, amount)` bound for credit and its view account `v`, in this order. Nothing is written until the outcome is decided: a record that waits changes no seat, no view, no meter, no total, and the cursor stays on it. Every test that could make the later take or credit fail is run **first, without mutation**, so a failure there ends the call without error instead of failing it. A record bound for credit can never be refunded on the base chain (4.4), so it is not passed: it waits until it can be credited (a view opened, the cap raised, a seat freed), until anyone moves it to its depositor's claim (5.8, every wait but the cap), or until the exchange admin skips it (5.5).

1. `v` is empty (owned by the system program, no data), or holds a schema-0 view, or is malformed, or its owner is not `depositor`: waits.
2. `meter.booked + amount > meter.cap` or `meter.booked + amount > BALANCE_CAP` (code `crates/engine/src/state.rs:76`), the sums formed in u128 so no input can overflow: waits until the cap rises (file 02 7.2).
3. The view is seated (`is_seated`): credit the seat. Otherwise: `amount >= Exchange.min_seat_deposit` **and** a preflight (no mutation) shows that `credit_view`'s take would succeed (a free seat exists, so `SeatTableFull` cannot fire; a take needs no page and reserves nothing, file 01 3.5): take a seat and credit it; else waits.
4. On credit: seat collateral `+= amount` (through `credit_view`); `meter.booked += amount`, `meter.inflow_total += amount`, `meter.high_water = max(high_water, booked)`; `cursor.credited_total += amount`; `disp = 1`.
5. On a wait: the call ends, keeping the records it decided before, and the reason (no view, cap, no seat, seat too small) is logged, not stored.

The seat checks that today's `deposit_tokens` makes before it credits (code `trader.rs:541-570`) are the same ones, run in preflight form: `deposit_v4` keeps the failing form (it can fail the caller's own call), the inbox uses the waiting form.

**What still fails the whole call** (the caller supplied something wrong, not the depositor): a wrong view address for a record bound for credit (5.2 rule 6), a wrong mint (rule 1), the gate or mode, an unreadable inbox. Vectors in 15.8: seq 1 with an empty `v`, the same owner appearing twice in one call, and a full home page.

### 5.5 `inbox_skip_v4`: the way past a cursor that cannot go on

Two states stop the cursor for good: a record bound for credit that can never be credited (its depositor never opens a view, or the seat minimum is never met), and a cursor behind the ring window (5.2 rule 3: the ring reused slots the cursor never decided, after a sweep that went further than the cursor, 4.5, or a rollup restore). `inbox_skip_v4` is the exchange admin's way past each, and it moves no token.

Signer `exchange.admin`. Accounts: admin (s), exchange (r), root4 (r), meter (w), cursor (w), inbox (r), ledger (r), view (r, the account at `["view", depositor]` of the cursor's next record, whether or not one exists), claim book (w): the accounts of `inbox_claim_v4` (5.8) after the admin, in its order. No argument. No gate bit, and run while paused. Cursor mode 0 only, else `InboxModeInvalid`: the admin closes the route before skipping, so no credit call races the skip.

1. Cursor behind the window (`cursor.next_seq < max(1, inbox.next_seq - 128)`): this move writes only the cursor and never opens the claim book, so it works with no book. The cursor moves to the window start, and `cursor.credited_total` becomes `inbox.credited_total` less the amounts of the records marked bound for credit from the window start to `credit_ack`. The records bound for credit it never saw are thereby counted as passed into custody: their tokens reach custody by the sweep, no seat is credited and nothing is booked. The ring no longer holds those records, so the rollup cannot name their depositors: this is the one way a deposit ends as custody surplus, and it needs the operator rule of 4.5 broken or a rollup restore. A cursor that would count more than the base chain marked before the window is refused as corrupt.
2. Otherwise the next record must be marked bound for credit (state 1), final on the rollup clock, and wait as 5.4 finds it now on its depositor alone: no usable view (5.4 rule 1), or a view with no seat and an amount below the seat minimum (5.4 rule 3). Its amount must not take `meter.booked` past the cap. It leaves the queue for the depositor's claim exactly as 5.8 rule 3 writes it: `disp = 1`, `cursor.credited_total += amount`, `cursor.next_seq += 1`, the meter books the amount, and the amount is added to the depositor's entry in the claim book (`ClaimBookFull` when a new entry would be needed and none is left, which writes nothing). No seat or view is written.
3. Anything else is `InboxNotStuck` and writes nothing: no marked record, not final, refundable, creditable now, a record that waits only on the cap (5.4 rule 2: a cap rise credits it), a record that waits only for a free seat (5.4 rule 3: a released seat credits it), and one whose amount would pass the cap. A record that can be credited is credited, never skipped, and nobody skips a record that waits on the exchange rather than on its depositor.

What a skip does to the depositor: nothing is forfeit. The deposit waits in its claim until the depositor credits it to a seat (`credit_claim_v4`) or takes it back (`refund_claim_v4`), as a claim made with the route open does (5.8). A record bound for credit is still never refunded on the base chain; the claim is how its depositor gets it back. No skip pays any key. Every refusal comes before any write. Tests: `crates/engine/tests/inbox.rs` (`a_skip_needs_mode_zero_and_a_marked_final_record_that_cannot_be_credited_now`), `programs/noirwire-orderbook/src/inbox_tests.rs` (`only_the_exchange_admin_skips_with_the_cursor_closed_and_only_a_record_no_credit_can_pass`, `a_skip_leaves_a_record_the_cap_would_stop_in_the_queue_for_a_cap_rise`), and the deposits story of `make test-v4`.

A cursor restored to an older rollup state is not detected: the cursor, the ledger and the meter are one rollup state, restored together, and the credits lost with the restore are credited again once, from the base marks, which never changed. A restore of the cursor alone, without the ledger, would credit twice; 14.1 precondition 1 is the control.

### 5.6 `acknowledge_sweep_v4`

Signer `exchange.admin` (a separate key from `inbox.admin`, which is the base-chain admin set at `init_inbox`; the two are different accounts' authorities and may be different keys). Accounts: admin (s, w), exchange (r), root4 (r), meter (r), cursor (w), custody (r), inbox (r, always passed in mode 1; keys 8, 7 in mode 0). Argument: `swept_total` u64. W = 2. No gate bit (see the common rules of 5.1).

1. `swept_total >= cursor.swept_acked_total` (equal is a successful no-op), `swept_total <= cursor.credited_total`, and `swept_total <= inbox.swept_total` as read at finalized commitment (the base chain must already show the sweep), else `SweepMismatch`.
2. Mode 1: `swept_total == inbox.swept_total` as read, else `SweepMismatch`. Mode 0: no inbox account is passed and the value is the operator's statement; rule 3 still guards it.
3. **This is a coverage check, not a delivery receipt.** Custody must cover the liabilities after the acknowledgment: `custody.amount + (cursor.credited_total - proposed_ack) >= meter.booked`, written in widened (u128) arithmetic, where `proposed_ack = swept_total`. It says custody plus the still-unswept credit is at least `booked`. It does not prove that the swept tokens arrived: if custody already held a surplus (a plain donation into custody, or an earlier unacknowledged sweep), the check can pass before the swept tokens land. That is accepted and harmless to depositors: the cursor's `unswept` then falls, a withdrawal is still limited by `UnsweptFunds` (6.3) to the real custody balance, and a transient surplus is **never spendable**: nothing in this part treats surplus as credit (13.2). The check stops the cursor releasing `unswept` when custody is short; it does not claim to verify the transfer.
4. `cursor.swept_acked_total = swept_total`.

Idempotent: a repeat writes nothing new.

### 5.7 `set_inbox_mode_v4`

Signer `exchange.admin`. Accounts: admin (s, w), exchange (r), root4 (r), cursor (w), claim book (r; read only for mode 1, which is refused unless the book loads, so mode 0 always works). Argument: `mode` u8, 0 or 1; any other value, including 2, is `InboxModeInvalid`. W = 2; keys 6; no gate bit (it must be callable to turn the feature off). The cursor is the only deduplication ledger, so switching the mode off and on cannot repeat or lose a sequence number. This instruction is not behind gate bit 8, so the admin can always set mode 0.

As built (`instructions/v4_inbox.rs`): none of the three has a payer account, and the admin of the two admin calls is (s), not (s, w). `inbox_credit_v4` lists exchange, root4, meter (w), cursor (w), inbox (r), ledger (w), then the views, 1 to 8 (any other count is `MalformedRemainingAccounts`): 6 + n accounts. A record bound for credit names its view writable; a refundable one names any account, read-only, which is not read (the SDK passes the depositor's view address): W 3 + the records bound for credit. Once the pool is on (file 08 4.1), the sidecar, writable, comes before the views and the call raises the principal of every seat it credits (`PrincipalUnnamed` when it is missing or read-only): 7 + n accounts, W 4 + the records bound for credit; before, it names no sidecar. It needs gate bit 8 (`inbox_credit`, which needs `core4`; `Root4Data::require_open`), and it is refused while the exchange is paused (`ExchangePaused`), as `deposit_v4` is. The inbox is checked by owner, tag, address from its stored bump, length and schema; the finalized read of rule 1 is the rollup's to provide, and the program cannot check it. A record bound for credit waits unless its view is a ready view whose owner is the depositor; there is no schema-0 view to tell apart, since a view carries no schema. A depositor credited earlier in the same call counts as seated, and a seat take counts the seats the call has already taken, so one depositor twice takes one seat and the free list never runs short mid-call. A call that has nothing to decide succeeds and writes only the cursor; a call that stops at a waiting record logs `record <seq> waits: <reason>`. `inbox_skip_v4` is as 5.5, reads the ledger without writing it, writes the meter, the cursor and the claim book as `inbox_claim_v4` does, and refuses an inbox of another mint (`InboxWrongAccount`). `acknowledge_sweep_v4` lists admin (s), exchange, root4, meter, cursor (w), custody, then the inbox in mode 1 or nothing in mode 0, and refuses an inbox of another mint (`InboxWrongAccount`). The migration writes the cursor in the same call as the meter, `migrate_meter_v4` (file 06 9.6): mode 0, zero totals, whether or not an inbox exists and whatever it has marked, swept or refunded (`Cursor::starting_at`). No cursor decided a record before this one, so it decides from the first record: a record the base chain marked bound for credit before the cursor existed is still credited to its seat once the mode is 1, swept or not, and a refundable or refunded one is passed, so nothing marked early is forfeit. Where it starts: at record 1 while the ring has not lapped (`next_seq <= 129`); once it has, at the window start (`next_seq - 128`) when every record that left the ring was refunded, since none of them is owed to a seat; and at record 1, behind the window, when a record bound for credit left the ring. There every credit is `InboxGap` until `inbox_skip_v4` moves the cursor to the window (5.5 rule 1), and those deposits stay in custody credited to no seat. No sweep or refund stops the meter step or the switch: the switch refuses only a cursor that is not the one the meter step would write for the inbox as it then stands (`MigrationInboxMoved`, when the ring lapped between the two), and the meter step sent again writes it (the move's tool does both, `docs/LAUNCH.md`). The move's tool prints where the cursor starts at the freeze, before the meter step and before the switch, and an `ALERT` with the amount when a record bound for credit has left the ring. Tests: `crates/engine/tests/inbox.rs` (`a_cursor_started_after_records_were_swept_and_refunded_decides_each_once`, `a_cursor_starts_at_the_window_past_refunds_only_and_behind_it_past_a_record_bound_for_credit`), `crates/engine/tests/migration.rs` (`the_cursor_starts_at_the_inbox_first_record_while_the_ring_holds_it`), `migration_v4_tests.rs` (`the_cursor_passes_no_record_bound_for_credit_and_no_sweep_or_refund_stops_the_meter_step_or_the_switch`). 332 (`MigrationInboxReleased`), the refusal an earlier build gave once a record was released, is retired and never reassigned. **The inbox rule up to the switch:** until the switch, the inbox admin runs no `sweep_inbox` past the records the cursor will credit, and no record bound for credit is let leave the ring (4.5); the base calls cannot see the exchange, so the program cannot refuse them there, and the rule is the operator's (docs/LAUNCH.md). An inbox created before the migration therefore stays closed (`flags.open` clear) and is neither marked, swept nor refunded until then (14.1 precondition 5). On a test network that did not migrate it exists only through `dev_cursor_v4()` (admin (s), exchange (w), cursor (w), vault (w), magic program), with the same bytes.

### 5.8 Deposit claims: a record that waits on its depositor leaves the queue

A record bound for credit that waits at the cursor holds up every record behind it (5.4). When it waits on its depositor (no usable view, for example one the depositor closed between the mark and the credit, or an amount below the seat minimum with no seat) or on a free seat, anyone moves it off the queue to the depositor's **claim**, so the cursor goes on and the deposit stays the depositor's. A record that waits only on the custody cap stays: a cap rise credits it, and moving it would book past the cap.

**Where claims are held.** A claim is one entry of the claim book (3.4), keyed by depositor: `amount` and `records`. A second record that waits on the same depositor adds to the same entry. An entry is removed by the call that pays it out.

**Why a book and not one account per depositor.** Creating an ephemeral account at an address that holds lamports on the base chain is refused by the rollup (`InvalidAccountData`, raised in the Magic program), and nothing in the rollup can clear them. Observed on a local rollup with one view creation and its control. One system transfer of the base rent minimum to a per-depositor claim address would stop that depositor's claim from ever being created, and the cursor would hold every later record behind it. The book exists before any record can need it, so no instruction on the deposit route creates an account. The same behaviour and what else it can reach are in `SECURITY.md`.

**The book is public.** Every entry's depositor, amount and record count, and how many there are, can be read in one call. A claim account at a derivable address showed the same fields one by one; the book adds no field, only the whole set at once. Removed entries are zeroed. The bot's health reads the `count` alone.

**`inbox_claim_v4`.** Signer: anyone (the fee payer). Accounts: exchange (r), root4 (r), meter (w), cursor (w), inbox (r), ledger (r), view (r, the account at `["view", depositor]` of the cursor's next record, whether or not one exists), claim book (w, at `["claim-book"]`). No argument. Gate bit 8, refused while paused (`ExchangePaused`), cursor mode 1 (else `InboxModeInvalid`).

1. The inbox is checked as in 5.2 rule 1 (mint included); `ack_seen` is updated as in 5.2 rule 2; a cursor behind the window is `InboxGap`.
2. The next record must be marked bound for credit, final on the rollup clock, and wait as 5.4 finds it now on its view (5.4 rule 1), on the seat minimum or on a free seat (5.4 rule 3). A view at another address is `InboxViewMismatch`, as in a credit. Anything else, including a record creditable now and a record that waits on the cap, is `InboxNotStuck`; so is a record whose amount would take `meter.booked` past the cap.
3. `disp = 1`, `cursor.credited_total += amount`, `cursor.next_seq += 1`; the meter books the amount as a credit does (5.4 rule 4: `booked`, `inflow_total`, `high_water`); the depositor's entry in the book takes `amount += record.amount` and `records += 1`, a new entry when it holds none. No seat or view is written.

The order is fixed: the checks, then every read, then the book's prepared change (`ClaimBookFull` when a new entry is needed and none is left, `MathOverflow` when the amount would overflow, both writing nothing), then the meter, the cursor, and the book last; an error after a write rolls the whole transaction back. One traversal of the live entries a call. Every refusal comes before any write. W 3 (meter, cursor, claim book).

**When the book is full.** A record whose depositor already holds an entry still adds to it, and a record that can be credited directly is credited. A record that needs a new entry is `ClaimBookFull`, writes nothing and holds the records behind it (route 1 only; route T is unaffected) until an owner redeems an entry, the record becomes creditable, or the admin grows the book, below the maximum. A skip adds to the book too, so it does not help. Nothing is lost or paid twice, but no owner has a deadline to redeem, so the wait has no bound. What keeps the book from filling is the mark budget of 4.4, not the book's size.

**`credit_claim_v4`.** Signer: the depositor. Accounts: owner (s), exchange (r), root4 (r), ledger (w), view (w, at `["view", owner]`), claim book (w). Gate bit 8, refused while paused. Credits the owner's whole entry to the view's seat through `credit_view`, taking a seat first when the view has none (`SeatDepositTooSmall` below the seat minimum, `SeatTableFull` with none free), then removes the entry: the last live entry moves into its place and the vacated row is zeroed. The meter booked the amount when the record left the queue, so it books nothing here. Once the pool is on it names the sidecar writable as its one remaining account and raises the seat's principal by the claim, as `deposit_v4` does (`PrincipalUnnamed` otherwise; file 08 4.1). A depositor with no entry is `DepositClaimEmpty` (331).

**`refund_claim_v4`.** Signer: the depositor. Accounts: owner (s), exchange (r), root4 (r), claim book (w), custody authority, custody (w), `to` (w), token program, meter (w), cursor (r). No gate bit and not refused while paused, so a claim can always go back to its depositor, as a withdrawal can. `to` must be a token account of the collateral mint whose owner is the depositor, with no delegate (`checked_payee`, `WrongTokenAccountOwner` otherwise). Pays the whole entry out of custody and books it out of the meter as a withdrawal does (`CustodyShort` while custody and the unswept credit cover less than is booked, file 02 7.3), then removes the entry. A depositor with no entry is `DepositClaimEmpty`. The depositor's signature stays though the payee is pinned: pinning makes a refund by anyone pay only the depositor, but a refund is one of the depositor's two choices, and open to anyone it would let a stranger make it at no cost. A claim that waits for a free seat would be sent back before one frees, and a claim that gathers records until it passes the seat minimum (step 4 adds each to it) would be emptied at every record, so it never reaches the minimum; each costs the depositor a new deposit on the base chain and the wait for its mark. Nobody gains a way out by it either: the payee is an account only the depositor's key moves.

**The admin calls on the book.** All three are `NextOnly` with no gate bit, signed by the exchange admin, and none takes a payer account: the exchange pays the rent through the rollup rent vault and takes it back.

- `add_claim_book_v4`: admin (s), exchange (w), root4 (r), claim book (w), rollup rent vault (w), magic program. Creates the book at 212 entries, ready (3.4).
- `grow_claim_book_v4(entries)`: the same accounts; 1 to 213 entries, one step a call.
- `close_claim_book_v4`: admin (s), exchange (w), root4 (r), cursor (r), inbox (r), claim book (w), rollup rent vault (w), magic program. A decommissioning step only: refused unless `count` is 0, the cursor's mode is 0, and the rollup's read of the inbox shows intake closed and every marked record decided (`cursor.next_seq > credit_ack`). The rent goes back to the exchange. The admin command (`ACTION=claim-book CLOSE=yes`) is stricter: it reads the base chain at finalized commitment and also refuses a record not marked, a record bound for credit not yet swept and a sweep not yet acknowledged.

**Ready before anything needs it.** The book is created, grown to the maximum, read back at finalized commitment (tag, length, `count` 0, ready) and only then is base intake opened or any record marked 1. `configure_inbox` is a base-chain flag and cannot see the rollup, so this is a precondition of the admin tool and of 14.1; the mark budget (4.4) is the backstop, since a missing book gives no slot. `set_inbox_mode_v4(1)` refuses without the book. Mode 0 and a skip that moves the cursor to the window start work without it, and a routine pause keeps it.

**Upgrading with claims outstanding.** A network with a live cursor may hold claims in the earlier form, one account `["deposit-claim", depositor]` each (tag `nwdclaim`, 64 bytes). Each holds an amount already booked in the meter and passed by the cursor: collateral owed, not rent. The upgrade to the book touches no inbox state: the cursor, the meter and the base inbox keep their layout and bytes, and the cursor creation of `migrate_meter_v4` is never run again on a route that has state. Before the upgrade, close base intake, stop marking, set mode 0, run no skip, and find every such claim (a program-account scan for the tag and length, or, if the rollup serves no scan, the cursor's transaction history, since every claim and skip wrote the cursor), then have each drained under the earlier build by its owner (`credit_claim_v4` or `refund_claim_v4`). Upgrade only when the scan finds none, and record it. Records not yet decided carry over and get their first decision under this build, after the book is ready. A network with no account at `["inbox-cursor"]` never had a claim, since both claim paths load the cursor. A call that moves an earlier claim into the book is not built.

**What the book costs a call.** `inbox_claim_v4` loads 393,240 bytes of book beside the ledger's 10,485,616 (10,878,856, about 11 MB of 64 MiB); `credit_claim_v4` with the sidecar loads about 15.3 MB. The four deposit-route calls write at most 4 data accounts, and because the book is writable in all four, they run one at a time. One traversal is about 82,000 compute units at 8,192 entries (estimated, E12 measures it).

**Why it is safe.** A claim is booked in the meter like a seat's collateral, and its tokens reach custody by the sweep like a credited record's, so the identity of 13.2 holds with claims as one more liability beside seat collateral. A record is decided once (the cursor), a claim is paid once (its entry removed in the same instruction that credits or pays it, and the amount never booked again), the sum of live entries is part of what the meter books (DI9), only the depositor's own signature moves it, and only to its own seat or its own token account. Nobody can make a creditable record into a claim (the claim refuses it), and a third party who empties the seat table makes the record a claim, not a loss: the depositor credits it once a seat is free, or takes it back. Tests: `crates/engine/tests/inbox.rs` (`a_record_whose_depositor_closed_its_view_after_the_mark_leaves_the_queue_for_its_claim`, `a_claim_takes_only_a_record_that_waits_on_its_depositor_or_on_a_seat`), `programs/noirwire-orderbook/src/inbox_tests.rs` (`a_depositor_who_closes_its_view_after_the_mark_holds_up_no_one_and_keeps_its_deposit_as_a_claim`, `a_record_that_waits_only_for_the_cap_stays_in_the_queue_and_no_claim_takes_it`, `only_the_depositor_credits_its_claim_to_a_seat_and_the_meter_is_not_booked_twice`, `only_the_depositor_takes_its_claim_back_to_an_account_it_holds_and_the_meter_books_it_out`).

**Keepers.** The deposit keeper calls `inbox_claim_v4` when a credit call stopped at a record for a reason other than the cap, once the record has waited one keeper round. The inbox crediting bot does so (5.9). The mark, the sweep and its acknowledgment are the admins' calls (4.4, 4.5, 5.6), and no bot sends them: the admin command builds each (`ACTION=inbox-mark`, `ACTION=inbox-sweep` and `ACTION=inbox-sweep-seen`, `ops/next-admin.ts`), printing the mark and the sweep for the inbox admin to sign on the base chain and sending the acknowledgment as the exchange admin.

### 5.9 Who credits, and how fast

**Who.** The inbox crediting bot, `ops/inbox-credit.ts`, its own process with its own key (`<network>-inbox-credit.json`), not a duty of the liquidation keeper: the keeper's pass runs for seconds to minutes and stops on repeated failures, and a deposit should reach its seat within seconds of becoming final. Every round it reads the exchange, root4, the cursor, the meter, the inbox as the rollup reads it and the rollup clock, and sends at most one rollup call (`ops/inbox-credit-plan.ts`, a step function with no network, tested in `tests/inbox-bot.test.ts`):

1. `inbox_credit_v4` from the cursor's `next_seq` over the next records that are marked (`seq <= credit_ack`, not pending) and final, up to `MAX_CREDITS_PER_CALL` (8), in seq order, naming each record bound for credit with its view writable and each refundable or refunded one read-only, and naming the sidecar once the pool is on (`root4.home_pages != 0`). It never names a record below the cursor, and sends nothing on a read whose cursor is behind one it has already seen, so it does not even try to credit a record twice.
2. `inbox_claim_v4`, naming the claim book, for a record bound for credit when the last credit failed or landed and left the cursor on it, and the record does not wait on the cap (5.8). A failed credit is not a claim: the program decides what may be claimed and refuses anything else (`InboxNotStuck`), which changes nothing, so the attempt is a probe.
3. Nothing while the cursor's mode is 0, gate bit 8 is clear, the exchange is paused, the next record is not marked or not final, it waits on the cap, or the cursor is behind the ring's window (`InboxGap`, which only the exchange admin's `inbox_skip_v4` resolves, 5.5).

A credit that fails is sent again at half its size, down to one record, and that record is claimed next, so a record whose call fails holds up the records behind it for at most four rounds. It then pays one refund a round on Solana, `refund_deposit` (4.6), for the oldest record the admin marked refundable, to the depositor's associated token account; a refund that fails is tried again a minute later and holds up no credit and no other refund. The bot never creates a token account: one it created with the depositor as owner would give its rent to the depositor, who could close it and repeat until the bot's SOL is gone. So a refund to an associated token account the depositor closed or that is frozen fails every time, and since the ring releases in order (3.1, 4.7) the record holds every later slot until it is refunded. Once the refund of the same record has failed for `INBOX_CREDIT_ALERT_AFTER` (300 s) the bot says an `ALERT` naming the record, the depositor and the program's error, holds its healthy ping while it stands, and its health file names it (`refundFailing`). The way out needs no program change and no admin key: the admin command refunds that record to another token account the depositor owns (`ACTION=inbox-refund SEQ=<seq> [TO=<token account>]`), after checking on Solana that the record is refundable and the account is an initialised, unfrozen token account of the inbox's mint whose owner is the depositor, with no delegate, as rule 2 of 4.6 requires. With `TO` left out the command uses an account the depositor already holds that passes those checks. Where the depositor holds none it sends nothing: anyone can create such an account without the depositor's signature, and `TO` then names it. The key is the fee payer of each call and signs nothing else: the credit, the claim and the refund are open to anyone.

The bot cannot credit a record the inbox admin has not marked. Every record, bound for credit or refundable, waits for the inbox admin's mark (`ack_inbox`, 4.4), which no bot sends, so the route is only as fast as that signer: a deposit reaches its seat no sooner than the admin marks it, however often the bot runs.

**Reasons a record waits, reported apart.** The cap, a full claim book (`ClaimBookFull`), a change of eligibility (`InboxNotStuck` after a failed credit: the credit is retried, and the bot alerts if the same record's credit keeps failing with a transaction error) and the cursor behind the window (`InboxGap`, the admin's skip). The sweep limit is unchanged: no sweep goes past the cursor (4.5).

**How fast.** A deposit is credited about `FINAL_SECONDS` (60) after it lands on the base chain, plus the time to its mark, plus one round of `INBOX_CREDIT_EVERY` (2 s). A round whose send landed is followed at once, so a backlog of `n` records takes `ceil(n / 8)` calls back to back.

**What the bot alerts on.** Waiting for the mark is the normal case, and only the inbox admin ends it: the oldest record with no mark is a health figure, `markWaitSeconds`, its age on the rollup clock, and an `ALERT` only once it passes `INBOX_MARK_ALERT_AFTER` (21,600 s, six hours, a setting of its own), so a multisig that takes hours to sign pages nobody. A marked record is the bot's to move: once the bot has read the record at the head of the queue marked, the record must be decided by the cursor within `INBOX_CREDIT_ALERT_AFTER` (300 s, on the bot's clock from that read), or the bot alerts, naming what it waits on (finality, a credit that does not land, its depositor, the cap, the route closed, the pause, a gap, a stale read). A refund that keeps failing alerts as above. The ring's occupancy, `next_seq - 1 - released` as the rollup reads the inbox, is in the health file, `occupancy`, and the bot alerts once it reaches 64, where the sweep policy sweeps (12.4): at 128 every deposit is refused. Each alert holds the healthy ping while it stands and ends with a `RECOVERED` line. The health file also carries the records waiting, the oldest one's age and what it waits on, the credits, claims and refunds sent and the failures (README section 5), and `claimBook`: its `count`, capacity and the mark budget's free slots, read with a data slice. A missing book is reported without an alert while intake is closed and the mode is 0, and is an alert otherwise; the bot alerts at 75 percent occupancy (proposed), early enough to grow the book.

**What stays with the admins.** The mark (`ack_inbox`), the sweep (`sweep_inbox`) and `configure_inbox` need the inbox admin, the program's upgrade authority at `init_inbox`; `acknowledge_sweep_v4`, `inbox_skip_v4` and `set_inbox_mode_v4` need the exchange admin. A bot key may send none of them, so every record waits on the inbox admin's mark, and the bot's speed is bounded by how often the admin marks. A refused or frozen refund account, and a record skipped by `inbox_skip_v4`, are the depositor's and the admin's to settle: the bot names them in its log and alerts on the refund, and the admin command pays such a refund to another account of the depositor's. A claim's credit (`credit_claim_v4`) and refund (`refund_claim_v4`) need the depositor's signature.

## 6. The launch path (route T) and the withdrawal path

### 6.1 How USDC gets in today, and what changes

Route T has two stages. Stage one is outside this program: the user's USDC on the base chain is moved into the rollup as a token balance of the user's deposit key by the rollup operator's payments relay (one delegation session per deposit). Stage two is `deposit_v4`: inside the rollup, it moves that balance into the exchange's custody token account and credits the seat in one instruction, so a credit without a transfer is impossible (RULES.md section 11). Route T needs no sequence ledger because the tokens and the credit move in the same atomic instruction.

A deposit needs the beneficiary's view to exist (`open_trader_signed_v4`), exactly as today. The view is opened first by the terminal; opening costs the user nothing (the Exchange pays, refundable).

### 6.2 `deposit_v4`

Signer: the depositor. Gate `core4`. Accounts, in order: depositor (s, w), exchange (r), root4 (r), meter (w), ledger (w), sidecar (w), view (w, the beneficiary's), custody authority (r), custody (w), from (w, a token account of the depositor), token program (r). W = 7, 8 when a separate fee payer signs; keys 12 (derived). Argument: `amount` u64. Collateral token only: there is no `asset` argument.

Rules, in this order (the order is the security order of the code today: tokens move, custody is checked, only then is the seat read, so a depositor who does not hold the amount learns nothing about a seat; code `trader.rs:505-535`):

1. Gate `core4`; `amount > 0` (`ZeroAmount`).
2. The custody leg is the collateral token's registered custody (the existing `custody_leg`), `from` is a token account of the collateral mint owned by the depositor (`checked_holding`, code `programs/noirwire-orderbook/src/custody.rs:216-225`).
3. Move `amount` from `from` into custody (`transfer_in`, code `custody.rs:257-268`).
4. `custody.amount <= BALANCE_CAP` (`CustodyCapReached` 150, code `custody.rs:37-43`, `errors.rs:249`).
5. `meter.booked + amount <= meter.cap`, else `CustodyCapReached` 150 (one code, not a second one). The transfer in rule 3 is rolled back with the instruction.
6. Credit through the shared `credit_view` (takes a seat when needed: `SeatDepositTooSmall` 156 below `min_seat_deposit`, `SeatTableFull` 13).
7. `meter.booked += amount`, `inflow_total += amount`, `high_water = max(high_water, booked)`.

Loaded bytes (derived): ledger 10,485,616, sidecar 4,415,072, view 4,856, meter 88, root4 256, exchange 596, custody 165, from 165 = 14,906,814 (14.2 MiB).

As built (`instructions/v4_seats.rs`), before the sidecar exists: `deposit_v4` lists depositor (s), exchange, root4, ledger (w), view (w, the beneficiary's), custody authority, custody (w), from (w), token program, meter (w), and takes the live `deposit` arguments (`asset u8`, `amount u64`), so a spot token deposits as live. It runs the live deposit (`deposit_core`, `instructions/trader.rs`): rules 2, 3, 4 and 6 in that order, with a zero amount refused at the credit (`ZeroAmount`); then, for the collateral token only, rules 5 and 7 in one step (`book_inflow`, `instructions/v4_reconcile.rs`): a deposit that would pass the cap is `CustodyCapReached` and rolls back with its transfer. A spot token is not metered. It is an `Admission` row of file 06 3.2: a clear `core4` refuses it with `FeatureGateClosed`, and a paused exchange with `ExchangePaused`.

Tokens that reach custody any other way are `custody surplus`: reported by the reconciliation, never credited (7.1).

### 6.3 How USDC gets out

`withdraw_v4` and `withdraw_by_key_v4` (margin walk, destination rule, `debit_check`: the withdrawal part) pay from custody into the owner's token account inside the rollup, in the same instruction that debits the seat. This part owns the custody leg, and adds one rule:

- **`UnsweptFunds`.** A withdrawal pays at most the custody token balance: `amount <= custody.amount`, else `UnsweptFunds` and nothing changes. With the inbox route on, a seat can hold credit whose tokens are still in the base vault; custody holds `booked - unswept` plus surplus (13.2), so only a run on credited-but-unswept funds can reach this. It is a refusal, not a loss: the sweep (4.5) and its acknowledgment (5.6) make the funds withdrawable, and the operator sweeps early when this error is seen (12.4).

The meter writes are `booked -= amount`, `outflow_total += amount`, made **after the token transfer out**, in the order of the withdrawal part (debit walk and `debit_check`, the custody check above, the seat debit, the token transfer, then the meter), so a transfer that fails leaves the meter untouched and one instruction rolls back as a whole.

As built (`instructions/v4_exits.rs`): `withdraw_v4` and `withdraw_by_key_v4` take the meter (w) after the token program and book the outflow of the collateral token after the payout (`book_outflow`); an outflow above `booked` is `InvariantBroken` and rolls the withdrawal back. `UnsweptFunds` is not built. Every other flow of the collateral token into or out of custody on the next layout books the meter the same way, so `booked` follows custody exactly (file 02 7.2).

The tokens then move from the owner's rollup token account to the owner's wallet on the base chain through the rollup operator's relay (one shuttle, one delegation session, the relay's fee). That leg is the token program's, authorized by the owner's own key; this program holds no state about it.

### 6.4 What "final" means

**A base-chain deposit, before the rollup credits it (route 1).** A deposit is final for this program when its base transaction is rooted. The program cannot see commitment, so finality rests on a **precondition the operator must hold, not on the 60 seconds**: the rollup must read the inbox account at **finalized** commitment (E1's pass criterion includes it), and the instruction fails closed when it cannot know that. On top of that the program requires two things it can see: the inbox record exists in the state the rollup read, and the rollup clock is at least `FINAL_SECONDS` (60) past the record's `time`. The 60 seconds is a margin for clock skew between the base clock stamped in the record and the rollup clock (a slot is about 0.4 seconds, a transaction is rooted 32 confirmed slots after its slot, about 12.8 seconds, and E2 measures the skew, which must be under 10 seconds); it is **not** a proof of rootedness. A record that is not yet final stops the credit loop without error; the next call continues.

**A rollup withdrawal, before the base chain pays it.** A withdrawal is final for this program when `withdraw_v4` returns: the debit, the meter write and the token payout to the owner's rollup token account are one atomic instruction. Nothing in the program waits for a base-chain event after a withdrawal, and no state of ours records a base payout, so there is nothing to replay and nothing that can be paid twice by us. Whether the owner's tokens have reached the base chain is the relay's and the token program's business, finalized when the relay's base transaction is.

**A base mark, before the rollup credits it.** The base chain marks a record first (`ack_inbox`, admin), and the mark is final when that base transaction is rooted. A record marked bound for credit is then owed to the depositor as a seat credit, its tokens free to be swept; one marked refundable is owed back as a refund. A credit is final in the rollup the moment `inbox_credit_v4` returns, and the liability to the depositor ends at that credit (13.1). **No external effect before a committed state:** a restore must never go to a state before a credit whose payout has been signed, and the cursor, ledger and meter are restored together or not at all (14.1 precondition 1).

### 6.5 Replay, both directions

| Direction | Attempt | Why it fails |
| --- | --- | --- |
| base to rollup | credit a seq twice | the cursor decides `next_seq` once; a record below `next_seq` is not credited (5.2) |
| base to rollup | credit a record the base marked refundable, or one not yet marked | the cursor credits only state 1 at or below `credit_ack`; state 2 or 3 is passed, crediting nothing (5.2) |
| base to rollup | credit again after a rollup restore | the cursor, ledger and meter are one rollup state; a credit lost with the restore is credited once more from the unchanged base mark, never on top of a surviving one (5.5, 14.1 precondition 1) |
| base to rollup | replay a base deposit transaction | a signed base transaction cannot be re-sent past its blockhash; and a re-sent copy would be a new deposit with a new seq, paid for by the depositor's tokens again |
| base to rollup | a record overwritten by a later lap | the ring reuses a slot only after the record is resolved (5.1) |
| rollup to base | repeat an acknowledgment range | `to_seq <= credit_ack` fails `AckRange` and writes nothing (4.4) |
| rollup to base | give one seq two dispositions | a state moves forward once; `DispositionInvalid` on any state not 0 |
| rollup to base | sweep a range twice | `upto_seq <= swept_seq` fails `SweepRange`; the amount is computed from stored records, not supplied |
| rollup to base | refund twice, or refund a record bound for credit | state must be 2; it becomes 3; records bound for credit are state 1, and nothing moves 1 to 2 |
| rollup to base | acknowledge the sweep twice | `swept_total` is an absolute, monotone value; equal is a no-op (5.6) |
| route T | deposit twice | one instruction moves tokens and credits; there is no pending record |
| withdraw | pay twice | one instruction debits and pays; the debit fails the second time |

## 7. Dispositions, in one place

Every inbox sequence number ends in exactly one of these. Base state is the inbox `states` value; rollup `disp` is the cursor's.

| Outcome | Rollup `disp` | Base state | Tokens | Who moves them |
| --- | --- | --- | --- | --- |
| credited | 1 | 0 then 1 (`ack_inbox`, before the credit) | vault, then an account of the sweep owner, then custody | admin sweeps (4.5); the relay or a plain transfer brings them to custody; `acknowledge_sweep_v4` |
| credited to the depositor's claim (bound for credit, waiting on its depositor or a seat) | 1 | 0 then 1 | as credited; in custody they back the claim until the depositor credits it to a seat or takes it back | anyone, `inbox_claim_v4`; then the depositor, `credit_claim_v4` or `refund_claim_v4` (5.8) |
| skipped to the depositor's claim (bound for credit, waiting on its depositor, the route closed) | 1 | 0 then 1 | as credited to the depositor's claim | exchange admin, `inbox_skip_v4` (5.5); then the depositor, as for a claim (5.8) |
| passed by a cursor moved to the window start (bound for credit, never read: 4.5 broken or a restore) | none written | 0 then 1 | as credited; in custody they are surplus, held by no seat | exchange admin, `inbox_skip_v4` (5.5 rule 1) |
| passed as refundable | 2 | 0 then 2 (`ack_inbox`) | stay in the vault until refunded | anyone calls `refund_deposit`; the payee is an account of the depositor |
| refunded | 2 (unchanged) | 3 | back to the depositor | `refund_deposit` |

A refundable record does not stall the cursor: it passes at once. It does not get overwritten: its ring slot is released only after the refund, and until then it blocks the append of later records (3.1). It does not need a ledger scan to be found: the record carries the depositor, and `refund_deposit` pays only an account of that depositor. A record bound for credit that cannot be credited does stall the cursor (5.4); the way past it is its depositor's claim (5.8), or with the route closed the skip (5.5).

## 8. Rules, freshness and trust

### 8.1 Rules a test can check

1. **One cursor.** `cursor.next_seq` only increases, by exactly 1 per decided record, and every number below it has `disp` 1 or 2, except the numbers a move to the window start passed (5.5 rule 1).
2. **Credit needs a final record the base chain bound for credit.** A record is credited only if `now >= time + FINAL_SECONDS`, the inbox is read at finalized commitment, `cursor.next_seq <= inbox.credit_ack`, and its base state is 1.
3. **Pass the refundable, wait on the rest.** A refundable record is passed in the same call, crediting nothing. A record bound for credit that cannot be credited ends the call without error, the cursor stays on it, and no seat, view, meter or total changes. Only its depositor's claim takes it past (`inbox_claim_v4`, or `inbox_skip_v4` with the route closed; 5.8, 5.5).
4. **Ring.** An append needs `next_seq - released <= 128`; `released` is the contiguous resolved prefix and never exceeds `credit_ack`.
5. **Acknowledgment.** An `ack_inbox` range starts at `credit_ack + 1`, ends at or below `next_seq - 1`, and every state in it was 0.
6. **Sweep.** A sweep covers only records at or below `credit_ack`, pays the sum of the credited ones, and cannot be repeated for a range.
7. **Refund.** A refund pays the recorded amount to a token account whose owner field is the recorded depositor and that has no delegate, once, from state 2 only.
8. **Cap.** An inbox credit that would pass `meter.cap` or `BALANCE_CAP` waits; `deposit_v4` is refused with 150.
9. **Mode and gates.** Mode 0, gate bit 8 clear: `inbox_credit_v4` refuses and writes nothing; `flags.open` clear: `base_deposit` returns `InboxClosed` (and only that instruction).
10. **Withdraw floor.** A withdrawal above `custody.amount` is refused with `UnsweptFunds` and writes nothing.
11. **No double pay.** No record is both credited (or skipped) in the rollup and refunded on the base chain: the first needs base state 1, the second base state 2, and no state moves between them.

### 8.2 Why freshness is not a safety property

A stale read of the inbox shows an older `next_seq`, an older `credit_ack` and fewer records. Crediting from it credits records that were final and marked bound for credit when the snapshot was taken, in order; a newer read would credit the same ones, because a mark never changes. A record the stale read shows pending is one the cursor waits for. A record cannot be replaced under a stale reader while the cursor has not passed it, because a slot is reused only after the record is resolved, and a sweep goes no further than the cursor (4.5). So the only cost of staleness is latency, and E1 measures it. This argument holds only for reads of **finalized** state (14.1 precondition 3): a read of a state that is later rolled back on the base chain could show a record that never became final.

### 8.3 What each route trusts

| | Route T (launch) | Route 1 (rollup reads) |
| --- | --- | --- |
| A credit with no deposit | impossible | impossible: the record is program-written, depositor-signed, and the base read is finalized |
| Operator holds user tokens | in the relay's shuttle, minutes | in the program vault until swept; then the sweep destination |
| A credit and a refund of one deposit | impossible | impossible whatever any key signs: credit needs base state 1, refund base state 2, and a mark never changes (4.4) |
| Base mark of a record | none needed | admin-signed `ack_inbox`, before the rollup credits; **the program cannot check it against the rollup** (4.4). A wrong mark refunds a creditable deposit, or holds one at the cursor |
| Tokens leave the vault | not applicable | records bound for credit only to an account of the sweep owner, fixed at `init_inbox`, never changeable; refundable records only to an account of their depositor |
| Recovery without the operator | the deposit key's own return route | a refundable record: anyone refunds it to the depositor. None for a pending record |

**The trust model, plainly.** Who can lose a depositor's money, and how:

- **`inbox.admin`** (base chain) marks records and sweeps. Alone it can refund a deposit that could have been credited (no loss), or bind for credit a deposit that cannot be credited, which then waits at the cursor. It cannot pay a record twice, cannot pay a refund to anyone but the depositor, and cannot sweep to anyone but the sweep owner.
- **`exchange.admin`** (rollup: skip, mode, acknowledgment of sweeps, the custody cap) can skip a waiting record to its depositor's claim (5.5), which forfeits nothing.
- **The sweep owner** receives the tokens of every record bound for credit and must bring them to custody. As built it is an operator-held key, trusted with those tokens for the minutes they are in its account, as route T trusts the relay's shuttle; it can take them, and that is the one way a key can take deposits on route 1. Removing that trust needs the sweep to go straight into the rollup's custody (E4b), which the program does not build.
- **The program upgrade authority** is checked once, by `init_inbox`, and can change the program; that trust is outside this part.

`inbox.admin` and `exchange.admin` are different authorities and may be held by different keys; neither is the program upgrade authority. No single key, and no pair of them, can make one deposit pay twice; the sweep owner is the one key that can take tokens, and only those of records bound for credit.

## 9. Invariants

These hold after every instruction of this part, on a cut where the base state is after the base transaction and the rollup state is after the rollup instruction being tested.

- **DI1 Vault.** `vault.amount = deposited_total - refunded_total - swept_total + vault_surplus`, `vault_surplus >= 0` (tokens that reached the vault outside `base_deposit`; reported, never credited).
- **DI2 Unswept.** `credited_total >= swept_acked_total`; `unswept = credited_total - swept_acked_total`.
- **DI3 Liability.** `L = deposited_total - cursor.credited_total - refunded_total >= 0`. `L` is the amount owed back or not yet decided: pending, uncredited deposits and refundable ones. It is a liability, never backing.
- **DI4 Ordering.** `released <= credit_ack`, `swept_seq <= credit_ack` and `cursor.next_seq - 1 <= credit_ack` (the cursor never passes the base mark) are enforced; `swept_seq <= cursor.next_seq - 1` (a sweep goes no further than the cursor, 4.5) is the operator's and detected by the reconciliation.
- **DI5 Backing.** `vault.amount - L - vault_surplus = cursor.credited_total - swept_total` (credited, not yet swept, tokens that are in the vault).
- **DI6 Exchange identity.** `custody.amount + (vault.amount - L - vault_surplus) + (swept_total - swept_acked_total) = booked + custody_surplus`, `custody_surplus >= 0` (13.2). A record a cursor moved to the window start passed (5.5 rule 1) adds its amount to `cursor.credited_total` and nothing to `booked`, so from then on it is part of `custody_surplus`, wherever its tokens are on the way to custody; a record skipped to its depositor's claim is booked, as a credit is.
- **DI7 No credit without a record.** `cursor.credited_total <= deposited_total`.
- **DI8 Cap.** `booked <= cap` after every credit; a cap lowered below `booked` is refused by the meter part (`CustodyCapBelowBooked`).
- **DI9 Claims are booked.** The sum of the live entries of the claim book is part of the meter's `booked`: a claim or a skip books it once, and a claim credit moves it to a seat with no meter change.

## 10. Failure and refusal behaviour

| Instruction | Refusal | What is written |
| --- | --- | --- |
| `init_inbox` | not the upgrade authority; exists; wrong vault | nothing |
| `configure_inbox` | not admin | nothing |
| `base_deposit` | closed, too small, ring full, wrong account | nothing (token transfer is rolled back with the instruction) |
| `ack_inbox` | range, disposition, state | nothing |
| `sweep_inbox` | range, destination not an account of the sweep owner | nothing |
| `refund_deposit` | state not 2, payee not an account of the depositor | nothing |
| `inbox_credit_v4` | gate, mode, wrong inbox or mint, cursor behind the ring window, view address mismatch for a record bound for credit | nothing from the failing call (a call that decided earlier records and then hits a mismatch fails as a whole) |
| `inbox_credit_v4` | no marked record, not final, stale read | success, nothing written but `ack_seen` |
| `inbox_credit_v4` | a refundable record | passed (`disp` 2) and the loop continues |
| `inbox_credit_v4` | a record bound for credit with no view, a malformed view, a wrong owner, the cap, no seat, seat too small | the call ends with what it decided before; the record waits |
| `inbox_skip_v4` | not admin, mode not 0, wrong inbox or mint, nothing stuck (`InboxNotStuck`) | nothing |
| `inbox_claim_v4`, `inbox_skip_v4` | a depositor with no entry and a full book (`ClaimBookFull`); no book | nothing; the record waits |
| `credit_claim_v4`, `refund_claim_v4` | no entry (`DepositClaimEmpty`); no book | nothing |
| `set_inbox_mode_v4(1)` | no claim book (`WrongOwner`), a book not ready (`NotReady`) or whose bytes contradict each other (`ClaimBookCorrupt`) | nothing |
| `grow_claim_book_v4` | a count outside 1 to 213, or past the maximum (`InvalidGrowth`) | nothing |
| `close_claim_book_v4` | entries left, mode not 0, intake open or a marked record undecided (`ClaimBookInUse`) | nothing |
| `acknowledge_sweep_v4` | not monotone, above credited, differs from base, custody short | nothing |
| `deposit_v4` | gate, zero, wrong mint or owner, cap, seat | nothing |
| withdrawal | `UnsweptFunds` and the rest of 5.6 | nothing |

## 11. Error codes

219 `InboxFull` and 221 `InboxGap` keep their numbers. 220 is unused. The others are (proposed) 240 to 250; the names are the contract.

As built (`programs/noirwire-orderbook/src/errors.rs`), those numbers were in use, and the inbox's codes are 268 `InboxClosed`, 269 `DepositTooSmall`, 270 `InboxFull`, 271 `InboxWrongAccount`, 272 `AckRange`, 273 `DispositionInvalid`, 274 `SweepRange`, 275 `RefundNotDue`, 276 `InboxGap`, 277 `InboxViewMismatch`, 278 `SweepMismatch`, 279 `InboxModeInvalid`; `UnsweptFunds` is not built. Every refusal of the inbox and cursor machines maps to one of them (`inbox_code`, `instructions/v4_inbox.rs`), except a credit naming no view or more than eight (`MalformedRemainingAccounts`) and an arithmetic overflow (`MathOverflow`); a skip with nothing stuck is 303 `InboxNotStuck`. A sweep or refund payee of the wrong owner, with a delegate, of another mint or frozen is `InboxWrongAccount`. `FeatureGateClosed` is 194.

| Code | Name | Raised when |
| --- | --- | --- |
| 219 | InboxFull | `next_seq - released > capacity` at a deposit |
| 221 | InboxGap | the cursor is behind the ring window |
| 240 | InboxClosed | `base_deposit` while `flags` bit 0 is clear |
| 241 | DepositTooSmall | `amount < min_deposit` |
| 242 | InboxWrongAccount | any inbox, vault, authority, mint, token account, destination or program that is not the exact expected one |
| 243 | AckRange | `to_seq` not in `(credit_ack, next_seq - 1]` |
| 244 | DispositionInvalid | a disposition value other than 1 or 2, wrong length, non-zero padding, or a record not in state 0 |
| 245 | SweepRange | `upto_seq` not in `(swept_seq, credit_ack]` |
| 246 | RefundNotDue | the record is outside the window or not in state 2 |
| 247 | InboxViewMismatch | the view account passed is not `["view", depositor]` |
| 248 | SweepMismatch | the acknowledgment is not monotone, exceeds credited, differs from the base read, or custody does not hold the tokens |
| 249 | UnsweptFunds | a withdrawal larger than the custody token balance |
| 250 | InboxModeInvalid | a mode other than 0 or 1 (2 is reserved), or an instruction in the wrong mode |
| 303 (as built) | InboxNotStuck | `inbox_skip_v4` with no record it may skip: none marked, not final, refundable, creditable now, waiting only on the cap or a free seat, or one whose amount would pass the cap (5.5); `inbox_claim_v4` with no record it may claim: the same, except that a record waiting on a free seat is claimed and one whose amount would pass the cap is not (5.8) |
| 331 (as built) | DepositClaimEmpty | `credit_claim_v4` or `refund_claim_v4` for a depositor the claim book holds nothing for (5.8) |
| 380 (as built) | ClaimBookFull | `inbox_claim_v4` or `inbox_skip_v4` for a depositor with no entry when every entry is taken (5.8) |
| 381 (as built) | ClaimBookCorrupt | a claim book whose bytes contradict each other (3.4); nothing is written |
| 382 (as built) | ClaimBookInUse | `close_claim_book_v4` with a live entry, the cursor not in mode 0, intake open or a marked record undecided (5.8) |
| 332 (retired) | MigrationInboxReleased | returned by no call: the migration's cursor starts past any sweep or refund (5.7); the number is never reassigned |

Reused unchanged: 150 `CustodyCapReached`, 156 `SeatDepositTooSmall`, 13 `SeatTableFull`, 194 `FeatureGateClosed`, 215 `SchemaUnknown` (proposed; not built).

## 12. What a deposit costs the user, and who is paid

Fees split into the rollup operator's, which stay as they are, and ours. Dollar figures use 57 USD per SOL (1,000,000 lamports = 0.057 USD); rent is in lamports and does not move with the price.

### 12.1 Route T, fixed constants (launch)

| Line | First deposit | Repeat deposit | Whose |
| --- | --- | --- | --- |
| Relay fee (one delegation session, flat) | 0.20 USDC | 0.20 USDC | the rollup operator's, unchanged |
| Sponsor service fee | 0.01 USDC | 0.01 USDC | ours |
| Account setup fee (token account of the deposit key) | 0.05 USDC | none | ours |
| **User pays** | **0.26 USDC** | **0.21 USDC** | |

The setup fee was 0.15 USDC because the sponsor's rent constant was the old 2,039,280 lamports. The real rent of a 165-byte token account is 754,475 lamports (measured, 2026-12-21). Our cost on a first deposit (derived): 754,475 rent + 15,000 for three signatures + at most 8,000 priority = 777,475 lamports = 0.044 USD, against 0.06 USDC collected, a margin of 0.016. On a repeat deposit: 15,000 + 8,000 = 23,000 lamports = 0.0013 USD against 0.01 USDC collected. The setup fee must be computed from the rent function at the time, not held as a constant: `ceil(100 * rent_usd * 1.15) / 100` USDC, with `rent_usd = rent_lamports * price_usd_per_lamport` rounded **up** to a whole cent. Today: 754,475 lamports at 57 USD per SOL is 0.043 USD, times 1.15 is 0.0495, rounded up to the cent 0.05. E0 compares the quoted fee to the current inputs (rent function, price), not to a frozen 0.05.

Nothing in this part asks the operator to change a fee, and nothing in it depends on the relay's fee staying where it is except the arithmetic above.

### 12.2 Route 1 (gated off)

The user's signed base transaction is one transfer into the vault and one record, fee paid by our sponsor, plus a USDC transfer of our flat fee in the same transaction (the mechanism the 0.01 uses today; no program change).

| Line | First deposit | Repeat deposit | Whose |
| --- | --- | --- | --- |
| Relay or session fee | none charged to the user | none | the operator's, paid by us once per sweep |
| Our flat fee | 0.05 USDC | 0.05 USDC | ours |
| **User pays** | **0.05 USDC** | **0.05 USDC** | |

Our cost per deposit `c(N)` with `N` deposits per sweep (derived): the deposit transaction, two signatures plus at most 8,000 priority, is 18,000 lamports = 0.001026 USD; a sweep batch is one relay fee of 0.20 USDC plus ack and sweep signatures and the relay's sponsor transaction, 5,000 + 5,000 + 15,000 + 3 * 8,000 priority = 49,000 lamports = 0.002793 USD, so 0.202793 USD per batch.

| N | batch share | deposit transaction | `c(N)` | against 0.05 collected |
| --- | --- | --- | --- | --- |
| 1 | 0.202793 | 0.001026 | 0.203819 | loss 0.153819 |
| 5 | 0.040559 | 0.001026 | 0.041585 | margin 0.008415 |
| 10 | 0.020279 | 0.001026 | 0.021305 | margin 0.028695 |
| 50 | 0.004056 | 0.001026 | 0.005082 | margin 0.044918 |

Break-even is `N >= 5` (derived: `(0.05 - 0.001026) / 0.202793 = 0.2415` batches per deposit, so `N >= 1 / 0.2415 = 4.14`). If the sweep can be signed by the deposit authority straight into the rollup (E4b), the batch is the 3,000,000-lamport session charge plus the same signatures, 3,049,000 lamports = 0.174 USD, close to the relay figure. The rent of the base accounts, 17,481,675 lamports (1.00 USD), is paid once.

A user also needs a view in the rollup first (route 1 only credits a seat the depositor can already reach; a deposit without one is marked refundable, 4.4). Opening it costs the user nothing.

The claim book's rent, 12,585,600 lamports (0.72 USD) at 8,192 entries, is paid once by the exchange and returned by its close (3.4). A claim costs no rent of its own.

### 12.3 Withdrawal

One relay fee of 0.20 USDC per withdrawal from the rollup to the base chain, the operator's, unchanged, under every route. Batched payouts through a base-chain outbox are cut (section 2).

### 12.4 Sweep policy (proposed)

Sweep (no further than the cursor, 4.5; and ack, and pay refunds) when any of: credited records not yet swept reach 5; unswept exceeds 5,000 USDC; **ring occupancy `next_seq - 1 - released` reaches 64** (half the ring); a withdrawal has been refused with `UnsweptFunds`; 24 hours have passed. Keepers also watch the **oldest unresolved record** and its age: a refundable record unrefunded for more than one hour is paid first, because one such record stalls the ring (3.1), and a record bound for credit that waits at the cursor (5.4) is resolved, by a credit or a skip, before it stalls both. A sparse day costs at most one batch (0.20 USDC) per sweep.

## 13. Reconciliation

### 13.1 Pending uncredited deposits are a liability

A deposit sits in the vault from `base_deposit` to its disposition. Until the rollup credits it, it is not in `booked`, not in `unswept`, and not backing: it is owed to the depositor. The liability `L` (DI3) is `deposited_total - cursor.credited_total - refunded_total`. Between the rollup credit and the base acknowledgment the same tokens are already backing for a credited seat while the base still shows the record pending; `L` uses the rollup's `credited_total`, so that interval is counted as backing, not as liability.

### 13.2 The identity (a test computes it)

For the collateral mint, with every seat counted, on the cut of section 9:

`custody.amount + (vault.amount - L - vault_surplus) + (swept_total - swept_acked_total) = booked + custody_surplus`

Terms: `vault.amount - L - vault_surplus = cursor.credited_total - swept_total` is credited-and-not-yet-swept backing in the vault; `swept_total - swept_acked_total` is tokens swept on the base chain but not yet acknowledged in the rollup. Their sum with `custody.amount` accounts for every token that backs booked collateral. `custody_surplus` is whatever is left (a plain transfer into custody, or tokens that landed and are not yet acknowledged); it is `>= 0`, reported, never credited. The first identity of 7.1 (sum of seat equity equals `booked`) is unchanged and independent.

### 13.3 What a mismatch means

| Observation | Meaning |
| --- | --- |
| `inbox.credited_total > cursor.credited_total` | records are bound for credit that the cursor has not passed yet: normal while it catches up; persistent, a record waits (5.4) and the operator opens the depositor's way to a credit or skips it (5.5) |
| `swept_total > cursor.credited_total` | a sweep ran ahead of the cursor (4.5); its acknowledgment is refused by 5.6 rule 1 until the cursor catches up, and the ring may lap the cursor |
| `vault.amount < deposited_total - refunded_total - swept_total` | tokens left the vault by a path outside this part |
| `custody_surplus` negative | custody is short: stop the sweep and open the shortfall procedure |

### 13.4 Replacement rows for the money tables

| Event | Debit | Credit | Meter and cursor |
| --- | --- | --- | --- |
| `deposit_v4` | custody token account | `seat.collateral` of the beneficiary | `booked += a`, `inflow_total += a`, cap check |
| `inbox_credit_v4` (credited) | base vault tokens, liability to backing | `seat.collateral` of the depositor | `booked += a`, `inflow_total += a`, cap check; `cursor.credited_total += a` |
| inbox record passed as refundable | none | none | `disp = 2` |
| `inbox_skip_v4` (a record) | base vault tokens, liability to backing | `amount` of the depositor's claim | `booked += a`, `inflow_total += a`, cap check; `cursor.credited_total += a`, `disp = 1` |
| `inbox_skip_v4` (the cursor moved to the window start) | base vault tokens, liability to custody surplus | none | `cursor.credited_total` as 5.5 rule 1; nothing booked |
| `ack_inbox` | none | none | base states, `credited_total` |
| `sweep_inbox` | vault | a token account of the sweep owner | `swept_seq`, `swept_total` |
| `refund_deposit` | vault | a token account of the depositor | `refunded_total` |
| `acknowledge_sweep_v4` | none | none | `cursor.swept_acked_total` |
| `credit_claim_v4` | the depositor's claim | `seat.collateral` of the depositor | none: booked when the record left the queue |
| `refund_claim_v4` | custody, the depositor's claim | a token account of the depositor | `booked -= a`, `outflow_total += a` |

Summary table rows: ClaimBook `nwclaimb`, `["claim-book"]`, public read, paid by the exchange, 10,200 to 393,240 bytes, rollup only. Inbox `nwinbox_`, `["inbox"]`, public read, paid by the admin on the base chain, 6,368 bytes, base chain only; deposit vault, associated token account of `["deposit-authority"]`, 165 bytes, base chain only; InboxCursor `nwcursor`, `["inbox-cursor"]`, public, paid by the sponsor, 88 bytes, rollup only.

## 14. Experiments that decide the gate

Run on a hosted devnet rollup of the same class as production, with the program built from this contract. Every pass criterion is numeric. Gate rule: E0, E1, E2, E3, E4a, E5, E6 to E11 and E12 must all pass, **and every precondition of 14.1 must hold**, before route 1 (mode 1) is switched on. E1 failing keeps the inbox off (route 2 does not exist). E4b is optional and decides whether the sweep needs an operator-held account.

### 14.1 Hard preconditions for switching the inbox route on

Each one is a statement the owner confirms in writing in the switch-on record; none is enforced by the program, and the route stays off if any is false.

1. **Rollup restores.** No external effect (a sweep acknowledgment, a payout) is signed for a rollup instruction until that instruction's slot is committed on the base chain, a restore of the rollup never goes to a state before a committed one, and the cursor, the ledger and the meter are restored together, never one without the others. If the operator cannot promise this, the route stays off: a cursor restored without its ledger would credit again records whose credits survived. A whole restore is safe for the inbox: the credits it loses are made again, once, from the base marks, which no restore changes (5.5). Fence procedure before any maintenance that could restore state: clear `flags.open` (stop new deposits), wait until every pending record is decided and every refund paid (drain), switch the mode off, perform the maintenance, run the reconciliation of 13.3, then switch back on in the order below.
2. **Marks and sweeps follow the rollup.** The signing tool marks a record 1 only when it found the depositor, at finalized rollup commitment, with a usable view and a credit that 5.4 would accept, and 2 otherwise (4.4); and it sweeps no further than the finalized cursor's `next_seq - 1` (4.5). A wrong mark cannot pay twice; this rule keeps deposits from waiting at the cursor and the ring from lapping it.
3. **Finalized read.** The rollup reads the inbox at finalized commitment (E1 measures and requires it; if the platform cannot give that, the route stays off).
4. **The keys.** `inbox.admin` and `exchange.admin` are held on separate devices; the sweep owner is the key the owner chose to carry swept tokens to custody, verified at `init_inbox` not to be the deposit authority (4.1), and its trust is stated in 8.3.
5. **Ordered switch.** No record bound for credit leaves the ring before the cursor exists (5.7: the cursor decides from record 1, or from the window when only refunded records left it, so a record marked before it is still credited; one bound for credit that left it is custody surplus until a skip, 5.5). On: `init_inbox`, `configure_inbox(open = 0)`, `set_inbox_mode_v4(1)`, gate bit 8 through `set_features_v4` (with the custody cap at or above stage 1; file 06 section 15 does this last, after cap stage 2), then `configure_inbox(open = 1)` last. Off: **close the base first** (`configure_inbox(open = 0)`), then finalize the high-water (read `next_seq`), then drain: mark every record up to the high-water, keep the credit mode on and gate open until the cursor has passed every one, every refundable record is refunded and every one bound for credit swept and acknowledged, and only then clear gate bit 8 and set mode 0. A record bound for credit that never becomes creditable is skipped (5.5) with the mode at 0, and the drain goes on.
6. **The claim book is ready.** Before `configure_inbox(open = 1)` and before any record is marked 1: the claim book is created, grown to the maximum, read back at finalized commitment and checked (3.4, 5.8), the signing tool marks with the budget of 4.4, and no claim of the earlier per-depositor form is outstanding, with the evidence recorded (5.8, "Upgrading with claims outstanding").

| Id | What | Pass |
| --- | --- | --- |
| E0 | Run route T on devnet for a first and a repeat deposit and read the user's USDC debit and our sponsor's lamport debit | user debit equals 0.26 and 0.21 USDC to the atom; sponsor lamports within 10 percent of 777,475 and 23,000; if the operator's session charge or relay fee differs, the table of 12.1 is rewritten before launch |
| E1 | After a `base_deposit` is rooted, time until a rollup instruction reads `next_seq` including that record; 100 deposits, spaced 5 to 120 seconds apart. The read is at finalized commitment (state the commitment used) | p99 at most 20 seconds, maximum at most 60 seconds, no read ever shows a smaller `next_seq` than an earlier read, and the commitment of every read is finalized (60 seconds of clock is not evidence of it) |
| E2 | Signed difference between a record's `time` and the rollup clock at the instant the record becomes readable, 1,000 samples | absolute value at most 10 seconds at p99, so 60 seconds covers skew plus finality |
| E3 | `inbox_credit_v4` with 8 views against a ledger of 34,492 seats: compute units and loaded bytes | at most 600,000 compute units (a third of the budget is spare), loaded bytes at most 15,000,000, no heap error at the default 32 KiB heap |
| E4a | `sweep_inbox` to a token account owned by an operator key, on devnet | tokens arrive in the sweep owner's account exactly equal to the sum of the amounts bound for credit, for 20 batches with mixed marks |
| E4b | The same sweep with the deposit authority signing a transfer into the rollup's delegation path (a program-signed shuttle) | tokens appear in the rollup custody account in 20 of 20 batches; if it fails, the sweep stays through an operator account and 8.3 says so |
| E5 | Measured fees per sweep batch and per deposit on the real path | batch within 20 percent of 0.20 USDC + 49,000 lamports; `c(10)` at most 0.03 USDC |
| E6 | Two keepers submit the same 500 records plus 100 random replays to route 1 (mode switched 0 and 1 every 10 seconds) | each record credited exactly once; `credited_total` equals the sum of credited deposits; DI1 to DI7 hold after every step |
| E7 | Kill the keeper between an `ack_inbox` and the rollup credit; restart; also kill between `sweep_inbox` and `acknowledge_sweep_v4` | after restart no seq is credited twice, the credit, the sweep and its acknowledgment complete, and 13.2 holds with zero surplus |
| E8 | Ring: 400 deposits (about three laps) with random sweeps and refunds, including the 128-refundable-then-refunded run of 4.7 | no unresolved record is ever overwritten; `InboxFull` occurs exactly when `next_seq - released > 128`; `swept_seq >= released` after every instruction; no record is paid twice; DI1 to DI7 hold at every step |
| E9 | Refund and wait paths: a record marked refundable; a record bound for credit whose depositor has no view, a malformed view, the cap exceeded, the seat table full, or less than `min_seat_deposit`; seq 1 | the refundable one yields `disp` 2, the following record is credited in the same call, and a refund of the exact amount reaches an account of the depositor; each one bound for credit waits with no seat, view or meter changed, is credited once its cause clears, and with the mode at 0 is skipped by `inbox_skip_v4` |
| E10 | Withdrawal against unswept credit with **zero initial custody liquidity**, then a pooled case (two depositors, one withdrawing the other's share): credit 100 USDC through the inbox, withdraw 100 before the sweep | refused with `UnsweptFunds`, state unchanged; succeeds after sweep and acknowledgment; with a 5 USDC donation into custody the acknowledgment may pass early (5.6 rule 3) but a withdrawal above the real custody balance still fails |
| E11 | Restore the whole rollup to a snapshot before several credits, then run route 1 | the lost credits are made again, each once, from the unchanged base marks; no record is credited twice; 13.2 holds after the replay |
| E12 | The claim book at its largest, each as the whole transaction at the compute budget the sending code requests, recording compute units and loaded bytes (local rollup, then hosted devnet): `inbox_claim_v4` inserting a new depositor at 8,191 live entries, adding to the depositor in the last entry at 8,192, and refused `ClaimBookFull` for an absent depositor at 8,192; the same three through `inbox_skip_v4`; `credit_claim_v4` for the owner in the last entry, taking a seat, with the sidecar; `refund_claim_v4` for the owner in the last entry, with the transfer and the meter; a take of the first entry and a take of the last; `add_claim_book_v4`, the first, a middle and the last partial `grow_claim_book_v4`, and the close, with the exchange's and the rent vault's lamport deltas for each | every transaction under its requested budget and at most 300,000 compute units (an acceptance criterion, not a measurement); the lamport deltas match 32 lamports a byte; the result sets `CLAIM_BOOK_MAX_ENTRIES` |

**Squatted addresses (probe).** The platform behaviour the claim book is built around is probed on a local rollup (`tests/probes/squat-paths.test.ts`, `make probe-squat`, recorded to `target/probes/squat-paths.json`): a base transfer to the permission address of an unopened view; a base transfer to the address of an open view, which must leave it unchanged and writable in the rollup; whether the rollup's copy follows a later base change; and a rollup transfer to an unopened address. A transfer that changes an open account would reach every ephemeral account, the ledger and the book included: stop and report it first.

Turning the gate on and off follows the ordered procedure of 14.1 precondition 5. After bit 8 is cleared, crediting stops; records already marked continue to sweep and refund, because `ack_inbox`, `sweep_inbox`, `refund_deposit`, `inbox_skip_v4` and `acknowledge_sweep_v4` are not behind the gate, only behind their own signer and range rules.

## 15. Test vectors

### 15.1 Packing

Sequence number to state position, capacity 128: 1 is byte 0 shift 0; 4 is byte 0 shift 6; 5 is byte 1 shift 0; 128 is byte 31 shift 6; 129 is byte 0 shift 0.

### 15.2 Ring (capacity 128)

| `released` | `next_seq` | Result |
| --- | --- | --- |
| 0 | 128 | accepted (128 - 0 = 128 <= 128), seq 128 |
| 0 | 129 | `InboxFull` (129 > 128) |
| 1 | 129 | accepted, seq 129 replaces seq 1 |
| 1 | 130 | `InboxFull` (129 > 128), although `credit_ack` and `swept_seq` are 128, because seq 2 is refundable and not yet refunded |
| 128 | 130 | accepted after seq 2 is refunded and `released` advances |

A sweep with `credit_ack` 0 and `upto_seq` 128 fails `SweepRange`.

### 15.3 Finality

Record `time` 1,000, `FINAL_SECONDS` 60: rollup clock 1,059 stops the loop; 1,060 credits.

### 15.4 Disposition and sweep

Records 1 to 5, amounts 10, 20, 30, 40, 50 (in units of 1,000,000 atoms), dispositions 1, 2, 1, 1, 2. Packed low pair first, seqs 1 to 4 are `0b01_01_10_01` = `0x59` and seq 5 is `0x02`. `sweep_inbox(upto 5)` pays 10 + 30 + 40 = 80. Vault before 150, after the sweep 70, after refunding seqs 2 and 5 (20 and 50) 0. `released` after the sweep: 1 (seq 2 is refundable, not yet refunded); after both refunds: 5 (seqs 1, 3 and 4 are credited and at or below `swept_seq` 5; seqs 2 and 5 are refunded).

### 15.5 Cap and seat

`cap` 1,000, `booked` 990: a credit of 10 succeeds (booked 1,000); a credit of 11 waits until the cap rises. `min_seat_deposit` 5,000,000: an unseated depositor with 4,999,999 waits (the operator marks such a record refundable, 4.4); with 5,000,000 a seat is taken and credited; a seated depositor with 1 is credited.

### 15.6 The identity, step by step (atoms in millions)

| Step | `deposited` | `credited` rollup | `credited` base | `swept` base | `swept_acked` | `refunded` | vault | custody | booked | identity left | right |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A deposits 10 | 10 | 0 | 0 | 0 | 0 | 0 | 10 | 0 | 0 | 0 + (10 - 10) + 0 = 0 | 0 |
| B deposits 5 (no view) | 15 | 0 | 0 | 0 | 0 | 0 | 15 | 0 | 0 | 0 + (15 - 15) + 0 = 0 | 0 |
| `ack_inbox(2)`: A bound for credit, B refundable | 15 | 0 | 10 | 0 | 0 | 0 | 15 | 0 | 0 | 0 + (15 - 15) + 0 = 0 | 0 |
| rollup credits A, passes B | 15 | 10 | 10 | 0 | 0 | 0 | 15 | 0 | 10 | 0 + (15 - 5) + 0 = 10 | 10 |
| `sweep_inbox(2)` | 15 | 10 | 10 | 10 | 0 | 0 | 5 | 0 | 10 | 0 + (5 - 5) + 10 = 10 | 10 |
| tokens land in custody | 15 | 10 | 10 | 10 | 0 | 0 | 5 | 10 | 10 | 10 + 0 + 10 = 20 | 10 + surplus 10 |
| `acknowledge_sweep_v4(10)` | 15 | 10 | 10 | 10 | 10 | 0 | 5 | 10 | 10 | 10 + 0 + 0 = 10 | 10 |
| refund B | 15 | 10 | 10 | 10 | 10 | 5 | 0 | 10 | 10 | 10 + (0 - 0) + 0 = 10 | 10 |

`L` at each row: 10, 15, 15, 5, 5, 5, 5, 0. A deposit of 10 before its credit gives vault 10, `L` 10, booked 0: the identity holds at 0 = 0, where an identity that counted the whole vault as backing would give 10 against 0.

### 15.7 Cost

First deposit route T: 0.20 + 0.01 + 0.05 = 0.26 USDC. Repeat: 0.20 + 0.01 = 0.21. Route 1: 0.05, first and repeat. Base rent: `(6,368 + 128) * 2,575` = 16,727,200; `(165 + 128) * 2,575` = 754,475; sum 17,481,675. Rollup cursor rent `(88 + 60) * 32` = 4,736.

### 15.8 Added vectors

- **Swapped marks (4.4).** A deposits 10 with a view, B deposits 10 with no view. The operator signs `ack_inbox` with the marks swapped: A refundable, B bound for credit. The cursor passes A (`disp` 2) and A's depositor is refunded 10; B waits at the cursor. A is never also credited: the cursor credits only state 1. B is credited once its depositor opens a view, or, with the mode at 0, skipped into custody by the exchange admin (`disp` 3, 10 of custody surplus, B's depositor unpaid). No sequence of marks, credits on stale reads, sweeps, refunds and skips pays one record twice (`crates/engine/tests/inbox.rs`, `a_swapped_acknowledgment_pays_each_record_once` and the random runs).
- **Coverage check (5.6 rule 3).** custody 100, `booked` 150, `credited_total` 60, `proposed_ack` 50: `100 + (60 - 50) = 110 < 150`, refused. With custody 140: `140 + 10 = 150 >= 150`, accepted. A donation of 10 into custody (custody 110) before the swept tokens land makes the first case pass early (`110 + 10 = 120 < 150` still refused, so the donation must cover the whole gap of 40 to pass); once it does, the acknowledgment is accepted ahead of delivery, which is harmless: withdrawals stay limited by the real balance (`UnsweptFunds`) and the surplus is never spendable.
- **Waiting, not failing (5.4).** Seq 1 of a fresh cursor, bound for credit, with `v` empty: the call succeeds, decides nothing, cursor `next_seq` stays 1. Marked refundable instead: passed, `disp` slot 0 = 2, cursor `next_seq` 2. The same owner twice in one call (records 1 and 2, one view each): the first takes a seat and credits 10, the second sees the seated view and credits 10 more. A full seat table (`SeatTableFull` in preflight): the record waits, the call ends there.
- **Saturating window (5.2).** First lap, `h = 3`, `cursor.next_seq = 1`: `h.saturating_sub(128).max(1) = 1`, no underflow.
- **Skip (5.5).** Records 1 to 128 deposited (10 each), marked bound for credit but record 2 refundable; record 2 refunded, all swept to 128; 3 more deposited, so the window starts at 4. A fresh cursor fails `InboxGap`; `inbox_skip_v4` with the mode at 0 moves it to 4 with `credited_total` 20: the base's `credited_total` 1,270 less the 1,250 of records 4 to 128, that is records 1 and 3, passed into custody. Crediting resumes at 4. A skip of a creditable record is `InboxNotStuck`.
- **Mint (5.2 rule 1).** An inbox whose `mint` differs from the exchange's collateral mint: `InboxWrongAccount`, nothing credited.
- **Ring blocking (3.1).** 128 records, one refundable and unrefunded at seq 1, the rest bound for credit and swept: `released` 0, `next_seq` 129: `129 - 0 > 128`, deposit refused (`InboxFull`) until seq 1 is refunded.
- **Payees (4.5, 4.6).** A sweep to an account of another owner, with a delegate, of another mint or frozen is `InboxWrongAccount`; to the sweep owner's associated account with a close authority set, accepted. A refund to the same four kinds of account is refused; to a non-associated account of the depositor with a close authority set, accepted.
- **Sponsored sweep packet (4).** 447 bytes (8 keys); `init_inbox` with the associated-token-account create, about 491 bytes (10 keys); both under 1,232.
- **The claim book (3.4, `crates/engine/tests/claim_book.rs`).** *Add:* depositor A takes 10: one entry of 10 and `records` 1; A takes 5 more: the same entry holds 15 and `records` 2. *Take a middle entry:* entries A, B, C; taking B moves C into B's row, zeroes the third row and leaves `count` 2. *Take the last:* taking C from A, B, C zeroes its row and moves nothing. *Full:* with `count` at the capacity, a new depositor is refused, no byte changes, and a depositor already held still adds. *Overflow:* an add that would take an entry past `u64::MAX` is refused with no byte changed.

## 16. Open points

Only what needs an owner choice or a measurement.

1. **Does the rollup read a finalized base account (E1)?** Decides whether route 1 can ever be switched on. Recommendation: launch route T only; run E0 to E12 on devnet; switch route 1 on only when E1 and E4b pass and the preconditions of 14.1 hold. The operator relay route is not built.
2. **Can the deposit authority sign the sweep into the rollup (E4b)?** If not, the sweep passes through an operator-held token account and route 1 is not operator-free for custody: the sweep owner can take the tokens of records bound for credit (8.3). Recommendation: accept the operator account (it is the same trust as the relay's shuttle today), with the sweep owner a single key fixed at `init_inbox`.
3. **The flat user fee, 0.05 USDC.** Margin is positive from 5 deposits per sweep; below that we pay. Recommendation: 0.05 USDC, sweep policy 12.4, review after 100 real deposits.
4. **`FINAL_SECONDS`, 60.** Fixed by E2. Recommendation: keep 60 unless skew exceeds 10 seconds.
5. **Ring capacity 128.** 16.7 million lamports of rent against 169 million for 1,024. Recommendation: 128; a fuller ring sends users to route T, which costs 0.26 USDC instead of 0.05.
6. **Unilateral exit for an undecided record.** None, because only the base mark decides between a credit and a refund, and a depositor-triggered refund would need a mark the rollup has not acted on. Recommendation: none; the operator-free path is route T.
7. **The meter's `unswept` field (offset 56).** Redundant with the cursor. Recommendation: the meter part reserves it.
8. **Who checks the marks (14.1 precondition 2).** A wrong mark can no longer pay twice, but it can refund a creditable deposit or hold one at the cursor. Recommendation: a second script on a separate machine that reads the finalized rollup views and cursor and prints a go or no-go that the signing tool requires.
9. **Which deposits can end as custody surplus (5.5).** A skip of a waiting record moves it to its depositor's claim, so it forfeits nothing. Only the cursor's move to the window start, after the rule of 4.5 was broken or a rollup restore, leaves records bound for credit held by no seat, and their depositors are made whole outside the program.
10. **Where the cursor starts (5.7).** Closed: no sweep or refund stops the move. The cursor starts at record 1, or at the window when every record that left the ring was refunded; a record bound for credit that left the ring before the switch is passed by a skip (5.5) and its depositor made whole outside the program, as in point 9.
11. **One depositor may hold the whole custody cap.** A record waits on the cap until the cap rises, whoever's deposits filled it. Owner choice: a per-depositor share of the cap.
12. **The claim book's maximum.** 8,192 entries, set by E12 (compute, loaded bytes, the hosted rollup's accepted account size). The book works at any capacity and the mark budget (4.4) adapts to it, so a lower figure costs only route 1 room, not safety.
13. **The mark budget is procedural.** The base chain cannot read the rollup, so no program rule keeps the book from filling. A call that pays a whole entry to its owner's checked token account without the owner's signature would free room without the owner, at the price of letting the admin make the owner's choice between credit and refund, and of a writable owner account in the rollup, which is untested. Recommendation: not built; the lever if a full book is ever seen.
14. **A later network that must keep an earlier claim whose owner will not act.** A call that moves it into the book (no meter or cursor write) would let the upgrade go on. Recommendation: not built while no such network exists (5.8).
15. **The platform behaviour.** An ephemeral account cannot be created at an address that holds base-chain lamports (5.8). Observed on a local rollup only. Whether a hosted rollup does the same, what a transfer does to an account that already exists and whether a permission account can be blocked the same way are probed (section 14).
