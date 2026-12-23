# NWX4 part 3: deposits and withdrawals

This part is the contract for how USDC gets from a wallet on the base chain into a seat in the rollup, and back out. It ships two things: the deposit and withdrawal path that exists today with its fee and rent constants corrected (the launch path), and a second, gated-off route through a program-owned vault on the base chain and a numbered inbox the rollup credits from. The inbox route has one sequence ledger (the cursor), so no deposit is credited twice; a lost-state case fails closed (5.5).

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
| Seeds | `["inbox"]`, `["deposit-authority"]`, `["inbox-cursor"]` | (proposed) |
| Tags | `nwinbox_`, `nwcursor` | (proposed) |
| Cursor modes | 0 closed, 1 rollup reads the inbox, 2 reserved (refused with `InboxModeInvalid`; the operator-relay route is not built) | (proposed) |
| Disposition values | base state: 0 pending, 1 credited, 2 refundable (parked), 3 refunded; rollup `disp`: 0 none, 1 credited, 2 parked, 3 reserved (never written) | (proposed) |
| Error names | section 11 | (proposed numbers 240 to 250; 219 and 221 keep their numbers) |
| Instruction names | `deposit_v4`; base chain: `init_inbox`, `configure_inbox`, `base_deposit`, `ack_inbox`, `sweep_inbox`, `refund_deposit`; rollup: `inbox_credit_v4`, `acknowledge_sweep_v4`, `set_inbox_mode_v4` | (proposed) |
| Requirement on withdrawals | a withdrawal pays at most the custody token balance (`UnsweptFunds`) | 6.3 |

## 2. Scope: what is built, what is cut

Built and live at launch: `deposit_v4` and the withdrawal custody leg (section 6). These are today's instructions with the layout's checks added (root4 gate, meter, cap, sidecar, collateral token only).

Built, shipped in the binary, gated off: the vault, the inbox, the cursor and the nine instructions of sections 4 and 5 (route 1 only).

Cut, with the room left so it can be added without another layout change:

- **Route 2, the operator relay (`inbox_relay_v4`, cursor mode 2).** It trusted the admin key for the contents of a credit, needed its own attestation of base finality, and its cap argument did not hold. It is not built at launch. Room: cursor mode value 2 stays reserved and `set_inbox_mode_v4` refuses it. A later relay needs a stated way for the rollup to learn base finality and a record that proves the deposit, which is a new design, not a switch.
- **Deposit for another wallet through the inbox.** The inbox beneficiary is the signer. (Route T keeps "anyone may deposit for anyone", RULES.md section 11.) Room: none needed; a later record kind would be a new account.
- **Late credit of a parked record.** A record that cannot be credited at its turn is refund-only. Room: the state value 2 (refundable) may move to 1 (credited) through a future base instruction that checks the record has not been refunded; the states and the ring rule already allow it.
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
| 24 | 8 | u64 | `swept_seq`: every record at or below this is either swept (credited) or refunded; always `>= released` (4.7) |
| 32 | 8 | u64 | `credit_ack`: records at or below this have a disposition (credited or refundable) |
| 40 | 8 | u64 | `released`: every record at or below this is resolved (credited and swept, or refunded); the ring may reuse its slot |
| 48 | 8 | u64 | `deposited_total`: sum of every record's amount |
| 56 | 8 | u64 | `credited_total`: sum of the amounts of records whose disposition is credited |
| 64 | 8 | u64 | `refunded_total`: sum of the amounts refunded |
| 72 | 8 | u64 | `swept_total`: sum of the amounts swept out of the vault |
| 80 | 8 | u64 | `min_deposit`: smallest `base_deposit` amount in atoms |
| 88 | 4 | u32 | `capacity`: 128 |
| 92 | 4 | u32 | `flags`: bit 0 `open`; bits 1 to 31 reserved, 0 |
| 96 | 32 | pubkey | `admin`: signer of `configure_inbox`, `ack_inbox`, `sweep_inbox`; set at `init_inbox` |
| 128 | 32 | pubkey | `sweep_to`: the only token account `sweep_inbox` pays; set once at `init_inbox`, never changed (4.1, 4.2) |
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

State values (two bits): 0 pending (no disposition yet), 1 credited, 2 refundable, 3 refunded. A state moves only forward: 0 to 1, 0 to 2, 2 to 3. Appending a record sets its slot's state to 0.

**Base-chain footprint (derived).** Base rent is `(length + 128) * 2,575` lamports (measured: `getMinimumBalanceForRentExemption(165)` returned 754,475 = 293 * 2,575, 2026-12-21, mainnet RPC).

| Account | Bytes | Lamports | At 57 USD per SOL |
| --- | --- | --- | --- |
| Inbox | 6,368 | `(6,368 + 128) * 2,575` = 16,727,200 | 0.95 USD |
| Vault token account (3.3) | 165 | 754,475 | 0.04 USD |
| Total, paid once, never closed | 6,533 | 17,481,675 | 1.00 USD |

For comparison, a 1,024-record ring of 64-byte records (65,600 bytes) costs `(65,600 + 128) * 2,575` = 169,249,600 lamports (derived), ten times as much. The ring is small because it holds only records not yet resolved. **Head-of-line blocking is a stated property, not a rare case:** a record is released only in order, so one record that is decided but unresolved (a parked record whose refund nobody has paid, or a refund that cannot be paid) blocks the append of seq 129 and everything after it until it is resolved. At 1,000 deposits a day the 128 slots last `128 / 1,000 * 24 * 60` = 184.32 minutes with no release at all. A refund that can never be paid (the depositor's associated token account is frozen, or its owner cannot receive) blocks the whole ring until the admin takes the inbox out of service; deposits then use route T (the inbox's own `flags.open` clear refuses new records, so nothing new is trapped). Keepers therefore watch the **oldest unresolved record**, not the average (12.4), and the sweep policy fires on ring occupancy.

### 3.2 InboxCursor (rollup, program-written, public read)

Seed `["inbox-cursor"]`, tag `nwcursor`. Length 88 (derived: 16 + 24 + 8 + 8 + 32). Created by `init_root4_v4`. This is the one deduplication ledger for the inbox route: nothing else decides whether a sequence number has been used. Route T needs none, because its tokens and credit move in one instruction.

| Offset | Size | Type | Field |
| --- | --- | --- | --- |
| 0 | 16 | Header | as 3.0 |
| 16 | 8 | u64 | `next_seq`: the next sequence number to decide; every seq below it has a disposition here. Starts at 1 |
| 24 | 8 | u64 | `credited_total`: sum of amounts credited to seats through the inbox since activation |
| 32 | 8 | u64 | `swept_acked_total`: the part of `credited_total` whose tokens have reached rollup custody (acknowledged) |
| 40 | 8 | u64 | `ack_seen`: the highest `credit_ack` of the inbox this cursor has seen; never decreases |
| 48 | 1 | u8 | `mode`: 0 closed, 1 rollup reads the inbox; 2 reserved and refused |
| 49 | 7 | | reserved, 0 |
| 56 | 32 | `[u8; 32]` | `disp`: two bits per slot, same index and shift rule as the inbox `states`; values 0 none, 1 credited, 2 parked; 3 reserved, never written. Holds only the latest lap: slot `i` describes the newest sequence number the cursor decided for that slot |

