# NWX4 part 4: the maker vault

Purpose. A pooled USDC vault: depositors hold shares of one trading seat that a bot key trades. Every deposit and withdrawal is priced once per epoch, at the vault seat's equity read from fresh marks, and the share arithmetic is exactly the Lean model in `lean/NoirWire/Vault.lean`, so a Rust implementation can be run line by line against the `noirwire-vault` executable.
The vault is built whole but launches closed, and with its gate clear it does not exist at all: nothing in this file is created until `vault_init_v4` is called. Holders are few (a hard cap of 64) and live in one account, so a whole epoch is closed and settled in one bounded instruction, whoever calls it.
Everything the model does not contain (hold times, a bond, payees, carried withdrawals, per-holder caps, epoch accounts) is cut, with the layout room left to add it later without moving a byte.

Marks: (code) is read from the source with `file:line`; (derived) is arithmetic shown; (proposed) is a choice made here; (model) is a statement of `lean/NoirWire/Vault.lean`, `VaultProofs.lean`, `VaultPromises.lean` or `VaultMain.lean`. Paths are relative to the repository root. Words follow file 06 (header, schema byte), file 05 (risk row, usable mark), file 02 (`debit_check`) and file 01 (sidecar flags).

---

## 0. Depends on

From the seats and sidecar part:

1. `take_seat(owner: Pubkey) -> seat index`: takes a free ledger seat for an owner that is a program address, with no signer and no order keys, and increments the sidecar `incarnation` (file 01 3.5; a take needs no page and reserves nothing). `vault_init_v4` calls it twice, with the vault PDA (seed `["vault"]`) as owner.
2. Sidecar `flags` (row byte 122, file 01 3.3): bit 1 means vault seat and this file adds **bit 4 means escrow seat**. A seat with either bit is never empty (`holds_nothing_v4`, file 01 3.6), so it can never be released or retagged.
3. Every instruction that credits or debits a seat other than through a fill (`deposit_v4`, `inbox_credit_v4`, `fund_insurance_v4`, `withdraw_v4`, `withdraw_by_key_v4`, `transfer_between_balances_v4`, `move_isolated_v4`, `enable_shared_budget_v4`) refuses a seat with sidecar bit 1 or bit 4 with `VaultSeat`, and reads that sidecar row for the check. Fees, funding and liquidation move the vault seat's cash exactly as for any seat; only the escrow seat is never touched by them (it has no position, no order and no key).
4. The ledger `Seat` fields `owner` (offset 0), `collateral` (i64, code `crates/engine/src/state.rs:146`) and `status`, and a rule that a seat is open when its status says so.

From the margin and money part (7.3, 5.6):

5. `debit_check(seat, amount) -> Result<(), DebitCheckFailed>`: the one function applied after every cash exit from a cross portfolio (file 02 4.6): it refuses on a **global** block (an unresolved shortfall flag, or an oracle incident in any perp row, which refuses every debit of every seat), refuses when a valuation mark of the seat is missing or unusable, requires the seat's collateral to be at least `amount`, and requires the equity after the debit to be at least the **rounded-up initial margin of the open positions plus the open orders**, with the `close_guard_bps` add-on. It needs Root4, the seven risk pages (read) and the seat's home page (read). The vault's `cash` of 6.1 is computed with this same predicate, not with a simplified one.
6. `seat_equity(seat) -> Result<i128, MarkUnusable(market)>` and `seat_initial_margin(seat) -> i128`: the existing `Wide::equity` and `Wide::initial_margin` of `crates/engine/src/margin.rs:390,396`, which walk the inline and the pool positions alike, fed from the risk rows (the engine has no form that values a `Seat` alone, which would leave its pool positions out). `seat_equity` fails when a market in which the seat holds a position has a row that is not usable (older than `max_age`, not healthy, incident hold, closed or reopening) and, for the vault, also when the row's `publish_time` is older than the vault's `mark_age` (section 3).
7. `BALANCE_CAP` = 2^62 (code `crates/engine/src/state.rs:76`) bounds every seat balance; the vault relies on it in section 8.4.

From Root4 (file 06 4.2) and the exchange (file 06 2): gate bit 6 `vault_deposits` (as built named `vault`, `VAULT`, which needs bits 1 and 0); gate bit 0 `core4`; `exchange.admin` and the admin proof. This file adds no field to Root4: the vault is administered by `exchange.admin`, so there is no second admin key to lose or rotate.

From the order-flow part: `vault_place_v4` and `vault_cancel_v4` are `place_order_v4` and `cancel_order_v4` with the authentication of section 7.2 in place of the order-key view; `vault_cancel_v4` also accepts `exchange.admin` as signer (a cancel only removes risk). Their account lists and arguments belong to that part; this file owns who may sign and what the call may do.

From file 06 12.3: the names in section 10 are numbered there (251 to 270, with 266 `VaultRequestWindowClosed`, 267 `VaultSeatWouldEmpty` and 268 `VaultOwnerInvalid` named in section 10 here, plus 202 `VaultClosed`, 203 `VaultNotAllowed`, 204 `VaultCapTotal`, 209 `VaultSeat`, 226 `PayeeInvalid`). The rule text of sections 3 to 7 uses the model names without the `Vault` prefix; the Vault-prefixed names of section 10 are the program errors. Names 205 to 208 (`VaultHold`, `VaultEpochUnsettled`, `VaultRequestPending`, `VaultImpaired`) are not used, and 204 is `VaultCapTotal` (the holder cap is `VaultCapHolder`, 255). As built (`programs/noirwire-orderbook/src/errors.rs`, which wins) the vault's codes are 250 to 264: 250 `VaultNotBootstrapped`, 251 `VaultAlreadyBootstrapped`, 252 `VaultBadBootstrap`, 253 `VaultClosed`, 254 `VaultNotAllowed`, 255 `VaultBelowMin`, 256 `VaultCapTotal`, 257 `VaultCapHolder`, 258 `VaultNothingPending`, 259 `VaultInsufficientShares`, 260 `VaultSeat`, 261 `VaultCutoff`, 262 `VaultOwnerInvalid`, 264 `VaultSeatWouldEmpty` (263 is the shared order's `SharedOrderInvalid`), and 295 `VaultBotKey`, 296 `VaultModeRefused`; none of the numbers above in 202 to 209 or 266 to 268 is used for them.

## 0.1 Provides

| Item | Value |
| --- | --- |
| `VAULT_HOLDERS` | 64 holder entries (proposed) |
| `VAULT_ENTRY_LEN` | 80 bytes (derived, section 2.2) |
| Vault account length | 5,376 bytes = 256 + 64 * 80 (derived), tag `nwvault_`, seed `["vault"]`, schema 1 |
| Rent | (5,376 + 60) * 32 = 173,952 lamports (derived), paid by the sponsor, refundable |
| Sidecar flag bits | bit 1 vault seat, bit 4 escrow seat |
| Gate bit | 6 `vault` (as built; `vault_deposits` before): gates `vault_init_v4` and `vault_request_deposit_v4` only |
| Instructions | `vault_init_v4`, `vault_bootstrap_v4`, `vault_set_mode_v4`, `vault_allow_v4`, `vault_set_bot_v4`, `vault_set_limits_v4`, `vault_request_deposit_v4`, `vault_cancel_deposit_v4`, `vault_request_withdraw_v4`, `vault_close_epoch_v4`, `vault_claim_v4` (11), plus the bot calls of the order-flow part |
| Largest writable count | 6 (`vault_init_v4`: admin, exchange, vault, ledger, sidecar, rent vault); close, deposit and bootstrap use 3 |
| Largest account list | 15 keys including the program (close, deposit request and bootstrap; derived section 11) |
| Largest loaded data | 15,475,780 bytes at launch sizes, 19,106,884 at maximum pool growth (derived, section 11) |
| Return data of `vault_close_epoch_v4` | 48 bytes: `minted`, `burned`, `refunded`, `priced`, `paid` (u64 each) and `equity` (u64), little-endian. `equity` here is the **struck** `e` (before the flows); the stored `vault.equity` after the close is `e + priced - paid` (V2 of section 14: 1,000,000 returned, 1,001,999 stored, a difference of 1,999) |
| Errors | the names of section 10 |
| Invariants | V1 to V10 (section 9) |
| Cash rows for 7.2 | section 7.1 |

---

## 1. Scope: what is built, what is cut

Built (all of it is what the Lean model contains; the three extensions X1 to X3 of section 12 now exist in the model):

1. Modes closed, allowlist and open; deposits request-and-price, cancel of a pending deposit, withdrawal request, claim; one epoch price struck by one instruction; locked bootstrap shares; zero-share mint refunded; zero-pay withdrawal returned; holder cap at the sealed price; total cap all or nothing; an impairment floor; a bot key that can only trade.

Cut, with the room left (every cut is a later addition that changes no offset):

| Cut | Why | Room left |
| --- | --- | --- |
| Hold time, `unlock_at` | not in the model; the price is struck once per epoch and the request window closes before the strike (R13), but marks can still move between a request and the strike, so in and out is not risk free (the exposure is bounded in R13) | holder entry `unlock_epoch u32` at entry offset 68, zero. Adding it needs a model op change (extension X4, section 12) |
| Holder bond and the Holder account | a table slot costs no rent and the table is capped at 64 | none needed |
| Payee seat and incarnation on requests | settlement never moves cash to a seat; everything owed becomes a claim, and the claimant names its seat at claim time | none needed |
| Request account, Epoch account, Allow account | a holder's pending amounts live in its table entry; the epoch is closed and settled in one instruction; the allowlist is a flag on the entry | none needed |
| Carried or pro-rata withdrawals (`pay_num` / `pay_den`, `reserved_cash`) | not in the model; replaced by one all-or-nothing gate (section 6.2) | the gate input `cash` is a parameter of the pure core |
| Cancel of a withdrawal | not in the model; a withdrawal that cannot be paid is returned at the close anyway | `vault_cancel_withdraw_v4` would move `pwd` back to `shares`; model extension X5 |
| Per-holder cap override | not in the model | entry `cap_override u64` at offset 72, zero |
| Wind-down and deposits-paused flags | mode closed stops deposits, and exits are never refused; revoking the bot (all-zero key) stops trading | none needed |
| Second vault admin key | the vault follows `exchange.admin` | Vault bytes 64..96 reserved |
| Order keys on vault calls | deposits and claims are signed by the seat owner key only | none needed |

A second vault, a per-market vault and a vault in a second currency are not designed. The table can be raised above 64 entries later by growing the account at its tail (the `capacity` field of section 2.1 says how many entries are valid); the close instruction then needs a compute measurement (open point 2).

---

## 2. Accounts