`unswept` (derived, not stored) is `credited_total - swept_acked_total`. Rollup rent is `(88 + 60) * 32` = 4,736 lamports (derived, the rate of 3.3).

A slot of `disp` is written once per sequence number, when the cursor decides that number, and is read only by the operator that builds an `ack_inbox`. Reuse is safe: slot `i` is rewritten for `q + 128` only when the inbox ring held `q + 128`, which needed `released >= q` and so `credit_ack >= q` (5.1 rule 2), and the operator has by then acknowledged `q`. The credit loop enforces the same bound itself with `ack_seen` (5.2 rule 4). `ack_seen` is written only when it would increase, and route T never touches the cursor.

### 3.3 Deposit vault (base chain)

An SPL token account of the collateral mint at the associated token address of the authority `["deposit-authority"]` (a program address, never holding data, signs transfers out of the vault). The program checks, separately and exactly: the vault address equals the associated token address of the authority for `inbox.mint`; the token program is the SPL Token program; the mint equals `inbox.mint`; the owner field of the token account equals the authority. It is created by an ordinary create-associated-token-account instruction in the transaction that runs `init_inbox`; `init_inbox` only checks it.

## 4. Base-chain instructions

The Exchange is delegated, so the base chain cannot read its admin or layout. Base instructions therefore authenticate through the inbox (`admin`, `flags`) and need no Exchange account. They run under the same program id as every other instruction.

All base instructions are small: at most 8 keys (`init_inbox`: 8 accounts, one of them the program itself), one signature (two when a sponsor pays), well under the base packet limit of 1,232 bytes. Derived sizes: `sweep_inbox` with a sponsor, 8 keys (sponsor, admin, inbox, vault, deposit authority, destination, token program, program), 6 account indexes, 8 data bytes (discriminator) plus 8 (`upto_seq`) = 16: `1 + 2 * 64 + 3 + 1 + 8 * 32 + 32 + 1 + 1 + 1 + 6 + 1 + 16` = 447 bytes; `init_inbox` combined with the create-associated-token-account instruction for the vault, 10 keys, about 491 bytes. Both are under 1,232.

### 4.1 `init_inbox`

Signer: the program's upgrade authority (the same proof `initialize_exchange` uses, code `programs/noirwire-orderbook/src/instructions/exchange.rs:31-39`). Accounts: authority (s, w, pays rent), program, program data, inbox (w, created here), mint, deposit authority, vault, system (8 keys, the program among them). Arguments: `sweep_to` pubkey, `min_deposit` u64. Writes the header with `admin` = the signer, `mint`, `capacity` 128, `flags` 0 (closed), `next_seq` 1, all other counters 0. Refuses if the inbox exists (`AccountExists`) or the vault is wrong (`InboxWrongAccount`). `sweep_to` must be an **initialized token account of `inbox.mint` and different from the vault**, else `InboxWrongAccount`; it is passed as a read-only account and is fixed for the life of the inbox (there is no instruction that changes it; replacing it means a new deployment, which a held sweep key cannot do). W = 2 (authority, inbox); keys 9 with `sweep_to`.

### 4.2 `configure_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w). Arguments: `open` u8 (0 or 1), `min_deposit` u64. Sets `flags` bit 0 and `min_deposit` (at least 1). Changing these never touches a record or a counter. `sweep_to` is not an argument: a stolen or mistaken admin key must not be able to redirect the vault (the sweep key can only move tokens to the address fixed at `init_inbox`). `flags.open` governs **new deposits only**: clearing it never blocks `ack_inbox`, `sweep_inbox` or `refund_deposit`. W = 2.

### 4.3 `base_deposit`

Signer: the depositor. Accounts, in order: depositor (s, w), inbox (w), vault (w), depositor token account `from` (w), token program. Argument: `amount` u64. A sponsor that pays the fee is one more signer and writable account. W = 4 (5 with a sponsor), keys 6 (7).

Rules, in this order:

1. `inbox.flags` bit 0 is set, else `InboxClosed`.
2. `amount >= inbox.min_deposit`, else `DepositTooSmall`.
3. `next_seq - released <= capacity`, else `InboxFull` (5.1 rule 2).
4. `from` is the associated token account of the depositor for `inbox.mint`, initialized, with at least `amount`; `vault` and the token program are as 3.3; else `InboxWrongAccount`.
5. Move `amount` from `from` to `vault` (the depositor signs the transfer). The tokens move first, then the record is written, as `deposit_tokens` orders its work (code `programs/noirwire-orderbook/src/instructions/trader.rs:505-535`).
6. Write record `next_seq`: `depositor`, `amount`, `time` = the base clock's unix time; set its state to 0; `deposited_total += amount` (checked); `next_seq += 1` (checked).

The depositor must have a view in the rollup before depositing (6.1). The program cannot check that on the base chain; a deposit without one is refunded (5.4). A deposit whose record then waits for a refund keeps its ring slot until the refund (3.1, head-of-line blocking).

### 4.4 `ack_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w). Arguments: `to_seq` u64, `dispositions` bytes (two bits per record, packed low bits first, for the records `credit_ack + 1 ..= to_seq`). W = 2.

1. `credit_ack < to_seq <= next_seq - 1`, else `AckRange`. The span `to_seq - credit_ack` is at most 128 because the ring holds at most 128 unreleased records.
2. `dispositions` has exactly `ceil(span / 4)` bytes, each used pair is 1 or 2, unused high pairs are 0, else `DispositionInvalid`.
3. For each record in order: its state must be 0, else `DispositionInvalid`; set the state to the given value; if 1, `credited_total += amount`.
4. `credit_ack = to_seq`.

A repeat of an earlier range fails rule 1 and changes nothing. The operator builds `dispositions` from the cursor's `disp` bits for those sequence numbers; the value 3 is never written, so it never appears in a range.

**Trust, stated plainly (a guarantee the contract does not have).** The base chain cannot read the rollup, so it cannot verify a disposition: `ack_inbox` is an **admin statement**. The program checks range, shape and state, not truth. Two wrong acknowledgments pass every check and every invariant DI1 to DI8: swap the dispositions of record A (credited 10 to seat A) and record B (parked, 10 with no view): the base then marks A refundable and B credited; sweep pays the vault tokens of B to custody, and A's depositor collects a refund of 10 while A's seat also holds 10. The vault was funded by A and B, so the vault loses nothing, but custody now backs A's seat with B's tokens and B's depositor, refunded nothing, has lost 10. The only control is procedural, and it is a **precondition for every acknowledgment** (14.1): before signing each `ack_inbox`, a second party compares the packed dispositions, sequence by sequence, to the **finalized** cursor `disp` bits and to the credit logs, and the signing tool refuses to sign a range it did not compare. A key that signs without the comparison defeats the safeguard; no program rule substitutes for it.