All integers are little-endian. The account starts with the 16-byte header of file 06 4.1 (`tag`, `ready`, `market_id` 0, `bump`, `schema` 1, `aux` 0). Reserved bytes are written as zero and must be zero on load, else `SchemaUnknown`. The struct is `repr(C)` and `Pod`; every `u64` and `i64` field sits at an offset that is a multiple of 8; there is no implicit padding. Size and offset assertions are part of the code.

### 2.1 Vault (seed `["vault"]`, tag `nwvault_`, 5,376 bytes, read: public, written by the vault instructions only)

| Offset | Size | Type | Field | Meaning |
| --- | --- | --- | --- | --- |
| 16 | 4 | u32 | seat | the vault trading seat (owner: the vault PDA, sidecar bit 1) |
| 20 | 4 | u32 | escrow_seat | holds pending deposits and unpaid claims (owner: the vault PDA, sidecar bit 4); never trades, has no keys |
| 24 | 1 | u8 | mode | 0 closed, 1 allowlist, 2 open (model `Mode`) |
| 25 | 1 | u8 | reserved | 0 |
| 26 | 2 | u16 | holder_count | table entries in use |
| 28 | 4 | u32 | epoch | number of closes so far (model `epoch`); the epoch now taking requests |
| 32 | 32 | pubkey | bot_key | the only key that may place and cancel for `seat`; all zero means no bot |
| 64 | 32 | | reserved | 0 |
| 96 | 8 | u64 | total | share supply including `locked`; 0 means not bootstrapped (model `total`) |
| 104 | 8 | u64 | locked | shares of the permanent minimum, held by no entry (model `locked`) |
| 112 | 8 | u64 | equity | equity at the last close: `e + priced - paid` (model `equity`); used only by request-time cap checks. After an empty close (R15) it keeps its stored value, so it can be older than the marks; it only decides which requests pass the request-time caps, and the close gate re-tests every cap on the struck equity |
| 120 | 8 | u64 | pend_dep | sum of every entry's `pdep` (model `pendDep`) |
| 128 | 8 | u64 | dep_in | cash ledger: total deposit atoms ever accepted as requests (model `depIn`) |
| 136 | 8 | u64 | cancelled | cash ledger: atoms of cancelled deposits (model `cancelled`) |
| 144 | 8 | u64 | refunded | cash ledger: atoms of refunded deposits (model `refunded`) |
| 152 | 8 | u64 | priced | cash ledger: deposit atoms that entered the vault seat (model `priced`) |
| 160 | 8 | u64 | paid_out | cash ledger: atoms paid for withdrawals (model `paidOut`) |
| 168 | 8 | u64 | collected | cash ledger: atoms claimed by holders (model `collected`) |
| 176 | 8 | u64 | cap_total | total cap on equity plus pending deposits (model `capTotal`); at most 2^40 (proposed) |
| 184 | 8 | u64 | cap_holder | cap on one holder's value (model `capHolder`) |
| 192 | 8 | u64 | min_dep | smallest deposit request (model `minDep`), at least 1 |
| 200 | 8 | u64 | floor | impairment floor: no deposit is priced when the struck equity is below it (model `floor`), at least 1 |
| 208 | 8 | u64 | share_max | ceiling on `total`: 2^62 (derived: equals `BALANCE_CAP`, code `crates/engine/src/state.rs:76`); a constant, written at init |
| 216 | 8 | i64 | epoch_seconds | length of an epoch: 86,400 (proposed) |
| 224 | 8 | i64 | next_cutoff | earliest time `vault_close_epoch_v4` may run |
| 232 | 8 | i64 | impair_grace | seconds after `next_cutoff` before a close may be struck impaired: 86,400 (proposed) |
| 240 | 8 | i64 | mark_age | oldest `publish_time` a held market's mark may have at a close: 60 (proposed, open point 3) |
| 248 | 2 | u16 | capacity | valid table entries: 64 |
| 250 | 6 | | reserved | 0 |
| 256 | 5,120 | entry[64] | holders | the holder table (2.2), entry `i` at `256 + 80 * i` |

Total (derived): 256 + 64 * 80 = 5,376. All sums of the cash ledger, the holder table and the shares are checked by V1 to V4.

### 2.2 Holder entry (80 bytes, inside the Vault table)

There is no separate Holder account. An entry is in use when `owner` is not all zero. A holder is found by scanning the table for its owner key (at most 64 comparisons).

| Entry offset | Size | Type | Field | Meaning |
| --- | --- | --- | --- | --- |
| 0 | 32 | pubkey | owner | the key that signs for this holder; all zero means the entry is free |
| 32 | 8 | u64 | shares | free shares (model `Holder.shares`) |
| 40 | 8 | u64 | pdep | deposit atoms requested this epoch and not yet priced (model `pdep`); they sit in the escrow seat |
| 48 | 8 | u64 | pwd | shares escrowed for withdrawal this epoch (model `pwd`) |
| 56 | 8 | u64 | claim | atoms owed to the holder, not yet collected: refunds, cancelled deposits and withdrawal payouts (model `claim`); they sit in the escrow seat |
| 64 | 4 | u32 | flags | bit 0 allowed (allowlist member). Other bits 0 |
| 68 | 4 | u32 | unlock_epoch | reserved, 0 |
| 72 | 8 | u64 | cap_override | reserved, 0 |

Total 80 (derived: 32 + 4 * 8 + 4 + 4 + 8). A holder may hold a pending deposit and a pending withdrawal at once; both are plain fields of one record, and repeated requests in one epoch add (model `requestDeposit`, `requestWithdraw`).

**Freeing.** After any instruction that leaves an entry with `shares = pdep = pwd = claim = 0` and `flags` bit 0 clear, the entry is zeroed and `holder_count` falls by one. No instruction frees an entry that has any of those, and the close never frees an entry that still has `shares`.

### 2.3 Seats

The vault seat and the escrow seat are ordinary ledger seats owned by the vault PDA. The vault seat trades cross margin only (`move_isolated_v4` and `enable_shared_budget_v4` refuse it with `VaultSeat`; an order that names isolated margin is refused for a flagged seat by file 02 4.2). Neither seat has order keys, and the owner is a program address with no signer, so no `owner`-signed instruction can act for them. `withdraw_v4`, `withdraw_by_key_v4`, `transfer_between_balances_v4`, `set_order_keys_v4` and `set_order_keys_signed_v4` refuse them (`VaultSeat`). As built none of them can reach either seat at all: each needs a view or the seat owner's signature, and the vault address has neither, so no `VaultSeat` check is needed there; `set_margin_mode_v4` is out of reach the same way, so the vault seat is never isolated.

---

## 3. Rules

Each rule is a statement a test can check. "Refuse" leaves every account as it was.

**Request and claim rules (the model operations).** Let `T` = `total`, `h` = the caller's entry (all zero if none), `holderValue(h) = (h.shares + h.pwd) * vault.equity / T` (u128, floor).

R1. **Deposit request.** Refuse, in this order after the program-only checks of R11: `NotBootstrapped` if `T = 0`; `Closed` if `mode = 0`; `NotAllowed` if `mode = 1` and the caller has no entry with `flags` bit 0; `BelowMin` if `amount = 0` or `amount < min_dep`; `CapTotal` if `cap_total < equity + pend_dep + amount`; `CapHolder` if `cap_holder < holderValue(h) + h.pdep + amount`. All sums are formed in u128. Otherwise `h.pdep += amount`, `pend_dep += amount`, `dep_in += amount`, and `amount` moves from the caller's seat to the escrow seat (R12). (model `requestDeposit`) Program-only, after the model checks: the requester's seat must keep at least 1 atom of collateral after the debit (`VaultSeatWouldEmpty`, R20).
R2. **Cancel a deposit.** Refuse `NothingPending` if `h.pdep = 0` (this includes a caller with no entry). Otherwise `h.claim += h.pdep`, `cancelled += h.pdep`, `pend_dep -= h.pdep`, `h.pdep = 0`. No cash moves: the atoms are already in the escrow seat and are now the holder's claim. Allowed in every mode while the request window is open (R13). (model `cancelDeposit`)
R3. **Withdrawal request.** Refuse `ZeroAmount` if `shares = 0`; `InsufficientShares` if `h.shares < shares` (this includes a caller with no entry). Otherwise `h.shares -= shares`, `h.pwd += shares`. Allowed in every mode, with the gate clear, and while the request window is open (R13). No cash moves. (model `requestWithdraw`, `withdraw_any_mode`)
R4. **Claim.** Refuse `NothingToClaim` if `h.claim = 0`. Otherwise `collected += h.claim`, `h.claim = 0`, and the amount moves from the escrow seat to the seat named in the call, which must be open, owned by the caller key, and not a vault or escrow seat. The seat is named at claim time, so a seat index reused by another owner can never receive it. (model `claim`)
R5. **Bootstrap** with arguments `boot_equity` and `boot_locked`. Allowed once. Refuse `AlreadyBootstrapped` if `T != 0`; `BadBootstrap` if `boot_locked = 0` or `boot_equity = 0` or `boot_equity < floor` or **`boot_locked > share_max`** (a rule of the model, `Vault.bootstrap` with `shareMax < l`; the model compares only `locked` with the ceiling). Program-only, at the account layer (`VaultState::bootstrap`, `crates/engine/src/vault_account.rs`), `VaultOutOfBounds` if `boot_equity` exceeds `VAULT_BOOT_EQUITY_MAX` = 10,000,000 atoms (10 USDC) or `boot_locked < boot_equity` (a share above an atom, so a later deposit could lose most of a share to the rounding of R9). Otherwise `total = locked = boot_locked`, `equity = boot_equity`, and `boot_equity` atoms move from the admin's seat to the vault seat (R12). Bootstrap price is `boot_equity / boot_locked` atoms per share; the recommended launch values are 1,000,000 atoms and 1,000,000 shares (1 USDC, one atom per share atom, `SHARE_SCALE` of the layout). The `locked` shares belong to no entry, are in `total`, and nothing ever redeems them: the bootstrap is a permanent token amount, never working capital, and the cap keeps it one (`a_bootstrap_is_a_token_amount_at_no_more_than_an_atom_a_share`). **Working capital goes in as a holder's deposit, which redeems:** the admin sets the allowlist mode (`vault_set_mode_v4` 1), allows the operator's key (`vault_allow_v4`) and opens gate bit 6 (`vault`); the operator requests a deposit from its seat (`vault_request_deposit_v4`), priced at the next close, and later takes it out by a withdrawal request and a claim like any holder. (model `bootstrap`)
R6. **Mode and allow.** `vault_set_mode_v4` sets `mode` and never touches holder records or cash; it is always accepted. `vault_allow_v4(owner, allowed)` with `allowed = 1` sets `flags` bit 0 on the owner's entry, creating the entry if the owner has none, and is accepted except for `VaultFull` when the table has no free entry and `VaultOwnerInvalid` when `owner` is all zero (an all-zero owner is the free-entry sentinel). With `allowed = 0` it clears bit 0 on an existing entry, and the entry is then freed by the rule of 2.2 if it is otherwise empty; clearing an entry that holds shares, requests or a claim only removes the permission, never the holder's money. Pilot rule: mode stays 1 (allowlist). **Mode 2 (open) is not to be set until an admission and reclamation policy for the 64 entries exists** (an open vault can be filled by 64 dust entries, which never evict because positive claims and shares are never evicted); the program enforces this: `vault_set_mode_v4` refuses 2 with `VaultModeRefused` (296), so the door is closed or an allowlist. (model `setMode`, `allow`)

**Close and price rules.**

R7. **One price per epoch.** The close strikes the vault seat's equity `e` once (section 6.1), freezes `T = total` and the totals of the table, and prices every entry at `(T, e)` and nothing else. No request, cancel or claim ever changes `T` or `e`. (model `pricing_price`, `apply_price_keep`)
R8. **Mint by cross-multiplying.** A deposit entry mints `mintRaw = floor(pdep * T / e)` shares when the deposit gate (R9) is open, else 0. It mints `mintRaw` only if `mintRaw >= 1` and `(shares + pwd + mintRaw) * e <= cap_holder * T`; otherwise it mints 0 and the whole `pdep` is refunded to its claim (`refunded += pdep`, nothing priced). No price is ever stored or rounded; only `T` and `e`. All products are u128 (section 8.4). The rounding remainder of a mint stays in the vault seat. (model `mintRaw`, `mintOf`, `seal_zero_mint_refunded`, `settle_mint_le`)
R9. **Deposit gate (all or nothing, whole epoch).** The gate is open exactly when `e >= 1` and `e >= floor` and `e + pend_dep <= cap_total` and `T <= share_max` and `pend_dep * T <= (share_max - T) * e` (u128). The last two are extension X2: the supply can never pass `share_max`, because the sum of all mints is at most `floor(pend_dep * T / e)`. A shut gate refunds every pending deposit in full. (model `pricing`, `seal_gate_shut`, `seal_cap_total`)
R10. **Pay and burn.** A withdrawal entry has `payRaw = floor(pwd * e / T)` when the withdrawal gate (R10a) is open, else 0. It burns `pwd` and pays `payRaw` only if `payRaw >= 1`; otherwise it burns 0, pays 0 and gets all `pwd` back as free shares. (model `payRaw`, `settle`, `seal_zero_equity`)
R10a. **Withdrawal gate (extension X1).** Open exactly when `floor(sum_pwd * e / T) <= cash`, where `sum_pwd` is the sum of every entry's `pwd` and `cash` is the vault seat's distributable cash (section 6.1: computed with the whole `debit_check` predicate, so it is 0 whenever any debit would be refused). Since the sum of floors is at most the floor of the sum, an open gate guarantees the sum of all payouts is at most `cash`. A shut gate returns every withdrawal whole; holders then re-request a smaller amount. This replaces carried and pro-rata withdrawals.
R10b. **Result of one entry.** `shares' = shares + mint + (pwd - burn)`, `pdep' = 0`, `pwd' = 0`, `claim' = claim + refund + pay`, where `refund = pdep` if `mint = 0` else 0. Each entry's result reads that entry and `(T, e, gate flags)` only, so the order of the pass cannot matter. (model `settle`, `seal_holder_local`, `seal_perm`)
R10c. **Vault result.** With `minted`, `burned`, `refunded`, `priced = sum(pdep - refund)`, `paid = sum(pay)` over the table: `total += minted - burned`; `equity = e + priced - paid`; `pend_dep = 0`; `epoch += 1`; `refunded_ledger += refunded`, `priced_ledger += priced`, `paid_out += paid`. (model `sealed`)

**Program-only rules (not in the model).**