### 4.5 `sweep_inbox`

Signer `inbox.admin`. Accounts: admin (s, w), inbox (w), vault (w), deposit authority, destination (w), token program. Argument: `upto_seq` u64. W = 4.

1. `swept_seq < upto_seq <= credit_ack`, else `SweepRange`. A sweep proves no credit: it can only cover records that already have a disposition. Because `swept_seq >= released` always holds (4.7), every record read here is still in its slot (`released < seq <= upto_seq < next_seq`), and the scan covers at most 128 records.
2. `destination == inbox.sweep_to`, vault and program as 3.3, else `InboxWrongAccount`.
3. `amount` = sum of `amount` over records `swept_seq + 1 ..= upto_seq` whose state is 1. Records in state 2 or 3 add nothing and their tokens stay in the vault until refunded. (Without the invariant of 4.7 a refund-driven release could leave `swept_seq` below `released`, and this scan would read a slot already reused by a newer record and pay it a second time.)
4. If `amount > 0`, transfer `amount` from `vault` to `destination` signed by the deposit authority.
5. `swept_seq = upto_seq`; `swept_total += amount`; advance `released` (4.7).

### 4.6 `refund_deposit`

Signer: anyone (the fee payer). Accounts: payer (s, w), inbox (w), vault (w), deposit authority, depositor token account (w), token program. Argument: `seq` u64. W = 4.

1. `max(1, next_seq - 128) <= seq <= next_seq - 1` and the record's state is 2, else `RefundNotDue`.
2. The depositor token account is the associated token account of `record.depositor` for `inbox.mint`, initialized; the vault and program as 3.3; else `InboxWrongAccount`. If that account was closed, the caller creates it first in the same transaction with an idempotent create-associated-token-account instruction; the program does nothing special.
3. Transfer `record.amount` from the vault to it, signed by the deposit authority; state to 3; `refunded_total += amount`; advance `released` (4.7).

The refund is authenticated by the record itself: the depositor key and amount were written by a transaction the depositor signed, the payee is derived from that key, and the state value 2 can only be set by `ack_inbox`. Nobody can redirect it, and it can be paid once.

### 4.7 Advancing `released`

After a sweep or a refund: while `released < credit_ack` and record `released + 1` is resolved, `released += 1`. A record is resolved when its state is 3, or its state is 1 and its seq is at most `swept_seq`. At most 128 steps (derived). Then, in the same instruction, `swept_seq = max(swept_seq, released)`: everything at or below `released` is resolved, so it is either swept or refunded, and a later sweep must start above it. This keeps `swept_seq >= released` as an invariant of the base chain (DI4).

Vector (the old text pays twice): ring capacity 128; seqs 1 to 128 are deposited (10 each), the cursor parks all of them, `ack_inbox(128)` marks all refundable, and `swept_seq` stays 0. All of 1 to 128 are refunded: `released` goes to 128 and, with the rule above, `swept_seq` to 128. Seq 129 is deposited for 10 and takes slot 0 (it replaced seq 1), then is credited and acknowledged (`credit_ack` 129). `sweep_inbox(upto 129)` now scans only seq 129 and pays 10, once. Without the rule `swept_seq` was 0 and the scan read seqs 1 to 129, found slot 0 in state 1 for seq 129 at the position of seq 1, and paid its 10 again at the position of seq 129: 20.

## 5. Rollup instructions

Common: `inbox_credit_v4` needs gate bit 8 set (else `FeatureGateClosed`, 194 as built) and `cursor.mode` equal to 1 (else `InboxModeInvalid`). `acknowledge_sweep_v4` and `set_inbox_mode_v4` are admin calls behind no gate (class `Exit`), so a switched-off route can always be wound down. The unsuffixed `deposit` is replaced by `deposit_v4` (section 6).

### 5.1 The ring rule (base side, restated for readers of the cursor)

1. A new record takes slot `(next_seq - 1) mod 128`; that slot last held `next_seq - 128`.
2. It may be reused only when that record is resolved (4.7), that is, `next_seq - 128 <= released`. Equivalent form: the ring accepts a deposit iff `next_seq - released <= capacity`.
3. `released` rises only through `sweep_inbox` and `refund_deposit`, only over a contiguous run of resolved records, and never past `credit_ack`.
4. So a record is overwritten only after it was decided, and, if credited, swept, and, if refundable, refunded. A record that is decided but unresolved (a parked record awaiting its refund) blocks reuse of its slot and nothing else: crediting continues past it because the cursor, not the ring, decides crediting.

### 5.2 `inbox_credit_v4` (route 1: the rollup reads the inbox)

Signer: anyone. Mode 1. Accounts, in order: payer (s, w), exchange (r), root4 (r), meter (w), cursor (w), inbox (r, a base-chain account), ledger (w), sidecar (w), then `n` views (w), `1 <= n <= 8`, one per record to try. W = 5 + n, at most 13 (derived); keys at most 17 with the program. No arguments: `n` is the count of views.

1. Checks: gate and mode; the inbox account address is the program's `["inbox"]` address and its owner is the program, with tag, length 6,368, schema 1, ready 1, **and `inbox.mint` equals the exchange's collateral mint** (else `InboxWrongAccount`: a different mint would credit atoms of another token); ledger, sidecar, root4, meter, cursor as their loaders require. The base read must be at **finalized** commitment (14.1 precondition 3); if the rollup cannot read the account at that commitment the call fails closed (`InboxWrongAccount`) and credits nothing. The 60-second `FINAL_SECONDS` below is a freshness margin for clock skew and is **not** evidence that the base transaction is rooted.
2. `if inbox.credit_ack > cursor.ack_seen { cursor.ack_seen = inbox.credit_ack }` (written only when it increases).
3. Window: let `h = inbox.next_seq`. **If `cursor.next_seq <= inbox.credit_ack` the cursor is behind a disposition the base chain already holds, which only happens if rollup state was restored to an older point: the call fails closed with `InboxGap` and credits nothing** (there is no skip path: skipping would hide a possibly lost credit; see 5.5). The lower ring bound is saturating: if `cursor.next_seq < max(1, h - 128)` (computed as `h.saturating_sub(128).max(1)`) the call also fails `InboxGap`. If `cursor.next_seq >= h` there is nothing to do and the call succeeds without writing (a stale read is harmless, 8.2).
4. For view `v` in order, with `s = cursor.next_seq`, stop (success, keep what was done) at the first of: `s >= h`; the record is not final (`now < record.time + FINAL_SECONDS`, `now` the rollup clock); `s > cursor.ack_seen + 128` computed in u128 (never expected; it protects `disp`). On the first lap (`s <= 128`) the term `s - 128` is never formed, so nothing underflows.
5. (Removed. The base chain deciding a number the cursor has not reached is the condition of rule 3, a hard failure.)
6. A view whose address differs from the program address `["view", record.depositor]` fails `InboxViewMismatch` (the whole transaction fails; the caller cannot make a good deposit look uncreditable by passing a wrong account). A view at the right address that is **malformed, or whose owner field differs from the depositor**, is not a failure: the record is parked (5.4 rule 1).
7. Decide the record with `credit_or_park` (5.4). Write `disp`, advance `cursor.next_seq` by 1.

Work bound: at most 8 records; each is one view check and one credit; no ledger scan. Loaded bytes (derived): ledger 10,485,616, sidecar 4,415,072, exchange 596, root4 256, meter 88, cursor 88, inbox 6,368, eight views 38,848 = 14,946,932 (14.25 MiB), under the 64 MiB limit. Compute is not measured (E3).

### 5.3 Route 2 is not built

The operator relay (`inbox_relay_v4`, mode 2) is cut (section 2). Its section number is kept so references stay stable.

### 5.4 `credit_or_park` (one function)

For a final record `(depositor, amount)` and its view account `v`, in this order. Nothing is written until the outcome is decided: a parked record changes no seat, no view, no meter, no total. Every test that could make the later take or credit fail is run **first, without mutation**, so a failure there parks the record instead of failing the call (a failing call would stop the whole cursor behind one record, which is the stall this function exists to prevent).

1. `v` is empty (owned by the system program, no data), or holds a schema-0 view, or is malformed, or its owner is not `depositor`: parked.
2. `meter.booked + amount > meter.cap` or `meter.booked + amount > BALANCE_CAP` (code `crates/engine/src/state.rs:76`), the sums formed in u128 so no input can overflow: parked. A cap refusal is a terminal refund, not a stall.
3. The view is seated (`is_seated`): credit the seat. Otherwise: `amount >= Exchange.min_seat_deposit` **and** a preflight (no mutation) shows that `credit_view`'s take would succeed (a free seat exists, so `SeatTableFull` cannot fire; a take needs no page and reserves nothing, file 01 3.5): take a seat and credit it; else parked.
4. On credit: seat collateral `+= amount` (through `credit_view`); `meter.booked += amount`, `meter.inflow_total += amount`, `meter.high_water = max(high_water, booked)`; `cursor.credited_total += amount`; `disp = 1`.
5. On park: `disp = 2`, and the reason (no view, cap, no seat, seat too small) is logged, not stored.

The seat checks that today's `deposit_tokens` makes before it credits (code `trader.rs:541-570`) are the same ones, run in preflight form: `deposit_v4` keeps the failing form (it can fail the caller's own call), the inbox uses the parking form.

**What still fails the whole call** (the caller supplied something wrong, not the depositor): a wrong view address (5.2 rule 6), a wrong mint (rule 1), the gate or mode, an unreadable inbox. Vectors in 15.8: seq 1 with an empty `v`, the same owner appearing twice in one call, and a full home page.

### 5.5 A cursor behind the base chain

There is no skip. If `cursor.next_seq <= inbox.credit_ack` the cursor is behind an acknowledgment the base chain already holds. This can only mean the rollup state went backwards (a restore) or the base chain is wrong; in both cases the credits between the two points may or may not have survived, and the program cannot tell. It fails closed with `InboxGap` and writes nothing. No program path credits a number the base chain already decided, so nothing can be credited twice. Recovery is an operator procedure outside the program (14.1 precondition 1): the route stays off, the restore is replayed forward to the missing credits, and the reconciliation of 13.3 is the check that custody and `booked` agree before the route is switched on again.

### 5.6 `acknowledge_sweep_v4`