R11. **Checks before the model's checks.** In a deposit request: gate bit 6 set (`FeatureGateClosed`), the account list is exact, the request window is open (R13, `VaultRequestWindowClosed`), the signer is the owner of the named seat and the seat is open and not a vault or escrow seat (`PayeeInvalid`). These come first so that a model refusal is the only refusal a test stream can see. A cancel (R2) and a withdrawal request (R3) check the exact account list and the request window (R13) the same way.
R12. **Cash moves last, once.** A cash move happens only after every model check has passed, in the same instruction, and only between the seats named: deposit request: caller seat to escrow seat through `debit_check`; bootstrap: admin seat to vault seat through `debit_check`; claim: escrow seat to the claimant's seat (credit only); close: one net move (section 6.3). Every other path leaves both vault seats' collateral unchanged except the vault seat's own fills, fees, funding and liquidation.
R13. **Cutoff and the request window.** `vault_close_epoch_v4` refuses `CutoffNotReached` while `now < next_cutoff`. **Requests close at the cutoff:** at or after `next_cutoff` a deposit request, a deposit cancel and a withdrawal request are refused with `VaultRequestWindowClosed` (program-only; claims are never refused, so money owed is always collectable). And the close uses only marks published **at or after** `next_cutoff` and **no later than** `next_cutoff + mark_age` (6.1 step 2), so every request in the epoch was made before the first mark the strike can use, and a late closer cannot pick a mark from long after the cutoff. The price is struck at the instant of the close from such a mark. What this does and does not remove: a request made just before the cutoff no longer benefits from a mark that was already known after it; it can still be wrong-footed by a price move between the last request and the first post-cutoff mark, and the closer chooses which mark of the first `mark_age` (at most 120 s) after the cutoff to use. That residual exposure is bounded by one oracle interval plus `mark_age` and is **not** zero; there is no fair-price claim for the epoch cadence. A close that holds positions can strike only until `next_cutoff + 2 * mark_age`; after that R16 applies, so the close must be sent in the minutes after the cutoff. A guarantee that gets weaker: "a withdrawal request is accepted at any time" now holds only while the window is open (between the cutoff and the close it is refused); the holder retries after the close, and a claim is never blocked.
R14. **Next cutoff.** After a close at time `now`, `next_cutoff = next_cutoff + epoch_seconds * (1 + floor((now - next_cutoff) / epoch_seconds))`: the first boundary strictly after `now`, on the original cadence, with no catch-up. The arithmetic is in i128 (the product with `epoch_seconds` up to 604,800 and a quotient up to 2^63 would not fit i64) and the result must fit i64, else a hard error (never reached with the bounds of R18).
R15. **Empty close.** A close with nothing pending (`pend_dep = 0` and `sum_pwd = 0`) **succeeds without reading any mark**: it strikes `e = vault.equity` as stored, `cash = 0`, and runs the ordinary pass (the model's `seal prev_equity 0`), which advances `epoch` and `next_cutoff` and leaves `equity` unchanged. It is never refused for being empty, so an epoch with a held market whose mark is unusable still completes.
R16. **Impaired close.** If the close is not empty and `seat_equity` cannot be struck (a held market's mark is unusable, older than `mark_age`, published before `next_cutoff` or published later than `next_cutoff + mark_age`): refuse `MarksUnusable` while `now < next_cutoff + impair_grace`; after the grace, strike with `e = 0` and `cash = 0`. This is the model's `seal 0`: every deposit is refunded, every withdrawal returned, nothing paid, `equity = 0`. A close with only withdrawals pending and unusable marks therefore also completes after the grace and returns the shares; no state refuses a close forever.
R17. **Negative or zero equity.** `e = max(0, equity_i128)`. If the equity exceeds `BALANCE_CAP` the close refuses `VaultEquityRange` (never reached with the caps of 2.1).
R18. **Limits.** `vault_set_limits_v4` sets `cap_total`, `cap_holder`, `min_dep`, `floor`, `epoch_seconds`, `impair_grace`, `mark_age`. It refuses `VaultLimitsInvalid` unless `min_dep >= 1`, `floor >= 1`, `cap_total <= 2^40`, `cap_holder <= 2^40`, `3,600 <= epoch_seconds <= 604,800`, `2 * mark_age <= impair_grace <= 604,800`, `1 <= mark_age <= 120`. The grace is at least `2 * mark_age`, the last moment a close may strike (R13), so no closer can force the zero strike of R16 before a mark could be published. It does not move `next_cutoff`. The first four are the model's `config` fields (extension X3). A lower cap does not touch pending or settled amounts; it only changes later requests and the next gate. (model `Vault.empty` fields)
R19. **Table.** A new entry is taken by the first request or allow of an unknown owner and needs a free entry (`holder_count < capacity`), else `VaultFull`. A deposit refused by a model check never takes an entry. The table is scanned in index order and the first free entry is taken. An owner key of all zero is never accepted (`VaultOwnerInvalid`).
R20. **A request must not empty its seat.** A deposit request is refused with `VaultSeatWouldEmpty` if the requester's seat collateral after the debit would be below 1 atom. Reason: a seat with no collateral, no position and no order is swept by `release_empty_seats_v4`, and the holder's claim, which is paid to a seat named at claim time (R4), would then have no open seat of the holder to go to until it opens one. Claims are never lost: if the claimant has voluntarily emptied and released its seat and the seat table is full, `vault_claim_v4` fails with the ordinary seat error and the claim stays in the entry until a seat can be taken. That is a delay, stated here as a weaker guarantee; the claim is not lost and is not evictable.
R21. **Progress of a gated withdrawal.** The withdrawal gate (R10a) can stay shut: positions the bot cannot or will not close keep `cash` low. The progress rule is operational and needs no model change: after a shut gate the admin cancels the vault's resting orders (`vault_cancel_v4` accepts the admin), the bot, a replacement bot key or liquidation flattens the seat, and when the seat is flat and unblocked `cash = equity` (6.1 step 3), so any request set whose value is at most equity opens the gate. Holders retry with smaller amounts at the next epoch; two requests that individually fit may jointly shut the gate (floors of sums), see vectors 14 P6. The gate is all or nothing per epoch: one request larger than the cash returns every withdrawal of its epoch, the small ones too, and the holder of the large one can do that again each epoch while the seat holds positions (`one_withdrawal_larger_than_the_seat_can_give_up_returns_every_withdrawal_of_its_epoch`); a flat seat pays any request set of value at most `e` (`a_flat_vault_pays_every_withdrawal_however_large`). Paying pro rata or in request order would need a model change.

---

## 4. Modes, and who changes what

| Mode | Value | Deposit requests | Withdrawal request, cancel, claim |
| --- | --- | --- | --- |
| closed | 0 | refused (`Closed`) | accepted |
| allowlist | 1 | accepted for entries with `flags` bit 0 | accepted |
| open | 2 | accepted for anyone | accepted |

A fresh vault is closed. `vault_set_mode_v4`, `vault_allow_v4`, `vault_set_bot_v4`, `vault_set_limits_v4`, `vault_init_v4` and `vault_bootstrap_v4` are signed by `exchange.admin` (the admin proof of file 06 3.2) and by nobody else. The bot key, a holder and the vault PDA have no admin power. Gate bit 6 gates `vault_init_v4` and every deposit request only; clearing it never blocks cancel, withdrawal request, close or claim.

---

## 5. Instructions

Account groups as in layout section 5: `X` = exchange (r), root4 (r). `RP` = the seven risk pages (r). `Adm` = the signer equals `exchange.admin` (admin proof). Gate classes follow file 06 3.1 and 3.2: `vault_cancel_deposit_v4`, `vault_request_withdraw_v4`, `vault_close_epoch_v4` and `vault_claim_v4` are class `Exit` (they ignore `core4`, every feature bit and the pause, and run from activation; cancel, withdrawal request and claim list neither Exchange nor Root4). The admin setters (`vault_set_mode_v4`, `vault_allow_v4`, `vault_set_bot_v4`, `vault_set_limits_v4`) read the Exchange only and need no Root4 or gate. `vault_init_v4` and `vault_request_deposit_v4` need `core4` and bit 6, and `vault_bootstrap_v4` needs `core4`. `W` counts writable accounts including the fee payer, which is the signer. "Keys" counts every account key of the transaction including the program. All `W` are far below 37 (measured, local).

| Instruction | Signer | Accounts in order (w = writable) | Arguments (bytes) | Gate | W | Keys |
| --- | --- | --- | --- | --- | --- | --- |
| `vault_init_v4` | `Adm` (s, w) | admin (s, w), exchange (w, sponsor), root4, vault (w, init), ledger (w), sidecar (w), rent vault (w), magic program, system | `epoch_seconds` i64, `impair_grace` i64, `mark_age` i64, `cap_total` u64, `cap_holder` u64, `min_dep` u64, `floor` u64 (56) | bit 6 | 6 | 10 |
| `vault_bootstrap_v4` | `Adm` | admin (s, w), exchange, root4, vault (w), ledger (w), sidecar, funder home page, RP (7) | `funder_seat` u32, `boot_equity` u64, `boot_locked` u64 (20) | none | 3 | 15 |
| `vault_set_mode_v4` | `Adm` | admin (s, w), exchange, vault (w) | `mode` u8 (1) | none | 2 | 4 |
| `vault_allow_v4` | `Adm` | admin (s, w), exchange, vault (w) | `owner` pubkey (32), `allowed` u8 (1): 1 allow, 0 remove the permission | none | 2 | 4 |
| `vault_set_bot_v4` | `Adm` | admin (s, w), exchange, vault (w) | `key` pubkey (32); all zero revokes | none | 2 | 4 |
| `vault_set_limits_v4` | `Adm` | admin (s, w), exchange, vault (w) | `cap_total`, `cap_holder`, `min_dep`, `floor` u64 each, `epoch_seconds`, `impair_grace`, `mark_age` i64 each (56) | none | 2 | 4 |
| `vault_request_deposit_v4` | owner (s, w) | owner (s, w), exchange, root4, vault (w), ledger (w), sidecar, requester home page, RP (7) | `amount` u64, `seat` u32 (12) | bit 6 | 3 | 15 |
| `vault_cancel_deposit_v4` | owner (s, w) | owner (s, w), vault (w) | none | none | 2 | 3 |
| `vault_request_withdraw_v4` | owner (s, w) | owner (s, w), vault (w) | `shares` u64 (8) | none | 2 | 3 |
| `vault_close_epoch_v4` | anyone (s, w) | payer (s, w), exchange, root4, vault (w), ledger (w), sidecar, vault seat home page, RP (7) | none | none | 3 | 15 |
| `vault_claim_v4` | owner (s, w) | owner (s, w), vault (w), ledger (w), sidecar | `seat` u32 (4) | none | 3 | 5 |

Each argument list follows the 8-byte Anchor discriminator. `vault_bootstrap_v4` and `vault_request_deposit_v4` list the home page of the seat being debited (read-only: valuation reads positions, only the ledger is written) and `vault_close_epoch_v4` lists the home page of the vault seat. Home pages are named by the caller; a wrong page is `PageMismatch` (4.3). For `vault_init_v4` the sponsor pays the rent of the Vault account. `vault_init_v4` also: requires the Vault account not to exist; creates it with `mode = 0`, `total = 0`, `seat` and `escrow_seat` from two `take_seat` calls (dependency 1), `capacity = 64`, `share_max = 2^62`, `next_cutoff = now + epoch_seconds`, sidecar bit 1 on the first seat and bit 4 on the second; and refuses `VaultLimitsInvalid` on the bounds of R18. `vault_init_v4` takes no cash.

The bot calls are in the order-flow part. They add no vault state.

**As built** (`crates/engine/src/vault_account.rs` around the model of `crates/engine/src/vault.rs`, `programs/noirwire-orderbook/src/instructions/v4_vault.rs`, tests `crates/engine/tests/vault_account.rs`), where it differs from the table above and from 5.1, 5.2 and 10:

1. Every call is `Gate::NextOnly` and names the exchange, for the layout gate: cancel and withdrawal request list owner (s), exchange, vault (w); claim lists owner (s), exchange, vault (w), ledger (w), root4 and the sidecar, the sidecar writable once the pool is on, where the claim binds the claimant's seat to every group for the wait of file 08 4.2 (`PrincipalUnnamed` when it is named read only then): W 3, or 4 with the pool on, and 7 keys. Gate bit 6 is `vault` (file 06 3.2).
2. The two vault seats are told apart by their owner, the vault address, not by sidecar bits 1 and 4, which no call writes. Every call that moves cash first checks that both seats are open and owned by the vault address (`VaultSeat`), and refuses either seat as a requester or a claimant (`VaultSeat`). Neither seat has a view, so no order-key call reaches them; only `vault_place_v4` and `vault_cancel_v4` act on the trading seat (item 7), and nothing trades the escrow seat.
3. The valuing calls (bootstrap, deposit request, close) take the risk pages of every perp market as their remaining accounts, by rising page number, then, once the pool is on, the sidecar and the pool pages of the seat valued, as `withdraw_v4` does. There is no `sidecar` or home page among the fixed accounts.
4. `vault_init_v4` takes its limits in the order of `vault_set_limits_v4` (`cap_total`, `cap_holder`, `min_dep`, `floor`, `epoch_seconds`, `impair_grace`, `mark_age`), creates the account before it takes the seats, and lists admin (s), exchange (w), root4, vault (w), ledger (w), rent vault (w), magic program.
5. `vault_bootstrap_v4` is signed by the admin and by the owner of `funder_seat` (the operator's seat, which pays), and needs `core4`. While the door is closed it is the only way money enters the vault: every deposit request is refused `VaultClosed`, the operator's included. It moves at most `VAULT_BOOT_EQUITY_MAX` (10 USDC), locked for ever (R5); the operator's working capital waits for the allowlist and goes in as a deposit request. `vault_init_v4`, `vault_bootstrap_v4` and `vault_request_deposit_v4`, the calls that take money in, are refused `ExchangePaused` while the exchange is paused, before any other check of the engine; a cancel, a withdrawal request, a close and a claim never are (`a_pause_refuses_the_bootstrap_and_every_deposit_request_and_no_way_out`).
6. Refusal names: 250 to 264 as file 06 12.3 lists them, and 295 `VaultBotKey`, 296 `VaultModeRefused`. `VaultCutoff` is both the closed request window and a close before the cutoff; `VaultNothingPending` is both nothing to cancel and nothing to claim; `PayeeInvalid` is `NotSeatOwner` or `SeatNotOpen`; `DebitCheckFailed` is the refusal of the withdrawal check itself (`InsufficientCollateral`, `InsufficientMargin`, `ShortfallOutstanding`, `OracleIncident`); `VaultFull` is `VaultTableFull`; `VaultLimitsInvalid` and the equity bound are `VaultOutOfBounds`; marks a close cannot use before the grace ends are `StalePrice`.
7. `vault_place_v4(expires_at i64, client_order_id u64, market_id u8, order)` and `vault_cancel_v4(expires_at i64, client_order_id u64, market_id u8, cancel_all u8, order_seq u64)` are built (file 07 8 has their contract; as built they differ from it as follows). Both are `Gate::NextOnly`. Neither takes `replacement`: there is no order key to rotate. The place is signed by the vault's non-zero bot key (`VaultBotKey` otherwise, `VaultState::trading_seat`), lists bot key (s), vault (r), exchange, root4, ledger (w), market (w), book (w), price feed, tape (w), stats4 (w), market extension (w for a market with one, else r), then the risk pages and the pool as `place_order_v4` does, acts on `vault.seat` with the vault's address as its owner, and runs every step of `place_order_v4`: the market's funding clock settled first, the core switch, the pause and the session for an order that opens risk, gate bit 1 for one that claims a slot, gate bit 4 for one that needs isolated margin, the seat's own margin for every fill, and the house seats' net position moved by its fills. It carries no exits. The cancel is signed by the bot key or by `exchange.admin` (`VaultBotKey` otherwise, `VaultState::cancelling_seat`), lists signer (s), vault (r), exchange, ledger (w), market (w), book (w), price feed, then the vault seat's pool accounts when it names them; `cancel_all` 1 cancels every order of the vault seat on the market (at most 32), 0 cancels `order_seq`, any other byte is `InvalidOrderFlags`; no gate, pause or market state refuses it. Neither writes a view: each returns its 64-byte `OrderResult` as return data. Tests: `only_the_bot_key_trades_the_vault_seat_and_the_admin_may_also_cancel`, `the_bot_trades_the_vault_seat_under_its_margin_and_cannot_move_its_cash`. No call releases a vault seat; a release of empty seats on the next layout must pass over seats the vault address owns (dependency 3).
8. The door (R6): `vault_set_mode_v4` takes 0 closed and 1 allowlist; 2, the open door, is refused `VaultModeRefused` (296), and any other byte `InvalidSettings` (`the_door_is_closed_or_an_allowlist_and_never_opens_to_everyone`).
9. The close's marks (R13, R16): a held market's mark is used only when published from `next_cutoff` to `next_cutoff + mark_age` and no older than `mark_age` at the close, so a close can strike only until `next_cutoff + 2 * mark_age`; after that it is `StalePrice` until the grace ends and then strikes zero. R18's grace is at least `2 * mark_age` so no closer can force a zero strike while a strike is still possible (`a_close_strikes_only_at_a_mark_published_within_mark_age_of_the_cutoff`, `the_impairment_grace_outlasts_every_moment_a_close_may_strike`). A vault holding positions therefore needs its close sent in the minutes after each cutoff, or its epoch's requests are refunded and returned at the grace. Anyone may close, so the closer chooses which marks of that window price the epoch: a holder with a pending deposit can close when the vault seat's equity is lowest in it, one with a pending withdrawal when it is highest. This is by design and bounded: requests end at the cutoff and none is cancelled after it, so the choice is worth at most the vault's net exposure times the price move within `mark_age`, at most `VAULT_MARK_AGE_MAX` 120 s (`the_closer_chooses_among_the_marks_of_the_window_after_the_cutoff_and_no_other`). A lower `mark_age` narrows it.
10. The cash a close may pay (6.1 step 3) is the amount `withdraw_v4` would pass for the vault seat: no `close_guard_bps` add-on is applied, by the close or by any withdrawal.

### 5.1 `vault_request_deposit_v4`, in order

1. The exchange not paused (`ExchangePaused`), gate bit 6, exact accounts and the request window (R13). The seat named by `seat` is open, `owner` equals the signer, and its sidecar row has neither bit 1 nor bit 4 (`PayeeInvalid`, `VaultSeat`).
2. Model checks R1 in the stated order, against a copy of the entry. A new entry is taken only here, after those checks pass, and may fail `VaultFull`. Then the seat must keep at least 1 atom (R20, `VaultSeatWouldEmpty`).
3. `debit_check(seat, amount)`. A failure is `DebitCheckFailed` and nothing is written.
4. Ledger: `seat.collateral -= amount`, `escrow.collateral += amount`. Vault: entry, `pend_dep`, `dep_in`, `holder_count`.

### 5.2 `vault_claim_v4`

The signer must be the entry's owner. The claimant seat named by `seat` must be open, owned by the signer, with neither sidecar bit 1 nor bit 4. Then R4. A seat that is not the signer's is `PayeeInvalid`. The credit never fails for the claimant's balance: `BALANCE_CAP` is checked by the ledger credit and a failure there is a hard error that reverts the transaction.

---

## 6. The close, exactly

`vault_close_epoch_v4` runs these steps in one instruction, in this order. Anyone may call it once `now >= next_cutoff`.

### 6.1 Strike

1. Refuse `NotBootstrapped` if `total = 0`, `CutoffNotReached` if `now < next_cutoff`.
1a. If the close is empty (R15: `pend_dep = 0` and `sum_pwd = 0`), strike `e = vault.equity` as stored and `cash = 0`; skip steps 2 and 3; go to 6.2.
2. Read the vault seat from the ledger and its positions from its home page. Read each held market's risk row. Compute `equity_i128 = seat_equity(vault.seat)` at the stored marks (dependency 6, formula 7.1: `collateral + sum(base * mark + quote - base * (F - checkpoint))`; the escrow seat is never part of it). Every held market must have a usable row with `max(now - mark_age, next_cutoff) <= publish_time <= next_cutoff + mark_age`: no older than `mark_age`, **no older than the cutoff** and no later than `mark_age` after it (R13). If not, R16 applies.
3. `e = max(0, equity_i128)`. **`cash` is computed with the whole debit predicate (dependency 5), not with a simplified margin test:** `cash = 0` if any policy block of `debit_check` applies (the global shortfall flag, an oracle incident in any perp row, a missing or unusable valuation mark); otherwise `cash = max(0, min(collateral, equity_i128 - IM))` where `collateral` is the vault seat's `collateral` (clamped at 0) and `IM` is the rounded-up initial margin of the open positions **and open orders**, exactly the margin `debit_check` requires after a debit (as built no `close_guard_bps` add-on is applied, by this or by any withdrawal). Malformed accounts are still hard errors, not a zero `cash`. `cash` is therefore the amount `debit_check(vault.seat, cash)` would pass. Deposit pricing continues during a global block (only the exits of cash stop): the gate flags of 6.2 use the struck `e` and a zero `cash` shuts the withdrawal gate alone.
4. Pricing is therefore at the instant of the close, from marks no older than `mark_age`, none older than `next_cutoff` and none published later than `mark_age` after it, and the seat's own cash and positions at that same instant. Nothing is read from a book sequence, so nothing needs to be frozen or hashed.

### 6.2 Settle every entry, in one pass

For each in-use entry, in index order, apply R8, R9, R10, R10a, R10b to the entry, with the gate flags computed once from `(T, e, cash, sum_pwd, pend_dep)` before the loop (`sum_pwd` is one pass over the table). Add to the running sums `minted`, `burned`, `refunded`, `priced`, `paid`. Free any entry that is now all zero and not allowed (2.2). Then apply R10c to the vault.

The pass is independent of the order of entries and of who calls (model `seal_perm`, `seal_holder_local`). Requests never close or reorder, so there is no unsettled epoch, no `seal` as a second step, no carried work and no caller that can choose which holder is paid first.

### 6.3 One net cash move

`net = priced - paid` (both from 6.2, signed). If `net > 0`: the vault seat `collateral += net`, the escrow seat `collateral -= net`. If `net < 0`: `debit_check(vault.seat, -net)` must pass (it does, because `cash` of 6.1 was computed with the same predicate and `paid <= cash` when the withdrawal gate is open, and `paid = 0` when it is shut; a vault seat with an unrelated oracle incident has `cash = 0` and so cannot reach this branch), then the vault seat `collateral += net`, the escrow seat `collateral -= net`. If `net = 0` nothing moves. Refunds and payouts stay in the escrow seat as claims until the holder claims them (R4). Total movement is one ledger write pair per close, however many holders there are.

Why this is exact: before the close the escrow seat holds `pend_dep + sum(claim)`. After it holds `sum(claim')`, and `sum(claim') = sum(claim) + refunded + paid`. The escrow seat gives up `priced` (to the vault seat) and receives `paid` (from the vault seat), and `pend_dep = priced + refunded`. So escrow after `= pend_dep + sum(claim) - priced + paid = sum(claim) + refunded + paid` (derived, V3).

### 6.4 Result and log

Set return data to the 48 bytes of the table in 0.1 and write the same six numbers to the program log (`equity` is the struck `e`; the stored `vault.equity` is `e + priced - paid`). `vault.next_cutoff` follows R14.

---

## 7. Money and authority

### 7.1 Cash rows (for 7.2 of the layout)

| Event | Debit | Credit | Meter |
| --- | --- | --- | --- |
| bootstrap | admin seat `collateral` after `debit_check` | vault seat `collateral` | none |
| deposit request | requester `collateral` after `debit_check` | escrow `collateral` | none; `pend_dep += a`, `dep_in += a` |
| cancel deposit | none (stays in escrow) | none | `pend_dep -= a`, `cancelled += a`, entry `claim += a` |
| close, net positive | escrow `collateral` | vault seat `collateral` | none |
| close, net negative | vault seat `collateral` after `debit_check` | escrow `collateral` | none |
| claim | escrow `collateral` | claimant seat `collateral` | none; `collected += c` |

No row changes `CustodyMeter.booked`: the vault never moves money into or out of the exchange; it moves it between two seats of the same exchange. Every row preserves the sum of equity (7.1). The escrow seat's collateral always equals `pend_dep + sum(claim)` (V3); nothing else may credit or debit it (dependency 3).

### 7.2 What the bot key may and may not do

The bot key is `vault.bot_key`. It signs `vault_place_v4` and `vault_cancel_v4` and nothing else.

May: place and cancel orders on `vault.seat`, cross margin, in every market the seat's access allows, including triggers attached to those orders if the order-flow part allows them for the seat. It trades the seat's cash and margin like any trader.

May not: withdraw (`withdraw_v4`, `withdraw_by_key_v4` cannot reach a vault seat, 3); transfer between balances; move isolated cash; change margin mode; enable a shared budget; set, change or add order keys; sign any vault instruction of section 5; change the mode, limits or bot key; touch the escrow seat in any way; act on any seat other than `vault.seat`; or create a view. The call is authenticated against `vault.bot_key` (read from the Vault account, passed read-only), not against order keys, and it requires `vault.bot_key` to be non-zero. Revoking the bot (all-zero key) makes every `vault_place_v4` fail with `VaultBotKey`. `vault_cancel_v4` is accepted from the bot key or from `exchange.admin`, so the admin can always pull the vault's resting orders; the vault's open positions are reduced by a new bot key set by the admin, or by liquidation.

What it can still do, stated plainly: lose the vault seat's money by trading badly, or trade against a colluding account at bad prices. That is the trust in the bot and is bounded only by the seat's own margin and the market limits. It cannot take the money out except through prices.

---

## 8. Overflow and rounding bounds

8.1 Share and cash counters are `u64`. `total <= share_max = 2^62` by the gate of R9 (a close that would pass it refunds instead), and bootstrap requires `locked <= share_max` (R5, a model rule). The candidate deposit amount and the sums of R1 are bounded before acceptance: `amount`, `pend_dep + amount` and the request sums are formed in u128 and checked against the caps (R9 and R1), and `cap_total <= 2^40` bounds `pend_dep` (8.2). Every balance the vault touches is at most `BALANCE_CAP` = 2^62.
8.2 `cap_total <= 2^40` and `cap_holder <= 2^40` at every time (R18). A request is accepted only when `equity + pend_dep + amount <= cap_total`, so `pend_dep <= 2^40` always, even if the cap is lowered later; and `e + pend_dep` fits in `u128` for any `e < 2^64`.
8.3 `e` is at most `BALANCE_CAP` (R17).
8.4 Every product is computed in `u128` and compared or divided there: `pdep * T < 2^64 * 2^62 = 2^126`; `pwd * e < 2^62 * 2^62 = 2^124`; `(shares + pwd + mintRaw) * e < 2^63 * 2^62 = 2^125`, because `shares + pwd + mintRaw <= T + sum of mints <= share_max` when the gate is open and the mint is accepted; `cap_holder * T <= 2^40 * 2^62 = 2^102`; `sum_pwd * e < 2^62 * 2^62 = 2^124`; `pend_dep * T <= 2^40 * 2^62 = 2^102`; `(share_max - T) * e < 2^62 * 2^62 = 2^124`. All are below `2^128`. A `u64` conversion of a quotient is checked: `mintRaw <= pend_dep * T / e` is below `2^64` when the gate is open (it keeps `T + sum of mints <= 2^62`), and `payRaw <= e`. A failed conversion or any counter overflow is a hard error that reverts the transaction.
8.5 The cash ledger counters (`dep_in`, `cancelled`, `refunded`, `priced`, `paid_out`, `collected`) are cumulative; they are updated with checked addition. A refusal because of an overflow cannot arise before 2^64 atoms have moved, which is 1.8e13 USDC; it is a hard error, not a mode.
8.6 The bounds of R18 apply at `vault_init_v4` and at `vault_set_limits_v4`. The model has no bound on its four limits; the stream generator of section 13 keeps them at or below 2^40 and `min_dep`, `floor` at least 1, so the model and the program never differ on them.

---

## 9. Invariants

They hold after every instruction.

- **V1 Shares.** `total = locked + sum over entries of (shares + pwd)`; `locked` never changes after bootstrap; `total <= share_max`. (model `reachable_shares`, `apply_locked`)
- **V2 Pending.** `pend_dep = sum of pdep`; every `pdep` belongs to the epoch now taking requests; after a close every `pdep` and every `pwd` is zero. (model `reachable_pending`, `seal_sum_pdep`, `seal_sum_pwd`)
- **V3 Escrow.** The escrow seat's `collateral = pend_dep + sum of claim`, and `sum of claim + collected = cancelled + refunded + paid_out`, and `dep_in = cancelled + refunded + priced + pend_dep`. (model `reachable_cash_in`, `reachable_cash_out`, `reachable_escrow`)
- **V4 Table.** Owners of in-use entries are distinct and non-zero; `holder_count` equals the number of in-use entries; no in-use entry is all zero with `flags` clear; free entries are all zero.
- **V5 Price.** The price of an epoch is `(T, e)` with `T` the supply before any of its flows and `e` the struck equity; a deposit never mints more value than it paid and a payout never exceeds the value of the shares burned, both at that price; the price per share never falls at a close. (model `settle_mint_le`, `settle_pay_le`, `seal_price_not_lower`)
- **V6 Dust.** A depositor loses less than one share's worth, a withdrawer less than one atom, and all of it stays in the vault seat; equality `seal_dust_identity` holds. (model `seal_dust_bound`, `seal_dust_identity`)
- **V7 Impairment.** With `e = 0` or `e < floor` or a shut gate, every deposit is refunded in full and prices no cash; at `e = 0` nothing is paid and every withdrawal returns whole. A zero-share mint is refunded; a zero-pay withdrawal burns nothing. (model `seal_gate_shut`, `seal_zero_equity`, `seal_zero_mint_refunded`)
- **V8 Caps.** After a close that priced a deposit, `equity <= cap_total`; after a close that priced none, `equity <= e` (the venue's own equity may exceed the cap, and the cap then only stops new deposits). Every holder that minted ends within `cap_holder` at the sealed price. (model `seal_cap_total`, `seal_cap_holder`)
- **V9 Authority.** Only `exchange.admin` changes mode, allow list, bot key, limits; only the owner of an entry moves its requests and claim; the bot key moves nothing but the vault seat's orders; no instruction other than section 5's credits or debits the escrow seat. (dependency 3)
- **V10 Epoch.** `epoch` rises by exactly one at each close and never otherwise; `next_cutoff` rises strictly at each close (R14); a close with a shut withdrawal gate pays nothing, and with an open one `paid <= cash`. After `next_cutoff` and before the close no request, cancel or withdrawal request is accepted (R13), and no close is refused forever (R15, R16).

---

## 10. Refusals and failures

Model refusals (exact names; the executable prints them with the `Vault` prefix removed):

| Name | Raised when | Model `Err` |
| --- | --- | --- |
| `VaultNotBootstrapped` | request or close before bootstrap | `notBootstrapped` |
| `VaultAlreadyBootstrapped` | second bootstrap | `alreadyBootstrapped` |
| `VaultBadBootstrap` | `locked = 0`, `equity = 0`, `equity < floor` or `locked > share_max` | `badBootstrap` |
| `VaultClosed` | deposit in mode closed | `closed` |
| `VaultNotAllowed` | allowlist mode, no allowed entry | `notAllowed` |
| `VaultBelowMin` | `amount = 0` or below `min_dep` | `belowMin` |
| `VaultCapTotal` | total cap at request | `capTotal` |
| `VaultCapHolder` | holder cap at request | `capHolder` |
| `VaultNothingPending` | cancel with `pdep = 0` | `nothingPending` |
| `VaultZeroAmount` | withdrawal of 0 shares | `zeroAmount` |
| `VaultInsufficientShares` | withdrawal over free shares | `insufficientShares` |
| `VaultNothingToClaim` | claim with `claim = 0` | `nothingToClaim` |

Program-only refusals (never produced by the model, and no test stream may rely on them): `VaultFull` (no free table entry), `VaultSeat` (a vault or escrow seat where it is not allowed), `PayeeInvalid` (a seat not open or not owned by the signer), `VaultRequestWindowClosed` (266: a request, cancel or withdrawal request at or after `next_cutoff`), `VaultSeatWouldEmpty` (267: R20), `VaultOwnerInvalid` (268: an all-zero owner in `vault_allow_v4`), `VaultCutoffNotReached`, `VaultMarksUnusable`, `VaultEquityRange`, `VaultLimitsInvalid`, `VaultBotKey` (295: the signer is not `bot_key`, or it is all zero), `VaultModeRefused` (296: the open door in `vault_set_mode_v4`), `DebitCheckFailed`, `FeatureGateClosed`, `PageMismatch`, `ChainIncomplete`, `SchemaUnknown`, `RiskPageMismatch`. A hard error (an `Err` from arithmetic, compute exhaustion or a failed ledger credit) reverts the whole transaction and issues no return data.

A refused instruction leaves every account unchanged (model `apply_refused`).

---

## 11. Worst cases

The read-only column is keys minus writable accounts (the fee payer is writable).

| Instruction | W | Keys | Read-only keys | Work bound |
| --- | --- | --- | --- | --- |
| `vault_init_v4` | 6 | 10 | 4 (root4, magic program, system, program) | two seat takes, one account creation |
| `vault_bootstrap_v4` | 3 | 15 | 12 | one `debit_check` (at most 56 positions of one seat); the funder seat is owned by the signer |
| `vault_set_*`, `vault_allow_v4` | 2 | 4 | 2 | one table scan, 64 owner compares |
| `vault_request_deposit_v4` | 3 | 15 | 12 | one table scan, one `debit_check` (at most 56 positions) |
| `vault_cancel_deposit_v4`, `vault_request_withdraw_v4` | 2 | 3 | 1 | one table scan |
| `vault_close_epoch_v4` | 3 | 15 | 12 | one `seat_equity` and one `seat_initial_margin` (at most 56 positions each) plus the global checks and a second debit walk, two passes over 64 entries, at most 2 u128 multiply-divides per entry |
| `vault_claim_v4` | 3 | 5 | 2 | one table scan |

Keys, derived: close = payer, exchange, root4, vault, ledger, sidecar, home page, 7 risk pages = 14, plus the program = 15. Deposit request and bootstrap have the same 14 plus the program = 15. Init = admin, exchange (sponsor), root4, vault, ledger, sidecar, rent vault, magic program, system = 9, plus the program = 10 (the README rent convention). Claim = owner, vault, ledger, sidecar = 4, plus the program = 5. Admin calls = admin, exchange, vault = 3, plus the program = 4. Cancel and withdrawal request = owner, vault = 2, plus the program = 3. The "accounts read" column counts read-only accounts including the program where it is listed as a key.

**Loaded account data of the close** (derived): ledger 10,485,616 + sidecar 4,415,072 + vault 5,376 + the vault seat's home page + seven risk pages 5,600 + exchange 596 + root4 256. With a 4,400-slot home page (563,328 bytes): 15,475,844 bytes (14.8 MiB). With a page at the maximum 32,768 slots (4,194,432 bytes): 19,106,948 bytes (18.2 MiB). Both are far below the 64 MiB limit (measured, local). The deposit request and the bootstrap load the same accounts. `vault_claim_v4` loads ledger + sidecar + vault = 14,906,064 bytes. The cancel, withdrawal request and admin calls load 5,376 to 5,972 bytes.

**Compute** (estimate, unmeasured): the close is two table passes of 64 entries with at most 2 `u128` multiply-and-divide per entry. If a software 128-bit divide costs 2,000 units (assumed), the passes cost at most 64 * 2 * 2,000 = 256,000 units, plus one valuation walk of at most 56 positions; but that figure covers the holder divisions only. It leaves out the valuation walk, the global checks, the margin walk with open orders and the second `debit_check` walk of 6.3. A **dense measurement is mandatory before the vault opens**: 64 full entries, a 56-position vault seat with resting orders, the global checks and the net debit, on the target rollup. The close must borrow the ledger, sidecar and page data as slices and stream through them: copying seat arrays is not possible within the default 32 KiB heap. The measurement is open point 2; the response if it exceeds 700,000 units is to lower `capacity`, not to change a layout.

**Rent** (derived, `(bytes + 60) * 32`): the Vault account 173,952 lamports. Two seats are two rows of the existing ledger (no new rent).

---

## 12. Model status

The program is tested against `lean/VaultMain.lean`. The model now contains the three extensions the launch needs; this section states what each is in the model as built, what the model covers and what it does not, and what is still unbuilt.

**X1. Withdrawal gate and distributable cash (in the model).** `Op.sealEpoch (equity cash : Nat)` takes the cash; `Vault.pricing v e cash` computes `wgate := decide (v.sumBy Holder.pwd * e / v.total ≤ cash)`; `payRaw π h := if π.wgate then h.pwd * π.e / π.T else 0`. The line protocol is `seal <equity> [<cash>]`; with the cash omitted the executable uses `2^128`, so every vector without a cash holds unchanged. Theorems: `seal_wgate_shut` (a shut gate pays and burns nothing and returns every escrowed share, and the short close returns every withdrawal), `seal_pay_le_cash` (an open gate gives `flow pay <= cash`), `seal_cash_split`, `seal_sum_cash`, `settle_wgate_shut`, `pricing_wgate`. **What the model does not do:** it takes `cash` as an input. It does not derive a mark, does not prove that the cash computed by 6.1 exists, and does not guarantee that a holder is ever redeemed (the gate may stay shut: R21).

**X2. Share ceiling (in the model).** `Vault.shareMax` (default `2^62`) and an optional fifth number on `config`. The deposit gate is `1 ≤ e ∧ floor ≤ e ∧ e + pendDep ≤ capTotal ∧ total ≤ shareMax ∧ pendDep * total ≤ (shareMax - total) * e`. **Bootstrap is a model rule too:** `bootstrap e l` refuses `badBootstrap` when `l = 0 ∨ e = 0 ∨ e < floor ∨ shareMax < l` (only `locked` is compared with the ceiling in the model; the bounds `boot_equity <= VAULT_BOOT_EQUITY_MAX` and `boot_locked >= boot_equity` are program-only, R5). Theorems: `seal_supply_le_max`, `seal_over_max_refunds`, `apply_shareMax`, `reachable_total_le_max`.

**X3. Limits op (in the model).** `Op.limits (capTotal capHolder minDep floor)`: always accepted, sets those four fields, answers `ok`; the floor is kept if the line omits it. Theorems: `Valid.limits`, `limits_keeps`, `limits_holders_unchanged`, `limits_after_seal`. The program's bounds of R18 (`VaultLimitsInvalid`) are program-only: no model stream generates values outside them.

**Not in the model, on purpose (program-only, tested by wrappers).** The request window and the cutoff (R13), the mark rule and the impaired close with its grace (R15, R16), the seat-would-empty rule (R20), `vault_allow_v4` with `allowed = 0` and the zero-owner refusal (the model's `allow` only adds), the entry table and its capacity (`VaultFull`), the seat and escrow ledger moves, authority, the bot key and `debit_check`.

**X4 (only if a hold time is built).** Add `unlock : Nat` to `Holder`, set at mint to `epoch + holdEpochs`, and refuse `requestWithdraw` with `held` while `epoch < unlock`. Add the error `held`. Re-prove `Valid.requestWithdraw` and `withdraw_any_mode` (which then holds only after the hold).

**X5 (only if cancel of a withdrawal is built).** Add `Op.cancelWithdraw (id)`: `pwd := 0`, `shares := shares + pwd`, refuse `nothingPending` if `pwd = 0`. `Valid.cancelWithdraw` is the same shape as `Valid.requestWithdraw` reversed.

**Harness normalisation (not an extension).** The program frees an entry that is all zero and not allowed, and an `allow` makes an entry before any request; the model lists a holder in `ids` forever. The printed holder state omits the allowed flag and the configuration, so the harness compares **allow membership and the configuration (caps, minimum, floor, share ceiling, mode) explicitly**, line by line, in addition to the state line, which is compared after dropping every holder whose four numbers are all zero from both lines. No test stream uses more than 64 distinct holder ids at once. "Exactly the Lean model" is true only of the pure cores: they are proved against the model for any supplied strike and holder permutation; they do not derive a mark, do not show that cash exists and do not guarantee redemption.

**Harness mapping.** Each protocol line is one call of a pure core in the vault module, with no accounts:

| Line | Core call |
| --- | --- |
| `config a b c d [m]` | construct a vault with `cap_total a`, `cap_holder b`, `min_dep c`, `floor d`, `share_max m` (default 2^62), mode closed, `total 0` |
| `limits a b c [d]` | `set_limits` (X3); the floor is kept when `d` is omitted |
| `boot e l` | `bootstrap(e, l)`; the cash move is the caller's, tested separately |
| `mode m`, `allow i` | `set_mode`, `allow` |
| `deposit i a` | `request_deposit(owner_i, a)` returns `Ok` or the model refusal; the debit is the caller's |
| `cancel i`, `withdraw i s`, `claim i` | `cancel_deposit`, `request_withdraw`, `claim` |
| `seal e [cash]` | `close(e, cash)` of 6.2, which returns `(minted, burned, refunded, priced, paid)` |

The instruction wrappers (accounts, signers, ledger moves, marks, time) call these cores; **wrapper tests are required for authority, time and the request window, valuation and `cash`, escrow-seat conservation (V3), checked widths and table capacity** (section 13 tests): the model equivalence says nothing about them.

---

## 13. Tests

1. **Model equivalence.** A Rust test starts `noirwire-vault`, feeds random streams of 200 lines with ids 0..7 (amounts of 0, small and capped values, repeated bootstrap, bootstrap with `locked > share_max`, requests before bootstrap, every mode, `config` with and without a share ceiling, `limits`, `seal` with random equity and cash) to it and to the cores of section 12, and compares both lines of every answer byte for byte after the normalisation above (allow membership and configuration compared explicitly). The test also runs the ten vectors of section 14 as fixed streams.
2. **Instruction tests.** Per instruction: the refusal list of section 10 in the stated order; the account list and writable count of section 5; the exact ledger movement of 7.1; the cross-seat identity V3 after every call; that `deposit_v4`, `withdraw_v4`, `transfer_between_balances_v4`, `inbox_credit_v4` and `fund_insurance_v4` refuse the vault and escrow seats; that a bot-signed call on any seat but the vault seat fails; that a non-admin cannot call any admin instruction.
3. **Epoch tests.** A close before the cutoff fails; a close at exactly the cutoff passes; the next cutoff of R14 for lateness 0, 1 second and 200,000 seconds (vectors 9); a close with a stale mark (or one published before `next_cutoff`) refuses until `impair_grace`, then strikes `seal 0`; an empty close with unusable marks succeeds at once at the stored equity; a withdrawal-only close with unusable marks refuses before and succeeds after the grace; a deposit-only close with unusable marks refuses before and refunds after the grace; a request, cancel or withdrawal request at or after `next_cutoff` is refused (`VaultRequestWindowClosed`) while a claim is accepted; a deposit accepted in the same ledger slot before the close joins it; two callers closing in the same slot: the second fails `CutoffNotReached` (`next_cutoff` moved).
4. **Order independence.** Settle the same table with the entries listed in every rotation; the vault and every entry are identical (model `seal_perm`).
5. **Overflow tests.** The extremes of 8.4 against a `u128` reference: `T = 2^62`, `e = 2^62`, `pdep = 2^40`, `cap_total = 2^40`, `cap_holder = 2^40`.

---

## 14. Worked vectors

Every vector is a protocol stream for `noirwire-vault`; the state lines shown are normalised (a holder whose four numbers are all zero is dropped; the raw model line still lists it). State lines are `state <mode> <total> <locked> <equity> <pending> <epoch> <depIn> <cancelled> <refunded> <priced> <paidOut> <collected>` then `<id>:<shares>:<pdep>:<pwd>:<claim>` for each holder with a non-zero record. The numbers were worked by hand from `Vault.lean` and match the stated results of its proofs (`deposit_order_counterexample`, `dust_is_one_share`); the executable must reproduce them before the program is built against it. Vectors 1 and 2 are the model's own demos.

**V1 Total cap makes the first accepted request win** (model `deposit_order_counterexample`).

```
config 100 1000 10 1                   ok     state 0 0 0 0 0 0 0 0 0 0 0 0
boot 10 1000                           ok     state 0 1000 1000 10 0 0 0 0 0 0 0 0
mode open                              ok     state 2 1000 1000 10 0 0 0 0 0 0 0 0
deposit 1 60                           ok     state 2 1000 1000 10 60 0 60 0 0 0 0 0 1:0:60:0:0
deposit 2 60                           err CapTotal    (100 < 10 + 60 + 60)   state unchanged
```

With the two deposits sent in the other order, holder 2 is accepted and holder 1 refused.

**V2 Rounding stays in the vault** (model `dust_is_one_share`): 1,000 atoms per share.

```
config 100000000000 100000000000 1 1   ok
boot 1000000 1000                      ok     state 0 1000 1000 1000000 0 0 0 0 0 0 0 0
mode open                              ok
deposit 1 1999                         ok     state 2 1000 1000 1000000 1999 0 1999 0 0 0 0 0 1:0:1999:0:0
seal 1000000                           ok 1 0 0 1999 0
                                              state 2 1001 1000 1001999 0 1 1999 0 0 1999 0 0 1:1:0:0:0
```

`mintRaw = 1999 * 1000 / 1000000 = 1`; the 999 atoms of rounding stay in the vault: equity `1,000,000 + 1,999 = 1,001,999`.

**V3 Withdrawal pays at the new price, rounding down.** Continue V2.

```
withdraw 1 1                           ok     state 2 1001 1000 1001999 0 1 1999 0 0 1999 0 0 1:0:0:1:0
seal 1001999                           ok 0 1 0 0 1000
                                              state 2 1000 1000 1000999 0 2 1999 0 0 1999 1000 0 1:0:0:0:1000
claim 1                                ok 1000   state 2 1000 1000 1000999 0 2 1999 0 0 1999 1000 1000
claim 1                                err NothingToClaim
```

`payRaw = 1 * 1001999 / 1001 = 1000` (1,000 * 1,001 = 1,001,000, remainder 999).

**V4 A zero-share mint is refunded and flows through the claim.**

```
config 100000000000 100000000000 1 1   ok
boot 1000000 1000                      ok
mode open                              ok
deposit 1 999                          ok     state 2 1000 1000 1000000 999 0 999 0 0 0 0 0 1:0:999:0:0
seal 1000000                           ok 0 0 999 0 0
                                              state 2 1000 1000 1000000 0 1 999 0 999 0 0 0 1:0:0:0:999
claim 1                                ok 999
```

`mintRaw = 999 * 1000 / 1000000 = 0`, so the whole 999 is refunded. The same claim carries cancelled deposits: `deposit 1 999` then `cancel 1` gives `state 2 1000 1000 1000000 0 0 999 999 0 0 0 0 1:0:0:0:999` (`cancelled = 999`, no seal needed).

**V5 A withdrawal whose payout rounds to zero returns its shares** (the case `E = 1`).

```
config 100000000000 100000000000 1 1   ok
boot 1000000 1000000                   ok
mode open                              ok
deposit 1 10                           ok
seal 1000000                           ok 10 0 0 10 0   state 2 1000010 1000000 1000010 0 1 10 0 0 10 0 0 1:10:0:0:0
withdraw 1 1                           ok     state 2 1000010 1000000 1000010 0 1 10 0 0 10 0 0 1:9:0:1:0
seal 1                                 ok 0 0 0 0 0
                                              state 2 1000010 1000000 1 0 2 10 0 0 10 0 0 1:10:0:0:0
```

`payRaw = 1 * 1 / 1000010 = 0`: nothing burned, nothing paid, the share is back.

**V6 Holder cap at the sealed price.**

```
config 100000000000 100 1 1            ok
boot 1000 1000                         ok
mode open                              ok
deposit 1 60                           ok
seal 1000                              ok 60 0 0 60 0   state 2 1060 1000 1060 0 1 60 0 0 60 0 0 1:60:0:0:0
deposit 1 30                           ok     (holderValue 60 * 1060 / 1060 = 60; 60 + 0 + 30 = 90 <= 100)
seal 2000                              ok 0 0 30 0 0
                                              state 2 1060 1000 2000 0 2 90 0 30 60 0 0 1:60:0:0:30
```

At 2,000 equity `mintRaw = 30 * 1060 / 2000 = 15`, and `(60 + 0 + 15) * 2000 = 150,000 > 100 * 1060 = 106,000`, so the deposit is refunded in full.

**V7 Total cap is all or nothing, on the fresh equity.**

```
config 100 1000 10 1                   ok
boot 10 1000                           ok
mode open                              ok
deposit 1 40                           ok
deposit 2 40                           ok     state 2 1000 1000 10 80 0 80 0 0 0 0 0 1:0:40:0:0 2:0:40:0:0
seal 70                                ok 0 0 80 0 0
                                              state 2 1000 1000 70 0 1 80 0 80 0 0 0 1:0:0:0:40 2:0:0:0:40
```

Each request passed the request-time check (`100 >= 10 + 40` and `100 >= 10 + 80`), but at the seal `70 + 80 = 150 > 100`, so no deposit is priced and both are refunded.

**V8 Modes and the order of refusals.**

```
deposit 1 50000000                     err NotBootstrapped
seal 1                                 err NotBootstrapped
boot 0 5                               err BadBootstrap
boot 5 0                               err BadBootstrap
boot 1000000 1000000                   ok
boot 1000000 1000000                   err AlreadyBootstrapped
deposit 1 50000000                     err Closed
mode allowlist                         ok
deposit 1 50000000                     err NotAllowed
allow 1                                ok
deposit 1 49999999                     err BelowMin
deposit 1 0                            err BelowMin
withdraw 1 1                           err InsufficientShares
withdraw 1 0                           err ZeroAmount
mode closed                            ok
withdraw 1 0                           err ZeroAmount
```

(default config: cap 1,000,000,000, holder cap 400,000,000, minimum deposit 50,000,000, floor 1).

**V9 Withdrawal gate (extension X1).** `cash` is the vault seat's distributable cash.

```
config 100000000000 100000000000 1 1   ok
boot 1000000 1000000                   ok
mode open                              ok
deposit 1 400000                       ok
seal 1000000                           ok 400000 0 0 400000 0   state 2 1400000 1000000 1400000 0 1 400000 0 0 400000 0 0 1:400000:0:0:0
withdraw 1 400000                      ok     state 2 1400000 1000000 1400000 0 1 400000 0 0 400000 0 0 1:0:0:400000:0
seal 1400000 100000                    ok 0 0 0 0 0
                                              state 2 1400000 1000000 1400000 0 2 400000 0 0 400000 0 0 1:400000:0:0:0
withdraw 1 400000                      ok
seal 1400000 400000                    ok 0 400000 0 0 400000
                                              state 2 1000000 1000000 1000000 0 3 400000 0 0 400000 400000 0 1:0:0:0:400000
```

The gate bound is `floor(400000 * 1400000 / 1400000) = 400,000`; `100,000 < 400,000` shuts it, `400,000 <= 400,000` opens it.

**V10 Share ceiling (extension X2).** With `share_max 1100000`, `T = 1,000,000`, `e = 1,000,000`: pending 100,000 satisfies `100000 * 1000000 = 1e11 <= (1100000 - 1000000) * 1000000 = 1e11` and mints 100,000; pending 200,000 gives `2e11 > 1e11`, the gate shuts and the deposit is refunded. As streams (the fifth number on `config` is `share_max`):

```
config 100000000000 100000000000 1 1 1100000   ok
boot 1000000 1100001                           err BadBootstrap   (locked above share_max)
boot 1000000 1000000                           ok
mode open                                      ok
deposit 1 100000                               ok
seal 1000000                                   ok 100000 0 0 100000 0
                                                      state 2 1100000 1000000 1100000 0 1 100000 0 0 100000 0 0 1:100000:0:0:0
```

and, from a fresh vault of the same configuration, `deposit 1 200000` then `seal 1000000` gives `ok 0 0 200000 0 0` and `state 2 1000000 1000000 1000000 0 1 200000 0 200000 0 0 0 1:0:0:0:200000` (the gate is shut, everything refunded).

**Program-only vectors (not model streams).**

P1. Cutoff cadence (R14). `next_cutoff = 1,000,000`, `epoch_seconds = 86,400`. Close at 1,000,000 gives `next_cutoff = 1,086,400`. Close at 1,000,001 gives 1,086,400. Close at 1,200,000 gives `1,000,000 + 86,400 * (1 + floor(200,000 / 86,400)) = 1,000,000 + 86,400 * 3 = 1,259,200`.
P2. Strike. Vault seat: collateral 1,000,000, one position base 10, mark 150,000 atoms per lot, quote -1,400,000, funding index minus checkpoint 3. `equity = 1,000,000 + 10 * 150,000 + (-1,400,000) - 10 * 3 = 1,099,970`. Initial margin 300,000. `cash = max(0, min(1,000,000, 1,099,970 - 300,000)) = 799,970`. With initial margin 700,000: `cash = min(1,000,000, 399,970) = 399,970`. With equity -5 the strike is `e = 0, cash = 0`.
P3. Net move (6.3). V2 then V3 close: epoch 1 has `priced 1,999`, `paid 0`: net +1,999, the vault seat gains 1,999 and the escrow seat falls by 1,999. Epoch 2 has `priced 0`, `paid 1,000`: net -1,000, `debit_check(vault, 1,000)` passes (1,000 <= cash), the vault seat falls by 1,000, the escrow seat rises by 1,000, and holds exactly the claim of 1,000 (V3).
P4. Escrow identity. After V6: escrow collateral `= pend_dep 0 + sum of claim 30 = 30`; `dep_in 90 = cancelled 0 + refunded 30 + priced 60 + pending 0`.
P5. **Cash under a global block (6.1 step 3).** Flat vault seat, collateral 100, equity 100, no orders, `T = 1,000`. Holder withdraws 200 shares: `payRaw = 200 * 100 / 1,000 = 20`. An unrelated perp market has an oracle incident, so `debit_check` refuses every debit. With the simplified `cash = min(100, 100 - 0) = 100` the gate opens (`20 <= 100`), `net = -20` and `debit_check(vault, 20)` fails on every attempt: the close reverts forever and the epoch never completes. With the whole predicate `cash = 0`, the gate `floor(200 * 100 / 1,000) = 20 <= 0` is false, the 200 shares are returned, `net = 0`, the epoch completes and `epoch` rises by 1.
P6. **Gate progress and floors of sums (R21).** `T = 2`, `e = 3` (price 1.5), `cash = 2`, two holders each request 1 share: each alone gives `payRaw = floor(1 * 3 / 2) = 1`, total 2, but the gate tests `floor(2 * 3 / 2) = 3 <= 2`, false, so both are returned; next epoch one holder requests 1: `floor(1 * 3 / 2) = 1 <= 2`, open, paid 1. Second case: cash 100, requests 101 and 1 in one epoch at price 1: `102 <= 100` false, all returned; the holder of 101 re-requests 100: `101 <= 100` false, then 99: `100 <= 100`, open. A flat unblocked vault has `cash = equity`, so any request set of value at most `e` opens the gate.
P7. **Request window and marks (R13).** `next_cutoff = 1,000,000`. A deposit request at 999,990 is accepted; at 1,000,000 it is refused `VaultRequestWindowClosed`; a claim at 1,000,000 is accepted. A held market's mark published at 999,980 is refused at a close at 1,000,100 even though it is within `mark_age = 120`: the mark must satisfy `publish_time >= max(now - mark_age, next_cutoff) = max(999,980, 1,000,000) = 1,000,000`; a mark published at 1,000,050 is accepted. Residual exposure: the price may move between the request at 999,990 and the mark at 1,000,050 (60 seconds), which the epoch cannot remove.
P8. **Empty close and impaired close (R15, R16).** `pend_dep = 0`, `sum_pwd = 0`, stored `equity = 1,000,000`, a held market with an unusable mark: the close succeeds at once with `e = 1,000,000`, `cash = 0`, `epoch + 1`, `next_cutoff` by R14, `equity` unchanged (the old text refused this forever). Withdrawal-only (`sum_pwd = 400`) with unusable marks: refused `MarksUnusable` at `next_cutoff + impair_grace - 1`, strikes `e = 0` at `next_cutoff + impair_grace`, returns all 400 shares, pays nothing. Deposit-only with unusable marks: refused before the grace, all refunded after.
P9. **Seat must not empty (R20).** Requester seat collateral 100: a deposit request of 100 is refused `VaultSeatWouldEmpty`; 99 is accepted and leaves 1. After a close that refunds it, the claim of 99 is collected into the seat; if the holder had released the emptied seat and the seat table is full, the claim waits in the entry (delay, not loss).
P10. **Allow (R6).** `vault_allow_v4(owner = all zero, allowed = 1)` is refused `VaultOwnerInvalid`; `allowed = 0` on an entry with `shares = 5` clears `flags` bit 0 and keeps the entry and the 5 shares; on an otherwise empty entry it frees it and `holder_count` falls by one.

---

## 15. Open points

1. **Withdrawal gate versus pro-rata.** When `cash` is short, all withdrawals are returned (R10a) and holders retry smaller. Pro-rata is more generous but is not in the model and needs a carried remainder. Recommendation: keep the gate; the bot is told to keep cash above the expected withdrawals; revisit only if a real epoch is gated.
2. **Close compute and table size.** The close cost is estimated, not measured (section 11). Recommendation: measure `vault_close_epoch_v4` with 64 full entries and a 56-position vault seat on the target rollup before the vault opens; lower `capacity` if it exceeds 700,000 units.
3. **Mark age at the strike.** 60 seconds is proposed; R18 bounds it to 1 to 120. Too tight and a close is refused until the next oracle publish; too loose and the closer can pick among older marks (R13 residual exposure). Recommendation: set it to twice the oracle publish interval measured on the hosted rollup, and never above 120 seconds.
4. **Impair grace and weekends.** A vault holding a stock position cannot strike while that market is closed, so deposits and withdrawals wait; after 24 hours (`impair_grace`) an impaired close returns everything. Recommendation: launch the vault with crypto markets only; allow stocks in the vault only after the weekend behaviour is observed.
5. **`floor` value.** The model default is 1 atom; a real floor stops deposits from being priced at a collapsed equity. Bootstrap must be at least the floor (R5). Recommendation: bootstrap 1,000,000 atoms and `floor` 100,000 atoms (a tenth of it); the owner chooses and can change the floor later with `vault_set_limits_v4`.
6. **Caps at opening.** The proposed caps (total 1,000 USDC, per holder 400 USDC, minimum 50 USDC) are placeholders for a vault that launches closed; they are settled when it opens and changed by `vault_set_limits_v4` without a layout change.
7. **Opening to everyone (mode 2).** 64 entries can be filled by dust holders and the model never evicts a positive claim or share. Recommendation: keep mode 1 for the pilot; design admission and reclamation (for example a minimum deposit well above dust, or a reclaim of fully empty entries only) before mode 2 is ever set. As built `vault_set_mode_v4` refuses mode 2 (`VaultModeRefused`), so opening to everyone needs a program change.
9. **A close at every cutoff.** A vault that holds positions can strike only in the `2 * mark_age` after each cutoff (R13); a close sent later waits out the grace and returns every request of its epoch. Recommendation: run a close crank that sends `vault_close_epoch_v4` at each cutoff.
8. **Public holder table.** Every holder's shares, pending and claim are readable by anyone. Recommendation: accept for the pilot (a small allowlisted group); a private table would need a separate design.