Signer `exchange.admin` (a separate key from `inbox.admin`, which is the base-chain admin set at `init_inbox`; the two are different accounts' authorities and may be different keys). Accounts: admin (s, w), exchange (r), root4 (r), meter (r), cursor (w), custody (r), inbox (r, always passed in mode 1; keys 8, 7 in mode 0). Argument: `swept_total` u64. W = 2. No gate bit (see the common rules of 5.1).

1. `swept_total >= cursor.swept_acked_total` (equal is a successful no-op), `swept_total <= cursor.credited_total`, and `swept_total <= inbox.swept_total` as read at finalized commitment (the base chain must already show the sweep), else `SweepMismatch`.
2. Mode 1: `swept_total == inbox.swept_total` as read, else `SweepMismatch`. Mode 0: no inbox account is passed and the value is the operator's statement; rule 3 still guards it.
3. **This is a coverage check, not a delivery receipt.** Custody must cover the liabilities after the acknowledgment: `custody.amount + (cursor.credited_total - proposed_ack) >= meter.booked`, written in widened (u128) arithmetic, where `proposed_ack = swept_total`. It says custody plus the still-unswept credit is at least `booked`. It does not prove that the swept tokens arrived: if custody already held a surplus (a plain donation into custody, or an earlier unacknowledged sweep), the check can pass before the swept tokens land. That is accepted and harmless to depositors: the cursor's `unswept` then falls, a withdrawal is still limited by `UnsweptFunds` (6.3) to the real custody balance, and a transient surplus is **never spendable**: nothing in this part treats surplus as credit (13.2). The check stops the cursor releasing `unswept` when custody is short; it does not claim to verify the transfer.
4. `cursor.swept_acked_total = swept_total`.

Idempotent: a repeat writes nothing new.

### 5.7 `set_inbox_mode_v4`

Signer `exchange.admin`. Accounts: admin (s, w), exchange (r), root4 (r), cursor (w). Argument: `mode` u8, 0 or 1; any other value, including 2, is `InboxModeInvalid`. W = 2; keys 5; no gate bit (it must be callable to turn the feature off). The cursor is the only deduplication ledger, so switching the mode off and on cannot repeat or lose a sequence number. This instruction is not behind gate bit 8, so the admin can always set mode 0.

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

As built (`instructions/v4_seats.rs`), before the meter, the sidecar and the inbox exist: `deposit_v4` lists depositor (s), exchange, root4, ledger (w), view (w, the beneficiary's), custody authority, custody (w), from (w), token program, and takes the live `deposit` arguments (`asset u8`, `amount u64`), so a spot token deposits as live. It runs the live deposit (`deposit_core`, `instructions/trader.rs`): rules 2, 3, 4 and 6 in that order, with a zero amount refused at the credit (`ZeroAmount`); rules 5 and 7 wait for the meter. It is an `Admission` row of file 06 3.2: a clear `core4` refuses it with `FeatureGateClosed`, and a paused exchange with `ExchangePaused`.

Tokens that reach custody any other way are `custody surplus`: reported by the reconciliation, never credited (7.1).

### 6.3 How USDC gets out

`withdraw_v4` and `withdraw_by_key_v4` (margin walk, destination rule, `debit_check`: the withdrawal part) pay from custody into the owner's token account inside the rollup, in the same instruction that debits the seat. This part owns the custody leg, and adds one rule:

- **`UnsweptFunds`.** A withdrawal pays at most the custody token balance: `amount <= custody.amount`, else `UnsweptFunds` and nothing changes. With the inbox route on, a seat can hold credit whose tokens are still in the base vault; custody holds `booked - unswept` plus surplus (13.2), so only a run on credited-but-unswept funds can reach this. It is a refusal, not a loss: the sweep (4.5) and its acknowledgment (5.6) make the funds withdrawable, and the operator sweeps early when this error is seen (12.4).

The meter writes are `booked -= amount`, `outflow_total += amount`, made **after the token transfer out**, in the order of the withdrawal part (debit walk and `debit_check`, the custody check above, the seat debit, the token transfer, then the meter), so a transfer that fails leaves the meter untouched and one instruction rolls back as a whole.

The tokens then move from the owner's rollup token account to the owner's wallet on the base chain through the rollup operator's relay (one shuttle, one delegation session, the relay's fee). That leg is the token program's, authorized by the owner's own key; this program holds no state about it.

### 6.4 What "final" means

**A base-chain deposit, before the rollup credits it (route 1).** A deposit is final for this program when its base transaction is rooted. The program cannot see commitment, so finality rests on a **precondition the operator must hold, not on the 60 seconds**: the rollup must read the inbox account at **finalized** commitment (E1's pass criterion includes it), and the instruction fails closed when it cannot know that. On top of that the program requires two things it can see: the inbox record exists in the state the rollup read, and the rollup clock is at least `FINAL_SECONDS` (60) past the record's `time`. The 60 seconds is a margin for clock skew between the base clock stamped in the record and the rollup clock (a slot is about 0.4 seconds, a transaction is rooted 32 confirmed slots after its slot, about 12.8 seconds, and E2 measures the skew, which must be under 10 seconds); it is **not** a proof of rootedness. A record that is not yet final stops the credit loop without error; the next call continues.

**A rollup withdrawal, before the base chain pays it.** A withdrawal is final for this program when `withdraw_v4` returns: the debit, the meter write and the token payout to the owner's rollup token account are one atomic instruction. Nothing in the program waits for a base-chain event after a withdrawal, and no state of ours records a base payout, so there is nothing to replay and nothing that can be paid twice by us. Whether the owner's tokens have reached the base chain is the relay's and the token program's business, finalized when the relay's base transaction is.

**A rollup credit, before the base chain is told (acknowledgment).** A credit is final in the rollup the moment `inbox_credit_v4` returns, and the liability to the depositor ends at that credit (13.1). The base chain learns of it only through `ack_inbox` (admin), and only then can the vault's tokens for it be swept. Until then the base state still shows the record pending, but the rollup's `credited_total` already counts it as backing, not liability. **No external effect before a committed state:** a restore must never go to a state before a credit whose acknowledgment, sweep or payout has been signed (14.1 precondition 1).

### 6.5 Replay, both directions

| Direction | Attempt | Why it fails |
| --- | --- | --- |
| base to rollup | credit a seq twice | the cursor decides `next_seq` once; a record below `next_seq` is not credited (5.2) |
| base to rollup | credit a seq the base chain already decided (a restored cursor) | `cursor.next_seq <= credit_ack` fails closed with `InboxGap`, nothing credited (5.2 rule 3, 5.5) |
| base to rollup | replay a base deposit transaction | a signed base transaction cannot be re-sent past its blockhash; and a re-sent copy would be a new deposit with a new seq, paid for by the depositor's tokens again |
| base to rollup | a record overwritten by a later lap | the ring reuses a slot only after the record is resolved (5.1) |
| rollup to base | repeat an acknowledgment range | `to_seq <= credit_ack` fails `AckRange` and writes nothing (4.4) |
| rollup to base | give one seq two dispositions | a state moves forward once; `DispositionInvalid` on any state not 0 |
| rollup to base | sweep a range twice | `upto_seq <= swept_seq` fails `SweepRange`; the amount is computed from stored records, not supplied |
| rollup to base | refund twice, or refund a credited record | state must be 2; it becomes 3; credited records are state 1 |
| rollup to base | acknowledge the sweep twice | `swept_total` is an absolute, monotone value; equal is a no-op (5.6) |
| route T | deposit twice | one instruction moves tokens and credits; there is no pending record |
| withdraw | pay twice | one instruction debits and pays; the debit fails the second time |

## 7. Dispositions, in one place

Every inbox sequence number ends in exactly one of these. Base state is the inbox `states` value; rollup `disp` is the cursor's.

| Outcome | Rollup `disp` | Base state | Tokens | Who moves them |
| --- | --- | --- | --- | --- |
| credited | 1 | 0 then 1 (`ack_inbox`) | vault, then sweep destination, then custody | admin sweeps (4.5); the relay or a plain transfer brings them to custody; `acknowledge_sweep_v4` |
| parked (no view, cap, no seat, seat too small) | 2 | 0 then 2 (`ack_inbox`) | stay in the vault until refunded | anyone calls `refund_deposit`; the payee is the depositor |
| refunded | 2 (unchanged) | 3 | back to the depositor | `refund_deposit` |

(`disp` 3 is reserved and never written: a number the base chain already decided makes the credit call fail with `InboxGap`, 5.5.) A parked record does not stall the cursor: it passes at once. It does not get overwritten: its ring slot is released only after the refund, and until then it blocks the append of later records (3.1). It does not need a ledger scan to be found: the record carries the depositor, and `refund_deposit` derives the payee from it.

## 8. Rules, freshness and trust

### 8.1 Rules a test can check

1. **One cursor.** `cursor.next_seq` only increases, by exactly 1 per decided record, and every number below it has `disp` 1, 2 or 3.
2. **Credit needs a final, undecided record.** A record is credited only if `now >= time + FINAL_SECONDS`, the inbox is read at finalized commitment, and `cursor.next_seq > inbox.credit_ack` (the base chain has not decided it).
3. **Park, never stall.** A record that cannot be credited is parked in the same call, the cursor advances, and no seat, view, meter or total changes.
4. **Ring.** An append needs `next_seq - released <= 128`; `released` is the contiguous resolved prefix and never exceeds `credit_ack`.
5. **Acknowledgment.** An `ack_inbox` range starts at `credit_ack + 1`, ends at or below `next_seq - 1`, and every state in it was 0.
6. **Sweep.** A sweep covers only records at or below `credit_ack`, pays the sum of the credited ones, and cannot be repeated for a range.
7. **Refund.** A refund pays the recorded amount to the recorded depositor's associated token account, once, from state 2 only.
8. **Cap.** An inbox credit that would pass `meter.cap` or `BALANCE_CAP` is parked; `deposit_v4` is refused with 150.
9. **Mode and gates.** Mode 0, gate bit 8 clear: `inbox_credit_v4` refuses and writes nothing; `flags.open` clear: `base_deposit` returns `InboxClosed` (and only that instruction).
10. **Withdraw floor.** A withdrawal above `custody.amount` is refused with `UnsweptFunds` and writes nothing.

### 8.2 Why freshness is not a safety property

A stale read of the inbox shows an older `next_seq`, an older `credit_ack` and fewer records. Crediting from it credits records that were final and undecided when the snapshot was taken, in order; a newer read would credit the same ones. A stale `credit_ack` only makes the `disp` window check stricter. A record cannot be replaced under a stale reader because a slot is reused only after the record is resolved, which needs a disposition that the rollup itself wrote. So the only cost of staleness is latency, and E1 measures it. This argument holds only for reads of **finalized** state (14.1 precondition 3): a read of a state that is later rolled back on the base chain could show a record that never became final.

### 8.3 What each route trusts

| | Route T (launch) | Route 1 (rollup reads) |
| --- | --- | --- |
| A credit with no deposit | impossible | impossible: the record is program-written, depositor-signed, and the base read is finalized |
| Operator holds user tokens | in the relay's shuttle, minutes | in the program vault until swept; then the sweep destination |
| Rollup to base disposition | none needed | admin-signed `ack_inbox`, **unverifiable by the program** (4.4); a second-party comparison is the control |
| Tokens leave the vault | not applicable | only to `sweep_to`, fixed at `init_inbox`, never changeable |
| Recovery without the operator | the deposit key's own return route | none for a pending record |

The admin key controls `sweep_inbox` and `ack_inbox`, so route 1's rollup-side proof protects against a wrong credit, not against a malicious operator who signs a wrong acknowledgment (4.4). `inbox.admin` (base chain, also the key that can reconfigure the inbox) and `exchange.admin` (rollup: acknowledgment of sweeps, mode) are different authorities and may be held by different keys; neither is the program upgrade authority that `init_inbox` checks once. Route 1 becomes operator-free for custody only if the sweep can be signed by the deposit authority straight into the rollup (E4b); if not, the sweep goes through an operator-held token account (`sweep_to`) and the trust is the operator's for the minutes the tokens are there, as route T is for the relay's shuttle.

## 9. Invariants

These hold after every instruction of this part, on a cut where the base state is after the base transaction and the rollup state is after the rollup instruction being tested.

- **DI1 Vault.** `vault.amount = deposited_total - refunded_total - swept_total + vault_surplus`, `vault_surplus >= 0` (tokens that reached the vault outside `base_deposit`; reported, never credited).
- **DI2 Unswept.** `credited_total >= swept_acked_total`; `unswept = credited_total - swept_acked_total`.
- **DI3 Liability.** `L = deposited_total - cursor.credited_total - refunded_total >= 0`. `L` is the amount owed back or not yet decided: pending, uncredited deposits and refundable ones. It is a liability, never backing.
- **DI4 Ordering.** `released <= credit_ack <= cursor.next_seq - 1` and `swept_seq <= credit_ack` in honest operation; the first two are enforced on the base chain, the last by the operator and detected by the reconciliation.
- **DI5 Backing.** `vault.amount - L - vault_surplus = cursor.credited_total - swept_total` (credited, not yet swept, tokens that are in the vault).
- **DI6 Exchange identity.** `custody.amount + (vault.amount - L - vault_surplus) + (swept_total - swept_acked_total) = booked + custody_surplus`, `custody_surplus >= 0` (13.2).
- **DI7 No credit without a record.** `cursor.credited_total <= deposited_total`.
- **DI8 Cap.** `booked <= cap` after every credit; a cap lowered below `booked` is refused by the meter part (`CustodyCapBelowBooked`).

## 10. Failure and refusal behaviour

| Instruction | Refusal | What is written |
| --- | --- | --- |
| `init_inbox` | not the upgrade authority; exists; wrong vault | nothing |
| `configure_inbox` | not admin | nothing |
| `base_deposit` | closed, too small, ring full, wrong account | nothing (token transfer is rolled back with the instruction) |
| `ack_inbox` | range, disposition, state | nothing |
| `sweep_inbox` | range, destination | nothing |
| `refund_deposit` | state not 2, wrong payee | nothing |
| `inbox_credit_v4` | gate, mode, wrong inbox or mint, window gap (including a cursor behind the base ack), view address mismatch | nothing from the failing call (a call that decided earlier records and then hits a mismatch fails as a whole) |
| `inbox_credit_v4` | no records, not final, stale read | success, nothing written |
| `inbox_credit_v4` | no view, malformed or schema-0 view, wrong owner, cap, no seat, seat too small | the record is parked (`disp` 2) and the loop continues |
| `acknowledge_sweep_v4` | not monotone, above credited, differs from base, custody short | nothing |
| `deposit_v4` | gate, zero, wrong mint or owner, cap, seat | nothing |
| withdrawal | `UnsweptFunds` and the rest of 5.6 | nothing |

## 11. Error codes

219 `InboxFull` and 221 `InboxGap` keep their numbers. 220 is unused. The others are (proposed) 240 to 250; the names are the contract.

| Code | Name | Raised when |
| --- | --- | --- |
| 219 | InboxFull | `next_seq - released > capacity` at a deposit |
| 221 | InboxGap | the cursor is behind the ring window, or at or below `credit_ack` (a restored cursor) |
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

Reused unchanged: 150 `CustodyCapReached`, 156 `SeatDepositTooSmall`, 13 `SeatTableFull`, 195 `FeatureGateClosed`, 215 `SchemaUnknown`.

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

A user also needs a view in the rollup first (route 1 only credits a seat the depositor can already reach, and a schema-0 view is parked until it is upgraded, file 06 section 8). Opening it costs the user nothing.

### 12.3 Withdrawal

One relay fee of 0.20 USDC per withdrawal from the rollup to the base chain, the operator's, unchanged, under every route. Batched payouts through a base-chain outbox are cut (section 2).

### 12.4 Sweep policy (proposed)

Sweep (and ack, and pay refunds) when any of: pending credited records reach 5; unswept exceeds 5,000 USDC; **ring occupancy `next_seq - 1 - released` reaches 64** (half the ring); a withdrawal has been refused with `UnsweptFunds`; 24 hours have passed. Keepers also watch the **oldest unresolved record** and its age: a record parked and unrefunded for more than one hour is paid first, because one such record stalls the ring (3.1). A sparse day costs at most one batch (0.20 USDC) per sweep.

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
| `inbox.credited_total > cursor.credited_total` | the rollup lost state (a restore) after crediting; the operator repairs, nothing is credited twice |
| `swept_total > cursor.credited_total` | an acknowledgment or sweep ran ahead of credit; refused by 5.6 rule 1 |
| `vault.amount < deposited_total - refunded_total - swept_total` | tokens left the vault by a path outside this part |
| `custody_surplus` negative | custody is short: stop the sweep and open the shortfall procedure |

### 13.4 Replacement rows for the money tables

| Event | Debit | Credit | Meter and cursor |
| --- | --- | --- | --- |
| `deposit_v4` | custody token account | `seat.collateral` of the beneficiary | `booked += a`, `inflow_total += a`, cap check |
| `inbox_credit_v4` (credited) | base vault tokens, liability to backing | `seat.collateral` of the depositor | `booked += a`, `inflow_total += a`, cap check; `cursor.credited_total += a` |
| inbox record parked | none | none | `disp = 2` |
| `ack_inbox` | none | none | base states, `credited_total` |
| `sweep_inbox` | vault | `sweep_to` | `swept_seq`, `swept_total` |
| `refund_deposit` | vault | depositor token account | `refunded_total` |
| `acknowledge_sweep_v4` | none | none | `cursor.swept_acked_total` |

Summary table rows: Inbox `nwinbox_`, `["inbox"]`, public read, paid by the admin on the base chain, 6,368 bytes, base chain only; deposit vault, associated token account of `["deposit-authority"]`, 165 bytes, base chain only; InboxCursor `nwcursor`, `["inbox-cursor"]`, public, paid by the sponsor, 88 bytes, rollup only.

## 14. Experiments that decide the gate

Run on a hosted devnet rollup of the same class as production, with the program built from this contract. Every pass criterion is numeric. Gate rule: E0, E1, E2, E3, E4a, E5 and E6 to E11 must all pass, **and every precondition of 14.1 must hold**, before route 1 (mode 1) is switched on. E1 failing keeps the inbox off (route 2 does not exist). E4b is optional and decides whether the sweep needs an operator-held account.

### 14.1 Hard preconditions for switching the inbox route on

Each one is a statement the owner confirms in writing in the switch-on record; none is enforced by the program, and the route stays off if any is false.

1. **Rollup restores.** No external effect (an acknowledgment, a sweep, a refund, a payout) is signed for a rollup instruction until that instruction's slot is committed on the base chain, and a restore of the rollup never goes to a state before a committed one. If the operator cannot promise this, the route stays off: otherwise a restore could un-credit a record whose acknowledgment and sweep already exist, and the depositor would have both a refund and a lost credit. Fence procedure before any maintenance that could restore state: clear `flags.open` (stop new deposits), wait until every pending record is decided and every refund paid (drain), switch the mode off, perform the maintenance, run the reconciliation of 13.3, then switch back on in the order below.
2. **Acknowledgments are compared.** Every `ack_inbox` is compared by a second party, sequence by sequence, to the finalized cursor `disp` bits (4.4). The signing tool refuses an unseen range.
3. **Finalized read.** The rollup reads the inbox at finalized commitment (E1 measures and requires it; if the platform cannot give that, the route stays off).
4. **The keys.** `inbox.admin` and `exchange.admin` are held on separate devices; `sweep_to` was verified at `init_inbox` to be an initialized token account of the collateral mint, not the vault (4.1).
5. **Ordered switch.** On: `init_inbox`, `configure_inbox(open = 0)`, `set_inbox_mode_v4(1)`, gate bit 8 through `set_features_v4` (with the custody cap at or above stage 1; file 06 section 15 does this last, after cap stage 2), then `configure_inbox(open = 1)` last. Off: **close the base first** (`configure_inbox(open = 0)`), then finalize the high-water (read `next_seq`), then drain: keep the credit mode on and gate open until every record up to the high-water has a disposition and every parked record is refunded and every credited one swept and acknowledged, and only then clear gate bit 8 and set mode 0. Disabling credit before the drain leaves records the cursor never decides, which only the refund path can resolve.

| Id | What | Pass |
| --- | --- | --- |
| E0 | Run route T on devnet for a first and a repeat deposit and read the user's USDC debit and our sponsor's lamport debit | user debit equals 0.26 and 0.21 USDC to the atom; sponsor lamports within 10 percent of 777,475 and 23,000; if the operator's session charge or relay fee differs, the table of 12.1 is rewritten before launch |
| E1 | After a `base_deposit` is rooted, time until a rollup instruction reads `next_seq` including that record; 100 deposits, spaced 5 to 120 seconds apart. The read is at finalized commitment (state the commitment used) | p99 at most 20 seconds, maximum at most 60 seconds, no read ever shows a smaller `next_seq` than an earlier read, and the commitment of every read is finalized (60 seconds of clock is not evidence of it) |
| E2 | Signed difference between a record's `time` and the rollup clock at the instant the record becomes readable, 1,000 samples | absolute value at most 10 seconds at p99, so 60 seconds covers skew plus finality |
| E3 | `inbox_credit_v4` with 8 views against a ledger of 34,492 seats: compute units and loaded bytes | at most 600,000 compute units (a third of the budget is spare), loaded bytes at most 15,000,000, no heap error at the default 32 KiB heap |
| E4a | `sweep_inbox` to a token account owned by an operator key, on devnet | tokens arrive in `sweep_to` exactly equal to the sum of credited amounts, for 20 batches with mixed dispositions |
| E4b | The same sweep with the deposit authority signing a transfer into the rollup's delegation path (a program-signed shuttle) | tokens appear in the rollup custody account in 20 of 20 batches; if it fails, the sweep stays through an operator account and 8.3 says so |
| E5 | Measured fees per sweep batch and per deposit on the real path | batch within 20 percent of 0.20 USDC + 49,000 lamports; `c(10)` at most 0.03 USDC |
| E6 | Two keepers submit the same 500 records plus 100 random replays to route 1 (mode switched 0 and 1 every 10 seconds) | each record credited exactly once; `credited_total` equals the sum of credited deposits; DI1 to DI7 hold after every step |
| E7 | Kill the keeper between a rollup credit and its `ack_inbox`; restart; also kill between `sweep_inbox` and `acknowledge_sweep_v4` | after restart no seq is credited twice, the acknowledgment and the sweep complete, and 13.2 holds with zero surplus |
| E8 | Ring: 400 deposits (about three laps) with random sweeps and refunds, including the 128-parked-then-refunded run of 4.7 | no unresolved record is ever overwritten; `InboxFull` occurs exactly when `next_seq - released > 128`; `swept_seq >= released` after every instruction; no record is paid twice; DI1 to DI7 hold at every step |
| E9 | Parked paths: depositor with no view, malformed view, cap exceeded, seat table full, below `min_seat_deposit`, seq 1 | each yields `disp` 2 and a refund of the exact amount to the exact depositor; no seat, view or meter changed by the parked credit; the following record is credited in the same call |
| E10 | Withdrawal against unswept credit with **zero initial custody liquidity**, then a pooled case (two depositors, one withdrawing the other's share): credit 100 USDC through the inbox, withdraw 100 before the sweep | refused with `UnsweptFunds`, state unchanged; succeeds after sweep and acknowledgment; with a 5 USDC donation into custody the acknowledgment may pass early (5.6 rule 3) but a withdrawal above the real custody balance still fails |
| E11 | Restore the rollup to a snapshot before several credits, then run route 1 | `inbox_credit_v4` fails closed with `InboxGap` (cursor at or below `credit_ack`) and credits nothing; the mismatch of 13.3 is reported; no record is credited twice and the route stays off until the operator procedure of 5.5 is done |

Turning the gate on and off follows the ordered procedure of 14.1 precondition 5. After bit 8 is cleared, crediting stops; deposits already credited and acknowledged continue to sweep and refund, because `ack_inbox`, `sweep_inbox`, `refund_deposit` and `acknowledge_sweep_v4` are not behind the gate, only behind their own signer and range rules.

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

`cap` 1,000, `booked` 990: a credit of 10 succeeds (booked 1,000); a credit of 11 is parked. `min_seat_deposit` 5,000,000: an unseated depositor with 4,999,999 is parked; with 5,000,000 a seat is taken and credited; a seated depositor with 1 is credited.

### 15.6 The identity, step by step (atoms in millions)

| Step | `deposited` | `credited` rollup | `credited` base | `swept` base | `swept_acked` | `refunded` | vault | custody | booked | identity left | right |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A deposits 10 | 10 | 0 | 0 | 0 | 0 | 0 | 10 | 0 | 0 | 0 + (10 - 10) + 0 = 0 | 0 |
| B deposits 5 (no view) | 15 | 0 | 0 | 0 | 0 | 0 | 15 | 0 | 0 | 0 + (15 - 15) + 0 = 0 | 0 |
| rollup credits A, parks B | 15 | 10 | 0 | 0 | 0 | 0 | 15 | 0 | 10 | 0 + (15 - 5) + 0 = 10 | 10 |
| `ack_inbox(2)` | 15 | 10 | 10 | 0 | 0 | 0 | 15 | 0 | 10 | 10 | 10 |
| `sweep_inbox(2)` | 15 | 10 | 10 | 10 | 0 | 0 | 5 | 0 | 10 | 0 + (5 - 5) + 10 = 10 | 10 |
| tokens land in custody | 15 | 10 | 10 | 10 | 0 | 0 | 5 | 10 | 10 | 10 + 0 + 10 = 20 | 10 + surplus 10 |
| `acknowledge_sweep_v4(10)` | 15 | 10 | 10 | 10 | 10 | 0 | 5 | 10 | 10 | 10 + 0 + 0 = 10 | 10 |
| refund B | 15 | 10 | 10 | 10 | 10 | 5 | 0 | 10 | 10 | 10 + (0 - 0) + 0 = 10 | 10 |

`L` at each row: 10, 15, 5, 5, 5, 5, 5, 0. A deposit of 10 before its credit gives vault 10, `L` 10, booked 0: the identity holds at 0 = 0, where an identity that counted the whole vault as backing would give 10 against 0.

### 15.7 Cost

First deposit route T: 0.20 + 0.01 + 0.05 = 0.26 USDC. Repeat: 0.20 + 0.01 = 0.21. Route 1: 0.05, first and repeat. Base rent: `(6,368 + 128) * 2,575` = 16,727,200; `(165 + 128) * 2,575` = 754,475; sum 17,481,675. Rollup cursor rent `(88 + 60) * 32` = 4,736.

### 15.8 Added vectors

- **Swapped acknowledgment (4.4).** A deposits 10 and is credited (disp 1), B deposits 10 with no view and is parked (disp 2). The operator signs `ack_inbox` with the two pairs swapped. All of DI1 to DI8 pass; `credited_total` 10 either way. Sweep pays 10 to custody for B's record, A's depositor is owed a refund of 10 (state 2) while A's seat holds 10, B's depositor has no refund. The pre-signature comparison against the finalized `disp` bits (`01` for seq 1, `10` for seq 2 against the signed `10`, `01`) catches it; no program check does.
- **Coverage check (5.6 rule 3).** custody 100, `booked` 150, `credited_total` 60, `proposed_ack` 50: `100 + (60 - 50) = 110 < 150`, refused. With custody 140: `140 + 10 = 150 >= 150`, accepted. A donation of 10 into custody (custody 110) before the swept tokens land makes the first case pass early (`110 + 10 = 120 < 150` still refused, so the donation must cover the whole gap of 40 to pass); once it does, the acknowledgment is accepted ahead of delivery, which is harmless: withdrawals stay limited by the real balance (`UnsweptFunds`) and the surplus is never spendable.
- **Parking, not failing (5.4).** Seq 1 of a fresh cursor with `v` empty: parked, `disp` slot 0 = 2, cursor `next_seq` 2, no error. The same owner twice in one call (records 1 and 2, one view each): the first takes a seat and credits 10, the second sees the seated view and credits 10 more. A full seat table (`SeatTableFull` in preflight): record parked, the call continues with the next record.
- **Saturating window (5.2).** First lap, `h = 3`, `cursor.next_seq = 1`: `h.saturating_sub(128).max(1) = 1`, no underflow; the stop test `s > ack_seen + 128` is `1 > 0 + 128` false.
- **Restored cursor (5.2 rule 3).** `credit_ack` 7, `cursor.next_seq` 5: the call fails with `InboxGap`. A skip rule would have advanced the cursor over seqs 5 to 7 to 8 and hidden a credit that may have been lost.
- **Mint (5.2 rule 1).** An inbox whose `mint` differs from the exchange's collateral mint: `InboxWrongAccount`, nothing credited.
- **Ring blocking (3.1).** 128 records, one parked and unrefunded at seq 1, the rest credited and swept: `released` 0, `next_seq` 129: `129 - 0 > 128`, deposit refused (`InboxFull`) until seq 1 is refunded.
- **Sponsored sweep packet (4).** 447 bytes (8 keys); `init_inbox` with the associated-token-account create, about 491 bytes (10 keys); both under 1,232.

## 16. Open points

Only what needs an owner choice or a measurement.

1. **Does the rollup read a finalized base account (E1)?** Decides whether route 1 can ever be switched on. Recommendation: launch route T only; run E0 to E11 on devnet; switch route 1 on only when E1 and E4b pass and the preconditions of 14.1 hold. The operator relay route is not built.
2. **Can the deposit authority sign the sweep into the rollup (E4b)?** If not, the sweep passes through an operator-held token account and route 1 is not operator-free for custody. Recommendation: accept the operator account (it is the same trust as the relay's shuttle today), and keep `sweep_to` a single address fixed at `init_inbox`.
3. **The flat user fee, 0.05 USDC.** Margin is positive from 5 deposits per sweep; below that we pay. Recommendation: 0.05 USDC, sweep policy 12.4, review after 100 real deposits.
4. **`FINAL_SECONDS`, 60.** Fixed by E2. Recommendation: keep 60 unless skew exceeds 10 seconds.
5. **Ring capacity 128.** 16.7 million lamports of rent against 169 million for 1,024. Recommendation: 128; a fuller ring sends users to route T, which costs 0.26 USDC instead of 0.05.
6. **Unilateral exit for an undecided record.** None, because a depositor-triggered refund of a record the rollup may already have credited could pay twice. Recommendation: none; the operator-free path is route T.
7. **The meter's `unswept` field (offset 56).** Redundant with the cursor. Recommendation: the meter part reserves it.
8. **Who is the second party for acknowledgments (14.1 precondition 2).** The comparison needs a person or a separate checker. Recommendation: a second script on a separate machine that reads the finalized cursor and prints a go or no-go that the signing tool requires.
