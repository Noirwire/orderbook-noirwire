# Lean model of the order book (experimental)

This directory holds a small Lean 4 model of the order book's matching rules and of its
perpetuals margin arithmetic, with machine-checked proofs of the promises a trader relies
on. The rules are proven on the model. The Rust engine is not proven: it is checked
against the model by tests that feed both the same random streams and the same random
seats and fail on the first answer that differs. That is evidence, not proof. Plain Lean
core only, no Mathlib, no other packages.

## Check it

`make lean` from the repository root (Lean v4.36.0, pinned in `lean-toolchain`). It runs
these steps:

1. `lake build` builds the model and checks every proof.
2. `lake env lean Hygiene.lean` fails if any declaration uses an axiom beyond Lean's
   standard three, or if a theorem name cited in a table below is not declared by its full
   name, the namespace its section states followed by the name.
3. `crates/engine/tests/lean_model.rs` sends the engine and the model the same random
   streams of orders and cancels, and fails on the first difference in an order's outcome,
   any fill, any line of the book, or any seat's cash and base.
4. `crates/engine/tests/lean_margin.rs` sends both the same random seats and fails on the
   first difference in equity, initial margin, maintenance margin, or the liquidatable
   answer.
5. `crates/engine/tests/lean_slab.rs` sends the slot pool and the model the same random
   sequences of claims, releases, resolves, grows and setting changes, and fails on the
   first difference in an answer, an error name, a handle, or the pool's counters.
6. `crates/engine/tests/lean_funding_rate.rs` sends the funding rate functions and the
   model the same random settings, skews and steps, extremes included, and fails on the
   first difference in a rate, a refusal, the whole atoms or carry of a step, or the
   hourly rate.
7. `crates/engine/tests/lean_vault.rs` sends the Rust vault share accounting and the
   `noirwire-vault` executable the same random sequences of operations and fails on the
   first difference in a reply or in the state line.
8. `crates/engine/tests/lean_funding_clock.rs`, `lean_shared_fill.rs`, `lean_exit_room.rs`,
   `lean_inbox.rs`, `lean_vault_account.rs`, `lean_migration.rs`, `lean_isolated.rs` and
   `lean_loss.rs` do the same for the funding clock, the shared fill, the exit room, the
   deposit inbox, the vault account, the move to the next layout, isolated margin, and the
   principal with the profit wait and the loss bounds: named vectors for the
   edges the theorems single out, then random sequences, each step sent to the engine and
   to the model's executable, failing on the first difference in an answer, a refusal or
   the state line. What each leaves out is at the top of its file.
9. `crates/engine/tests/lean_perp.rs` settles funding on random seats through a
   withdrawal and liquidates random seats through `liquidate`, and fails on the first
   difference from `noirwire-perp` in a settled quote or checkpoint, a market's total
   claim, the lots a liquidation takes or its penalty per lot.
10. `crates/engine/tests/lean_exit_fire.rs` trades, sets exits, places resting orders that
    carry exits, fills and cancels them and runs passes at moving marks, on the engine and
    on `noirwire-exit-fire`, and fails on the first difference in a seat's lots, a live
    exit's kind, trigger, state, lots closed, lots armed, opening lots counted, size or
    share, a refused set or order, which of an order's exits got a record, the order a
    fill met, or the records a pass fired and the lots they closed.

## Read this first

- **Trust base.** The Lean kernel, and three standard axioms (`propext`,
  `Classical.choice`, `Quot.sound`). No `sorry`, no `native_decide`. `Hygiene.lean` audits
  this for every declaration. It does not check that the prose in this file matches a
  theorem; read the theorem statement for that.
- **The model is not the engine.** The Lean code is a second, smaller implementation of
  the rules. A theorem is about the model. The tests compare the engine with the model on
  random inputs (matching: 4 seats, up to 27 operations, 7 price levels; margin: random
  seats with up to 4 positions). Random testing can miss a case.
- **Unbounded integers.** The model uses unbounded integers. The engine uses fixed-width
  integers and refuses on overflow. Every promise is about the path where nothing
  overflows. The margin test accepts an engine refusal only where the model says an
  intermediate step left `i128` or a needed mark is zero.
- **What is not modelled.** Matching: fees, locked funds, price bands, expiry, fill
  checks, the step limit, book capacity, access lists, post-only, reduce-only. The engine
  test uses a spot market with no fee and limits no stream can reach, so none of these can
  bind there. Perpetuals: the funding index update, settling a whole seat, fees and
  pending-order exposure, position and open-interest caps, closing to flat, the
  liquidation price and its worst-price check, cancelling the target's orders, and the
  liquidator's margin; the insurance split and the payment of a shortfall are modelled
  only apart, as loss bounds in `Loss.lean`. Exits: the retry lane, a pass's budgets,
  partial fills and refused closes, worst prices and bands, the minimum size, expiry,
  orders that fill when placed, and the heap or pool running out of room. Which engine
  module each model covers, and what it leaves, is under "Engine modules and the model".
- **Outside every theorem.** The on-chain program, the price oracle, the Solana runtime,
  who orders the transactions (the model takes the order of operations as given), and the
  custody of funds.

A state is _reachable_ if it is the empty state, or comes from a reachable state by
`place` or by a successful `cancel`. `Reachable.valid` proves every reachable state is
valid: both sides ordered, the book uncrossed, every resting order of positive size with
a sequence number below the counter, no two orders sharing a sequence number, and cash
and base each summing to zero. Most matching promises below are stated for a reachable
state and say nothing about a state reached any other way.

## Promises

Each block says what is promised, what it rules out, which theorems carry it, how the
engine is checked on it, and the one caveat to keep in mind. Rule numbers refer to
[`docs/RULES.md`](../docs/RULES.md).

### Matching and priority

**1. Nobody jumps the queue.**
Orders are served best price first, then earliest arrival, and an order that reaches the
best order of another seat trades with it first.
Rules out: a bot placing a worse-priced or later order and being filled ahead of an
older, better-priced one; a crossing order that is ignored and leaves the book crossed.
Theorems: `reachable_ordered`, `reachable_sequences`, `place_next`, `cancel_next`,
`place_priority`, `place_fills_shape`, `place_first_fill`.
Engine: `lean_model.rs` compares every fill and every line of the book after each
operation.
Caveat: "earliest" means earliest in the order the operations reach the model, which
hands out the sequence numbers itself; who orders the transactions on chain is outside
it. Orders of the taker's own seat in front are skipped by the self-trade rule.

**2. You never trade worse than your limit, and the book never crosses.**
Every fill is at the taker's limit or better, no bid rests at or above an ask, and if any
of an order is left over, nothing at its limit or better is left on the other side.
Rules out: a buyer paying above its stated limit; an order resting while a better
opposite order sits untouched; the sizes of an order not adding up.
Theorems: `reachable_uncrossed`, `place_price_limit`, `place_best_execution`,
`place_size`.
Engine: `lean_model.rs`, as above.
Caveat: fills are at the maker's price by the model's definition, not by a theorem;
`place_price_limit` only bounds them by the limit. Price bands are not modelled.

### Your orders and account versus other seats

**3. Nobody else can shrink or remove your resting order.**
Whatever other seats do, your resting order only gets smaller by what was filled against
it, at your price, or is filled in full; and your cash and base move only by fills you
made as a maker.
Rules out: another seat placing a flood of orders to push your order out, shrink it
silently, or move your account without a fill against you.
Theorems: `place_makers`, `place_own_side`, `trace_own_order`, `trace_maker`.
Engine: `lean_model.rs` compares book and accounts after every single operation; the
many-step theorems themselves are model only.
Caveat: `place_makers` and `trace_own_order` need a reachable state, and
`trace_own_order` and `trace_maker` only cover operations by other seats. Your own trades
can cancel your own orders (see 5).

**4. Only the owner can cancel an order.**
A cancel succeeds only for the seat that owns a resting order with that sequence number,
removes only that order, and moves no money.
Rules out: a seat guessing or copying a sequence number and cancelling someone else's
order; a cancel quietly removing a second order or touching an account.
Theorems: `cancel_owner`, `cancel_keeps`, `cancel_ledger`.
Engine: `lean_model.rs` streams cancels by the owner, by other seats, of orders already
gone, and of numbers never issued, and compares the answer.
Caveat: `cancel_keeps` speaks of orders with a different sequence number; that no two
orders share one is a property of reachable states (promise 1).

### Order lifecycle and cancel

**5. An order ends in exactly one way, and the owner can always take back one that
rests.**
After any number of operations by anyone, an order still rests (smaller by exactly what
was filled), or was filled in full, or its owner took it off the book (by cancelling or by
trading against it) with filled plus removed equal to its size. A number that has left
the book never comes back. Only the taker's own orders are cancelled by self-trade.
Rules out: an order that vanishes without being filled or cancelled by its owner; a
cancelled order reappearing; an owner locked out of an order that rests.
Theorems: `trace_lifecycle`, `seq_never_returns`, `place_self_cancel`,
`trace_can_cancel`, `cancel_resting`.
Engine: per step by `lean_model.rs`; the trace theorems are model only.
Caveat: `trace_can_cancel` and `cancel_resting` are about the model's `cancel`; they do
not say the live engine accepts the cancel in time (step limit, access lists, and
ordering are outside the model). `trace_lifecycle` needs a reachable start.

### Settlement and conservation

**6. Money is conserved and settles exactly.**
Cash sums to zero and total long equals total short in every reachable state. A buyer pays
exactly price times size over its fills and gains exactly the filled size; a seller the
mirror image; each maker seat gets exactly the opposite over the fills it made; a seat in
no fill is untouched.
Rules out: cash or position created or lost in a fill; a maker paid at the wrong price; a
bystander's account changing.
Theorems: `reachable_cash`, `reachable_base`, `place_cash`, `place_base`,
`place_buy_taker`, `place_sell_taker`, `place_buy_maker`, `place_sell_maker`,
`place_bystander`.
Engine: `lean_model.rs` compares every seat's cash and base (available plus locked)
against the starting deposit after each operation.
Caveat: one quote and base pair per seat, no fees, no collateral or position split. The
maker rows need the maker to differ from the taker, which the self-trade rule ensures.

### Fairness

**7. Who you are does not change how you are matched.**
Renaming seats by any one-to-one function, in the book and the accounts, gives the
renamed result of every place and cancel, and keeps a state reachable.
Rules out: a rule in the model that treats a particular seat better, or a result that
depends on a seat's number.
Theorems: `place_rename`, `cancel_rename`, `reachable_rename`.
Engine: model only.
Caveat: seat identity matters only through the self-trade rule (two orders of one seat).
Engine features outside the model, such as blocked seats, access lists and fee tiers, are
not covered.

### Perpetuals money

**8. Funding is zero-sum and settles once.**
Settling a slot at index `F` leaves its claim at `F` unchanged and sets its checkpoint to
`F`; settling again changes nothing; when the bases sum to zero, moving the funding index
leaves the total claim unchanged.
Rules out: funding paid twice by settling twice; funding that creates or destroys money
across a market's positions.
Theorems: `settle_claim`, `settle_checkpoint`, `settle_idempotent`, `sumClaims_shift`,
`funding_zero_sum`, `funding_zero_sum_settled`.
Engine: `lean_perp.rs` opens positions by trades, moves the funding indexes, settles each
seat through a withdrawal and compares every settled quote and checkpoint with `settle`, a
refusal for overflow with a settled quote outside `i64`, and each market's sum of settled
quotes with the model's total claim. The funding update itself is not modelled.
Caveat: zero-sum needs the bases to sum to zero.

**9. Margin behaves sensibly, and a healthy seat cannot be liquidated.**
More collateral never makes a seat less healthy; reducing positions at the same marks
never raises maintenance; meeting initial margin implies being at or above maintenance. A
liquidation reads counted equity: a position on a market whose mark may not act counts its
loss at the edge of its gap in full and its profit as zero. A seat whose counted equity is
at or above maintenance is never liquidatable; a liquidation needs a held position, a
target mark that may act and counted equity strictly below maintenance. No other market's
state can shield a seat: counted equity is never above equity at the marks, a seat below
maintenance at the marks is liquidatable on any market whose mark may act, and adding a
position whose mark may not act never makes a seat harder to liquidate.
Rules out: a liquidator picking off a seat that is healthy, a seat whose target market has
no mark that may act, or a seat that holds nothing on the target market; a stale, closed or
dislocated leg keeping a seat out of liquidation; an unconfirmed profit on such a leg
propping up a losing leg.
Theorems: `initial_implies_maintenance`, `collateral_monotone`,
`collateral_monotone_initial`, `maintenance_reduce`, `holdsPosition_iff`,
`healthy_not_liquidatable`, `unusable_target_blocks`, `canLiquidate_sound`,
`counted_le_equity`, `counted_eq_equity_of_live`, `below_maintenance_liquidatable`,
`unpriced_leg_never_shields`.
Engine: `lean_margin.rs` compares equity, initial margin, maintenance margin and
`is_liquidatable` (with each position's edge) on random seats. The held-position check is
model only.
Caveat: `initial_implies_maintenance` needs `mm_bps <= im_bps` and nonnegative marks on
every position; `holdsPosition_iff` needs a well-formed seat (distinct market ids that fit
the four slots); the counted-equity theorems need nonnegative marks, and
`unpriced_leg_never_shields` a nonnegative maintenance rate on the added position. Which
marks may act and each position's gap are inputs of the model. A wound-down leg is a leg
whose mark may not act and whose gap is zero: the engine counts it at its settlement price,
a loss in full and a profit as zero, whatever its health and the age of its mark, and its
market is never the one liquidated. `lean_margin.rs` compares that branch: it sends
wound-down legs (`Feed::Wound`, settling or healthy, inside their price age or past it) with
a flag on which `MarginMain.lean` keeps the gap at zero instead of raising it to
`MIN_GAP_BPS` (the engine's own tests are in `crates/engine/tests/wind_down.rs`).

**10. A liquidation takes no more than needed, and the penalty is capped.**
A liquidation never takes more than the position, and (unless the minimum-size rule takes
the whole position) never more than requested. Taking `n` lots costs the target exactly
`n` times the penalty in counted equity. When the lots that restore margin are taken, the
target's counted equity reaches maintenance plus the buffer and any fewer lots would not.
The per-lot penalty is at most the full penalty, the target never pays more than its
positive counted equity, and at the restoring size it can pay the full penalty.
Rules out: a liquidator taking more than the position or the request; a target charged
more than it has, or a penalty paid out of profit no mark that may act has confirmed; a
partial liquidation that leaves it still below the line.
Theorems: `liquidationSize_le`, `liquidationSize_le_requested`, `countedEquity_afterTakeover`,
`maintenance_afterTakeover`, `liquidationSize_restores`, `penalty_uncapped_at_restore`,
`penalty_le_full`, `penalty_total_le_equity`, `penalty_zero_of_nonpositive`,
`penalty_full_of_affordable`.
Engine: `lean_perp.rs` liquidates random seats, a stale leg beside the target among
them, through the public `liquidate` and compares the lots taken with `liquidationSize`
and the penalty per lot (the distance of the liquidation price from the mark) with
`penaltyPerLot` of the counted equity shared over the whole position, and a refusal as not
liquidatable with `canLiquidate`. The takeover and restore theorems are model only.
Caveat: the takeover and restore theorems need a well-formed seat and a position settled
to the current funding index on a market whose mark may act; `liquidationSize_restores`
also needs the restoring size to be within the request, within the position, and not cut
by the minimum-size rule.
`penalty_uncapped_at_restore` needs nonnegative marks and rates, and the restoring lots
within the position; it shares the equity over the whole position, as the engine does.

### Exits

**11. An exit fires only once the mark crosses it, at most once a pass, and closes no more
than its order filled.**
A pass fires only exits the mark has crossed, live and in the heap, and none twice. A take
profit and a stop loss that close the same side of one position are never both crossed at
one mark, so the exits one pass fires on one side of one position are all of one kind. An
exit that rides an order has closed, and arms, no more than its share of the lots that
order's fills opened, and stays in the heap only while it is owed more.
Rules out: an exit firing before its trigger; one exit closing twice in one pass; a take
profit and a stop loss of one position both closing it at one mark; an exit closing lots
its order never filled.
Theorems: `pass_fires_crossed`, `pass_never_twice`, `take_profit_and_stop_never_both_crossed`,
`pass_one_kind_per_position`, `sides_hold`, `lots_hold`, `armed_within_filled`.
Engine: `lean_exit_fire.rs` runs random trades, sets, orders carrying exits, fills, cancels
and passes on one market and compares every seat's lots and live exits after each step,
and each answer, with `noirwire-exit-fire`.
Caveat: the engine gives a stop loss no priority over a take profit. What keeps them apart
is the rule a set or an order's exits must pass, every take profit of a long above every
stop loss and of a short below, which `sides_hold` proves holds over every exit in every
reachable state. Across positions a pass takes the deepest crossing first, then the oldest
exit. `pass_never_twice` is within one pass: an exit parked or tried again may fire in a
later pass. The model assumes every close fills in full and leaves out the retry lane and
the pass's budgets; the engine test runs where none of these binds.

## Theorem index

Every theorem the promises above rest on, with the rule it supports. Each section states the
namespace its names are in, and the build checks that each name in the first column is
declared by its full name, that namespace, a dot and the name; a declaration elsewhere that
only ends with the name does not count.

Names in this section are in `NoirWire`.

| Theorem                                             | Promise                                                                                                                                                                                                                                                                                                                                       | Rule                             |
| --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------- |
| `reachable_ordered`                                 | in every reachable state each side of the book is best price first, then lowest sequence                                                                                                                                                                                                                                                      | [4](../docs/RULES.md#4-matching) |
| `reachable_uncrossed`                               | in every reachable state no bid is priced at or above any ask                                                                                                                                                                                                                                                                                 | [4](../docs/RULES.md#4-matching) |
| `reachable_sequences`, `place_next`, `cancel_next`  | every placed order takes the next sequence number and a cancel takes none; resting orders have positive size, sequence numbers below the counter, and no two share one                                                                                                                                                                        | [4](../docs/RULES.md#4-matching) |
| `reachable_cash`, `reachable_base`                  | in every reachable state cash sums to zero and total long equals total short                                                                                                                                                                                                                                                                  | [4](../docs/RULES.md#4-matching) |
| `place_size`                                        | filled + rested + cancelled = order size                                                                                                                                                                                                                                                                                                      | [4](../docs/RULES.md#4-matching) |
| `place_price_limit`                                 | every fill is at the taker's limit or better                                                                                                                                                                                                                                                                                                  | [4](../docs/RULES.md#4-matching) |
| `place_priority`                                    | in a reachable state, every maker that was hit is served no later than every other order that is not the taker's own and was not hit                                                                                                                                                                                                          | [4](../docs/RULES.md#4-matching) |
| `place_fills_shape`                                 | fills take the makers in book order, all in full but at most the last                                                                                                                                                                                                                                                                         | [4](../docs/RULES.md#4-matching) |
| `place_best_execution`                              | in a reachable state, if any of the order is left over, no order left on the opposite side is at the taker's limit or better                                                                                                                                                                                                                  | [4](../docs/RULES.md#4-matching) |
| `place_makers`                                      | in a reachable state, no resting order of another seat disappears or shrinks except by being filled: the size filled against it plus the size left under its sequence number is its size                                                                                                                                                      | [4](../docs/RULES.md#4-matching) |
| `place_self_cancel`                                 | only the taker's own resting orders are cancelled by self-trade, and each of them either still rests or was cancelled                                                                                                                                                                                                                         | [4](../docs/RULES.md#4-matching) |
| `place_own_side`                                    | the taker's own side changes only by the one new order, with this order's sequence number, if something rests                                                                                                                                                                                                                                 | [4](../docs/RULES.md#4-matching) |
| `place_cash`, `place_base`                          | fills move cash and base between seats; neither total changes                                                                                                                                                                                                                                                                                 | [4](../docs/RULES.md#4-matching) |
| `place_buy_taker`, `place_sell_taker`               | a buyer pays (a seller receives) exactly price times size over its fills, and its base moves by exactly the filled size                                                                                                                                                                                                                       | [4](../docs/RULES.md#4-matching) |
| `place_buy_maker`, `place_sell_maker`               | each maker seat gets exactly the opposite of what the taker got, over the fills that seat made                                                                                                                                                                                                                                                | [4](../docs/RULES.md#4-matching) |
| `place_bystander`                                   | a seat that is neither the taker nor the maker of any fill keeps exactly its cash and base                                                                                                                                                                                                                                                    | [4](../docs/RULES.md#4-matching) |
| `cancel_owner`                                      | only the seat that placed an order can cancel it                                                                                                                                                                                                                                                                                              | [4](../docs/RULES.md#4-matching) |
| `cancel_keeps`, `cancel_ledger`                     | a cancel removes that one order and touches no other order and no account                                                                                                                                                                                                                                                                     | [4](../docs/RULES.md#4-matching) |
| `place_rename`, `cancel_rename`, `reachable_rename` | who you are never changes how an order matches or settles, only which seat owns which order does (through the self-trade rule): renaming seats by any one-to-one function, in the book and the accounts, gives the renamed result of every place and cancel, and keeps a state reachable                                                      | [4](../docs/RULES.md#4-matching) |
| `trace_own_order`                                   | whatever any number of other seats do, a resting order still rests at its price, smaller by exactly what was filled against it, or was filled in full                                                                                                                                                                                         | [4](../docs/RULES.md#4-matching) |
| `trace_maker`                                       | whatever any number of other seats do, a seat's cash and base move only by the fills it made as maker, at their prices                                                                                                                                                                                                                        | [4](../docs/RULES.md#4-matching) |
| `trace_lifecycle`                                   | after any trace, by anyone including the order's owner, a resting order ends in exactly one way: still resting, smaller by exactly what was filled against it; or filled in full and gone; or taken off the book by its owner (a cancel, or the owner's own trade against it) with filled plus the size it had when it went equal to its size | [4](../docs/RULES.md#4-matching) |
| `seq_never_returns`                                 | a sequence number that has been issued and is not resting never rests again, whatever anyone does                                                                                                                                                                                                                                             | [4](../docs/RULES.md#4-matching) |
| `trace_can_cancel`, `cancel_resting`                | cancel availability in the model: while an order rests, after any trace, `cancel` by its owner returns a new state; this does not say the live engine includes the cancel                                                                                                                                                                     | [4](../docs/RULES.md#4-matching) |
| `place_first_fill`                                  | in a reachable state, an order of positive size whose limit reaches the best order of another seat, with only its own orders in front of that one, fills first against that order, at its price, for the smaller of its size and that order's size; the order keeps the rest under its sequence number, or is gone if it was filled in full   | [4](../docs/RULES.md#4-matching) |

`place_priority`, `place_best_execution` and `place_makers` together say an order
trades against every crossing maker it can reach, and nothing else leaves the book.
The ordering, uncrossing and conservation lemmas (`place_ordered`, `cancel_ordered`,
`place_uncrossed`, `cancel_uncrossed`) are what `Reachable.valid` is built from.

The accounts are a single quote and base pair per seat, with no fees and no collateral
or position quote split: the settlement rows speak of that pair only.

### Perpetuals money (`Perp.lean`)

Names in this section are in `NoirWire.Perp`.

Pure functions over unbounded integers, with the engine's public `equity`,
`initial_margin`, `maintenance_margin` and `is_liquidatable` checked against them by
`crates/engine/tests/lean_margin.rs`. The engine fails on overflow where the model does
not, so every promise is about the successful, non-overflowing path. A position carries
its market id and is looked up by it, as the engine looks a slot up by its tag; a seat is
well formed (`Seat.Wf`) when its market ids are distinct and fit the engine's four slots.
A liquidation reads counted equity: whether each market's mark may act (`live`) and the
gap each position is counted across (`Mkt.gapBps`) are inputs, and `MarginMain.lean`
takes the gap at no less than `MIN_GAP_BPS`, and at zero on a wound-down market, as the
engine does. `crates/engine/tests/lean_perp.rs` checks the engine's funding settlement,
liquidation size and penalty per lot against `PerpMain.lean` through the engine's public
calls; the engine's `lots_that_restore_margin` is private, so the restoring lots are
compared only through the size a liquidation takes.

| Theorem                                                                                                   | Promise                                                                                                                                                                                 | Rule                                     |
| --------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------- |
| `settle_claim`, `settle_checkpoint`, `settle_idempotent`                                                  | settling a slot at index `F` leaves its claim at `F` unchanged, sets its checkpoint to `F`, and a second settling at `F` changes nothing                                                | [7](../docs/RULES.md#7-funding)          |
| `sumClaims_shift`, `funding_zero_sum`, `funding_zero_sum_settled`                                         | when the bases sum to zero, moving the funding index leaves the total claim unchanged, settled or not                                                                                   | [7](../docs/RULES.md#7-funding)          |
| `initial_implies_maintenance`                                                                             | a seat that meets initial margin is not below maintenance, when every position has `mm_bps <= im_bps` and nonnegative marks                                                             | [6](../docs/RULES.md#6-perpetuals-money) |
| `collateral_monotone`, `collateral_monotone_initial`                                                      | more collateral never turns a healthy seat unhealthy or one meeting initial margin into one that does not                                                                               | [6](../docs/RULES.md#6-perpetuals-money) |
| `maintenance_reduce`                                                                                      | reducing every position's size at the same marks never raises the maintenance requirement                                                                                               | [6](../docs/RULES.md#6-perpetuals-money) |
| `holdsPosition_iff`                                                                                       | on a well-formed seat, a position is found by market id, wherever it sits in the list                                                                                                   | [6](../docs/RULES.md#6-perpetuals-money) |
| `healthy_not_liquidatable`                                                                                | a seat whose counted equity is at or above maintenance is never liquidatable                                                                                                            | [8](../docs/RULES.md#8-liquidation)      |
| `unusable_target_blocks`                                                                                  | a target market whose mark may not act blocks liquidation                                                                                                                               | [8](../docs/RULES.md#8-liquidation)      |
| `canLiquidate_sound`                                                                                      | a target that can be liquidated holds a nonzero position on the market whose mark may act, and its counted equity is strictly below maintenance                                         | [8](../docs/RULES.md#8-liquidation)      |
| `counted_le_equity`, `counted_eq_equity_of_live`                                                          | counted equity is never above equity at the marks, and is equity where every market the seat holds lots on may act                                                                      | [8](../docs/RULES.md#8-liquidation)      |
| `below_maintenance_liquidatable`                                                                          | a seat below maintenance at the marks is liquidatable on any market whose mark may act, whatever the state of every other market                                                        | [8](../docs/RULES.md#8-liquidation)      |
| `unpriced_leg_never_shields`                                                                              | adding a position on a market whose mark may not act never makes a seat harder to liquidate                                                                                             | [8](../docs/RULES.md#8-liquidation)      |
| `liquidationSize_le`, `liquidationSize_le_requested`                                                      | a liquidation never takes more than the position, and, unless the minimum-size rule takes the whole position, never more than requested                                                 | [8](../docs/RULES.md#8-liquidation)      |
| `countedEquity_afterTakeover`, `maintenance_afterTakeover`                                                | taking `n` lots at the liquidation price costs the target `n` times the penalty in counted equity and lowers maintenance by `n` times `mark * mm_bps`                                   | [8](../docs/RULES.md#8-liquidation)      |
| `liquidationSize_restores`                                                                                | when the lots that restore margin are the size taken, taking them at the full penalty brings counted equity to maintenance plus the buffer, and fewer do not                            | [8](../docs/RULES.md#8-liquidation)      |
| `penalty_uncapped_at_restore`                                                                             | at that size the target's counted equity pays the full penalty on every lot, so the cap does not bind                                                                                   | [8](../docs/RULES.md#8-liquidation)      |
| `penalty_le_full`, `penalty_total_le_equity`, `penalty_zero_of_nonpositive`, `penalty_full_of_affordable` | the penalty per lot is at most the full penalty, the target never pays more than its positive equity, a target with none pays nothing, and one that can afford the full penalty pays it | [8](../docs/RULES.md#8-liquidation)      |

### Slot pool (`Slab.lean`, `SlabProofs.lean`)

Names in this section are in `NoirWire.Slab`.

A pool of fixed-size slots handed out one at a time, with a free list of released slots,
a generation per slot that rises on every release, a live count and a limit per kind, and
a reserve of slots only a privileged claim may take. A generation cannot pass `maxGen`
(fixed when the pool is created; `u32::MAX` in the engine): releasing a slot already at
`maxGen` retires it, off the free list for good, and the pool's `bump`, free list and free
head do not change. A refused operation returns the pool unchanged. The theorems are
stated for a reachable pool: the empty pool, or the result of any operation (`apply`) on
a reachable pool. `lake build` builds `noirwire-slab`, which runs the model one operation
per line (protocol at the top of `SlabMain.lean`); `lean_slab.rs` drives the Rust pool and
the model with the same sequences. To reach retirement without four billion releases, the
test starts the model with a small `maxgen` and shifts the Rust pool's slot generations by
`u32::MAX - maxgen`. The model's errors are the engine's without the `Pool` prefix
(`KindLimit`, `Full`, `ReserveOnly`, `StaleHandle`, `Capacity`); the model's `Capacity` is
only a grow below the current capacity.

| Theorem                                   | Promise                                                                                                                                                                 |
| ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `reachable_accounting`                    | live slots of all kinds, the free list length and the retired slots equal the slots handed out, and those never exceed the capacity                                     |
| `reachable_free_list`                     | the free list follows its links from the head, visits only free slots, repeats no index, and visits every free slot                                                     |
| `free_list_not_retired`                   | the free list never contains a retired slot                                                                                                                             |
| `reachable_gen_le`                        | no slot's generation exceeds `maxGen`                                                                                                                                   |
| `release_retires`                         | releasing a slot at `maxGen` retires it and leaves `bump`, the free head and the free list length unchanged                                                             |
| `retired_stays`, `retired_never_resolves` | a retired slot stays retired at its generation, never becomes live again, and no handle to it resolves, whatever operations follow                                      |
| `reachable_counts`                        | each kind's stored live count is the number of slots that are live for that kind                                                                                        |
| `claim_limit`                             | after a successful claim, the kind's live count is within its limit                                                                                                     |
| `claim_fresh`                             | a claim returns a slot that was not live, with the claimed kind and the slot's generation; it resolves afterwards; other slots keep tag and generation                  |
| `release_others`                          | a release leaves every other slot exactly as it was                                                                                                                     |
| `apply_generation`, `run_gen_mono`        | no operation, and no sequence of them, lowers a slot's generation                                                                                                       |
| `released_never_resolves`                 | on a reachable pool, a handle that was released never resolves again, whatever operations follow (the slot is raised past it or retired)                                |
| `resolve_kind`                            | a handle that resolves does not resolve as any other kind                                                                                                               |
| `reserve_blocks`, `privileged_succeeds`   | with available slots at or below the reserve every unprivileged claim is refused; a privileged claim succeeds while a slot is available and the kind is under its limit |
| `refused_unchanged`                       | a refused operation returns the pool it was given                                                                                                                       |

### Funding rate rule (`FundingRate.lean`)

Names in this section are in `NoirWire.FundingRate`.

The rate per eight hours is `clamp(m * (I + S_max * clamp(skew / scale, -1, 1)), -cap, cap)`
in micro-basis-points (1,000,000 is one basis point of the mark), charged in hourly steps
of one eighth. `skew` is the signed net position of users in quote atoms (house seats
excluded), positive when they are net long; a positive rate means longs pay shorts. While
a session is closed only `m * I` applies. The model evaluates the rate as one fraction
and divides once, toward zero, so the rate is never larger in magnitude than the exact
value, then clamps. `noirwire-funding-rate` runs the model one query per line (protocol
at the top of `FundingRateMain.lean`); `lean_funding_rate.rs` sends it and the Rust
functions the same random settings and skews, with every width at its extreme, and fails
on the first difference. The Rust rate saturates at the cap where the numerator would pass
`i128`, which the model, with unbounded integers, gives as the cap too; the Rust step is
refused when the whole atoms do not fit `i64`, which the test allows only when the model's
do not.

The hourly step moves the funding index, as the engine's funding already does, by whole
atoms per lot with a carry in 1/65,536 atom: `mark * rate / (10^6 * 10^4 * 8)` in carry
units, rounded toward zero, added to the carry; the whole atoms of the total go to the
index and the rest stays as the carry. Rounding toward zero never makes a payer pay more
than the exact rate. Funding is paid between seats through one shared index, so what the
venue collects and pays out is the same amount by construction; the cut-off remainder is
not paid to anyone, it stays in the carry and is charged later.

| Theorem                                                                     | Promise                                                                                                                                                                                                         |
| --------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `rateValue_bounded`, `rate_bounded`                                         | the rate is always within the cap, for any skew, any settings, open or closed                                                                                                                                   |
| `rate_zero_scale`                                                           | a zero scale is refused                                                                                                                                                                                         |
| `rateValue_mono`, `numer_mono`, `saturate_mono`                             | the rate never falls as the users' net long position rises                                                                                                                                                      |
| `rateValue_zero_skew`                                                       | with a balanced book the rate is the multiplier times the base rate, rounded toward zero, clamped to the cap                                                                                                    |
| `saturate_inside`, `saturate_iff`, `saturate_high`, `saturate_low`          | the imbalance term equals the skew exactly when the skew is within the scale, and is the scale or minus the scale from there outwards                                                                           |
| `rateValue_saturates_high`, `rateValue_saturates_low`                       | at or beyond the scale in either direction the rate no longer changes                                                                                                                                           |
| `rateValue_closed`, `rateValue_closed_eq_open_zero`                         | while a session is closed the rate ignores the skew and equals the open rate at zero skew                                                                                                                       |
| `hourly_times_eight_le`, `hourly_sign`, `hourly_sign_neg`, `hourly_bounded` | eight hourly steps never charge more than the rate per eight hours in magnitude, keep its sign, and stay within the cap                                                                                         |
| `stepCarry_le`, `tdiv_mul_natAbs_le`, `stepCarry_sign`                      | the index step times its divisor never exceeds the exact figure in magnitude, and a positive rate never moves the index down, a negative one never up                                                           |
| `indexStep_conserves`, `indexStep_carry_lt`                                 | a step loses and creates nothing (whole atoms times 65,536 plus the new carry equal the exact step plus the old carry), and the carry stays below one atom                                                      |
| `indexStep_le`                                                              | a step from an empty carry moves the index by at most the exact amount                                                                                                                                          |
| `totalPayment_eq`, `totalPayment_zero`                                      | every seat settles against the same index movement, so when the bases in a market sum to zero (equal user longs and shorts and no house position, or users and house together) the payments sum to exactly zero |

### Deposit vault shares (`Vault.lean`, `VaultProofs.lean`, `VaultPromises.lean`)

Names in this section are in `NoirWire.Vault`.

Integer model of a pooled USDC vault. Holders make requests during an epoch (deposit cash,
cancel a pending deposit, escrow shares to withdraw); `sealEpoch` then prices the whole
epoch once, at the trusted equity `e` the venue reports and the supply `T` before any flow.
A deposit mints `floor(d * T / e)` shares and a withdrawal pays `floor(w * e / T)` atoms,
so every remainder stays in the vault. The cash requested in the same epoch is not part of
`e`. A deposit that would mint no shares is refunded in full; a withdrawal that would pay
no cash gets its shares back. At zero or impaired equity (below a floor), or when the
epoch's deposits would pass the total cap, or would take the share supply past a ceiling
`shareMax`, no deposit is priced and all are refunded. The seal is also given the cash the
venue can release: when the epoch's withdrawals, priced together, would pay more than that
cash, every withdrawal of the epoch is returned unpaid (all or nothing) while deposits are
still priced. A `limits` operation changes the caps, the minimum deposit and the floor
between epochs without touching any holder. Exits are never refused by mode. A refused operation leaves the vault unchanged. The shares of a `locked` minimum,
minted at bootstrap to a dead holder, are in the supply and can never be redeemed.
`lake build` builds `noirwire-vault`, which runs the model one operation per line (protocol
at the top of `VaultMain.lean`); `crates/engine/tests/lean_vault.rs` drives it and the Rust
vault (`crates/engine/src/vault.rs`) with the same random operations and compares every
reply and state line.

Stronger statements that are false, and what is proven instead:

- **"The order of the requests of an epoch never matters."** False when a cap binds: with a
  total cap of 100, equity 10 and two deposits of 60, whichever arrives first is accepted
  and the other refused, so the two orders end with different holders pending
  (`deposit_order_counterexample`). Proven: the sealed price and each holder's result depend
  on the holder's own record and the epoch's totals only (`seal_holder_local`, `seal_perm`),
  and two accepted deposit requests from different holders commute (`deposit_commute`).
- **"The supply never exceeds `shareMax`."** False if a bootstrap may mint any number of
  locked shares: with `shareMax` 10, `boot 1 100` would start the vault at a supply of 100.
  Proven for the model where a bootstrap with `locked > shareMax` is refused
  (`BadBootstrap`): the supply stays within the ceiling in every reachable vault
  (`reachable_total_le_max`).
- **"Rounding costs at most one atom per holder."** False for deposits when a share is worth
  more than one atom: at 1,000 atoms per share a deposit of 1,999 atoms mints one share and
  999 atoms of value stay in the vault (`dust_is_one_share`). Proven: a depositor loses
  less than one share's value and a withdrawer less than one atom (`seal_holder_rounding`),
  all of it ends in the vault (`seal_dust_identity`).
- **"A deposit of at least the minimum always mints."** False without a bound on the
  equity: it mints exactly when `e <= d * T`. Proven: it mints whenever
  `e <= minDeposit * locked` (and the holder cap allows), and one atom more equity than that
  with only the locked shares outstanding mints nothing (`seal_mints_within_bound`,
  `mint_bound_tight`). A zero mint is never a loss: the deposit is refunded.
- **"The vault's equity never exceeds the total cap."** False when the venue's own equity
  mark `e` exceeds it. Proven: a seal that prices any deposit leaves equity within the cap,
  and one that prices none leaves it at most `e` (`seal_cap_total`). The cap is applied to
  the whole epoch, all or nothing, because capping deposit by deposit would make the result
  depend on the order.

| Theorem                                                                                   | Promise                                                                                                                                                                                                                                            |
| ----------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Reachable.valid`, `bootstrap_sets`                                                       | every reachable vault satisfies the invariant (distinct holders, sums as below); a bootstrap sets the supply and the locked minimum to the same positive number                                                                                    |
| `reachable_shares`, `reachable_locked_le`, `apply_locked`                                 | free shares plus escrowed shares plus the locked minimum equal the total shares; the locked minimum never exceeds the supply and no operation changes it once set                                                                                  |
| `reachable_cash_in`, `reachable_cash_out`, `reachable_pending`                            | cash in equals cancelled plus refunded plus priced plus still pending; cash owed to holders plus cash collected equals cancelled plus refunded plus paid out; pending is the sum of the holders'                                                   |
| `reachable_escrow`                                                                        | the cash the vault holds for holders (pending deposits and unpaid claims) is what came in, less what was priced into equity and collected, plus what was paid out of equity                                                                        |
| `seal_pay_le`, `seal_cash_split`, `seal_equity`, `seal_supply`                            | payouts never exceed the equity the epoch was priced at; refunds plus priced cash equal the pending deposits; the new equity is `e` plus priced cash less payouts; the new supply is old plus minted less burned                                   |
| `settle_mint_le`, `settle_pay_le`                                                         | no holder gains from rounding: minted shares are worth at most the cash priced, and cash paid is at most the value of the shares burned, both at the sealed price                                                                                  |
| `settle_mint_dust`, `settle_pay_dust`, `seal_holder_rounding`                             | a depositor loses less than one share's value and a withdrawer less than one atom                                                                                                                                                                  |
| `seal_dust_bound`, `seal_dust_identity`, `seal_price_not_lower`                           | the total rounding is at most one share per depositor and one atom per withdrawer, it equals exactly what the vault gains, and the price per share never falls at a seal                                                                           |
| `seal_zero_mint_refunded`, `mint_positive_iff`                                            | a deposit that mints nothing is refunded in full and prices no cash; a deposit mints a share exactly when `e <= d * T`                                                                                                                             |
| `seal_mints_within_bound`, `mint_bound_tight`, `deposit_loss_le_mindep`                   | with the locked minimum, a minimum deposit mints whenever `e <= minDeposit * locked` and not above it; inside the bound a deposit loses less than the minimum deposit in atoms to rounding                                                         |
| `seal_holder_local`, `seal_perm`                                                          | the sealed result of a holder depends only on that holder's record and the epoch's price, and listing the holders in another order gives the same vault                                                                                            |
| `deposit_commute`, `deposit_order_counterexample`                                         | two accepted deposit requests from different holders give the same vault in either order; which requests are accepted can depend on the order when a cap binds                                                                                     |
| `pricing_price`, `pricing_gate`, `pricing_congr`, `apply_price_keep`                      | the price of an epoch is the supply and the reported equity only; requests, cancels and claims never move either; pending cash enters only through the all-or-nothing total cap gate                                                               |
| `withdraw_any_mode`                                                                       | a withdrawal request of shares the holder has is accepted in every mode, closed included                                                                                                                                                           |
| `deposit_refused_closed`, `deposit_refused_not_allowed`                                   | deposits are refused when the vault is closed and for non-members in allowlist mode                                                                                                                                                                |
| `seal_cap_total`, `seal_cap_holder`                                                       | after a seal that priced a deposit, equity is within the total cap, and a holder who minted ends within the holder cap at the sealed price                                                                                                         |
| `seal_gate_shut`, `pricing_gate_shut`, `seal_zero_equity`                                 | at zero or impaired equity every deposit is refunded; at zero equity nothing is paid and withdrawers get their escrowed shares back whole                                                                                                          |
| `apply_refused`                                                                           | a refused operation returns the vault it was given                                                                                                                                                                                                 |
| `seal_pay_le_cash`                                                                        | the cash paid at a seal never exceeds the cash the seal was given                                                                                                                                                                                  |
| `seal_wgate_shut`, `withdraw_returned`, `settle_minted_wgate_indep`                       | when the withdrawals do not fit in the cash, nothing is burned or paid, every escrowed share goes back to its holder (a holder with no deposit pending ends with the shares and claim it had before the request), and deposits are priced as usual |
| `reachable_total_le_max`, `seal_supply_le_max`, `seal_over_max_refunds`, `apply_shareMax` | the share supply never exceeds `shareMax` in any reachable vault; a seal whose deposits would pass it prices none and refunds all                                                                                                                  |
| `limits_keeps`, `limits_holders_unchanged`, `limits_after_seal`                           | a limits change is always accepted and leaves every holder's shares and claim, the supply, the equity (the share price) and the ceiling as they were                                                                                               |
| `apply_conserves`                                                                         | after any operation, accepted or refused, the cash identities hold: in, cancelled, refunded, priced and pending; owed and collected; and the escrow total                                                                                          |

Gaps against the draft records in `docs/NEXT-LAYOUT.md` (3.16, 3.17): the model needs
a holder with a deposit and a withdrawal pending at once (the draft request record holds
one kind), a claim that carries refunds and cancelled deposits as well as payouts, an
impairment floor, and an exact price (the draft stores `price_e9`; minting through a rounded
price would break `settle_mint_le`, so the program must cross-multiply by `e` and `T`). The
draft refuses a zero-share mint (`VaultZeroShares`); the model refunds it so the epoch can
still be sealed.

### Funding clock (`FundingClock.lean`)

Names in this section are in `NoirWire.FundingClock`.

Model of `crates/engine/src/funding_clock.rs` on unbounded integers: one market's clock
(the step due, the last touch, the seconds counted open, the time-weighted skew) and its
book header (funding index, carry, rate). A reference clock steps one interval at a time;
`settle` is the engine's closed form, which prices every whole step that ended at once and
applies them as one product. `noirwire-funding-clock` runs it one operation per line
(protocol at the top of `FundingClockMain.lean`).

Stronger statements that are false, and what is proven instead:

- **"Applying `n` steps at once equals applying them one at a time."** Not from any carry:
  the proof needs a starting carry below one atom in magnitude, since rounding toward zero
  of one large sum and of many small ones can differ from a larger carry. Every carry the
  engine writes is below one atom in magnitude (`settle_carry_lt`), and from such a carry
  the two agree (`applySteps_succ`).
- **"The index never depends on when settles are called."** False when the exchange's
  pause flag changed three or more times between two settles: the record keeps the last two
  changes only, so the seconds before the earlier of them are taken as paused. With changes
  at 90, 91 and 92, settling at 95 and 100 charges one second and settling at 89, 95 and 100
  charges 90 (`pause_schedule_counterexample`). Proven: with two changes or fewer, a second
  is counted only when it was not paused (`pauseSpans_safe`), and without pause changes the
  index is the same for any schedule of settles (`settle_split`, `settle_many`).

| Theorem                                   | Promise                                                                                                                            |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `settle_eq_ref`                           | the closed form gives exactly the state of stepping one interval at a time, from any reachable carry                               |
| `settle_split`, `settle_many`             | a settle at a later time after any earlier settles gives the same index, carry and rate as that one settle alone                   |
| `applySteps_succ`, `applySteps_conserves` | `n + 1` steps at once are `n` steps then one; whole atoms times 65,536 plus the new carry equal the old carry plus the exact steps |
| `settle_carry_lt`                         | every carry a settle leaves is below one atom in magnitude                                                                         |
| `settle_closed_fresh`, `count_closed`     | a span in which the session was closed and nothing was counted open leaves the index and the carry unchanged                       |
| `settle_payments_zero`                    | after any settle, when the bases sum to zero, longs pay exactly what shorts receive                                                |
| `pauseSpans_safe`                         | with at most two pause changes between settles, no second counted open was paused                                                  |
| `pause_schedule_counterexample`           | with three pause changes, the index depends on the schedule of settles                                                             |

### Isolated margin (`Isolated.lean`)

Names in this section are in `NoirWire.Isolated`.

Model of `crates/engine/src/isolated.rs` with one isolated slot: the trader's collateral
and bucket, the insurance and fee seats, every other seat together, and the market's
recorded shortfall. Operations are funding and removal (`move_isolated`), results of fills,
funding and takeovers on the market, fees, the shortfall paid at a liquidation, closing the
slot, covering a recorded shortfall and going back to cross margin. Prices and the holds
enter as flags. `noirwire-isolated` runs it (protocol at the top of `IsolatedMain.lean`).

| Theorem                                                       | Promise                                                                                                                               |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| `cross_equity_indep`, `cross_req_indep`, `cross_health_indep` | whatever an isolated slot or its bucket holds, the cross account's equity, requirement and health are the same                        |
| `bucket_health_local`                                         | a bucket's health reads its own slot and cash only                                                                                    |
| `step_conserves`, `run_conserves`                             | every operation and every sequence of them conserves money across the trader, the bucket, the insurance and fee seats and other seats |
| `market_keeps_collateral`, `run_collateral_bound`             | nothing on the market moves the collateral; over any sequence it falls by at most what was moved into the bucket                      |
| `remove_meets_initial`                                        | a removal never leaves the bucket below zero, nor a bucket in use under initial margin                                                |
| `fund_cross_initial`                                          | a funding leaves the cross account meeting initial margin                                                                             |
| `shortfall_split`                                             | a liquidation shortfall is paid from the insurance then the fee seat's positive money, never more than the debt, the rest recorded    |
| `cover_bounded`                                               | a cover pays no more than the bucket's debt or the record, and lowers the record by exactly what it paid                              |

### Shared budget (`SharedFill.lean`)

Names in this section are in `NoirWire.SharedFill`.

Model of `crates/engine/src/shared_fill.rs`: `passes` is `shared_fill_passes`, `interval` is
`max_fill_interval`, `clip` is `shared_clip`. `noirwire-shared-fill` runs the three
(protocol at the top of `SharedFillMain.lean`). Marks do not move between fills.

| Theorem                   | Promise                                                                                                                 |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `interval_exact`          | a size lies in the interval exactly when it is from 1 to the wanted size and leaves the maker meeting initial margin    |
| `clip_le`                 | a clipped fill never exceeds the maker's remaining size, the taker's or the step's                                      |
| `clip_passes`, `clip_max` | a clip that is not 0 passes, and it is the largest size up to the wanted one that passes                                |
| `stateOf_passes_iff`      | on a seat with many positions, `passes` on the state the engine reads is the seat meeting initial margin after the fill |
| `clip_sequence`           | after any sequence of clipped fills on any markets, the seat is untouched or meets initial margin                       |

### Exit room in the trigger heap (`ExitRoom.lean`)

Names in this section are in `NoirWire.ExitRoom`.

Model of the room exits claim in one market's trigger heap (`reserve`,
`reserve_best_effort`, `best_effort_room` and the releases in `trigger_heap.rs`, and `rooms`
and `release` in `exits.rs`). A cancel, a fire, a reap and a release all remove one record.
A record is armed while it holds a heap entry and parked while it waits for its order's
fills; arming and parking move no counter. `noirwire-exit-room` runs the counting (protocol
at the top of `ExitRoomMain.lean`).

| Theorem                 | Promise                                                                                                                       |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `set_inv`, `remove_inv` | the record count and the best-effort count stay exact, best effort stays within its room, and a seat holds one first per kind |
| `firsts_le`             | with one first per seat and kind, there are at most two firsts per seat                                                       |
| `first_never_refused`   | with a capacity of two entries per seat, a seat's first exit of a kind is never refused for room                              |
| `grow_counterexample`   | growing the ledger when the heap holds two entries per seat of the grown ledger is not enough: a new seat's first is refused  |
| `growSafe_inv`          | a grow that also needs the best-effort count to fit the grown ledger's room keeps every promise above                         |
| `arm_inv`, `park_inv`   | taking or giving back a record's heap entry keeps every promise above, and armed records are never more than records          |
| `arm_never_refused`     | a parked record always finds the heap entry it was reserved for, also when every place of the heap is reserved                |

### Exit firing (`ExitFire.lean`)

Names in this section are in `NoirWire.ExitFire`.

Model of how the exits of one perpetual market are set, attached to resting orders, armed by
their fills and fired (`set_exits`, `check_attached`, `attach_exits`, `credit_parent_fills`,
`judge` and `fire_exits` in `exits.rs`). A state is reachable from the empty market by mark
moves, trades, sets, orders carrying exits, fills, cancels and passes (`Reachable`).
`noirwire-exit-fire` runs it (protocol at the top of `ExitFireMain.lean`).

| Theorem                                   | Promise                                                                                                                                                                         |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `pass_fires_crossed`                      | every exit a pass fires is crossed by the mark, in the heap and due                                                                                                             |
| `pass_never_twice`                        | no exit fires twice in one pass                                                                                                                                                 |
| `take_profit_and_stop_never_both_crossed` | a take profit and a stop loss that close the same side, with the take profit beyond the stop, are never both crossed at one mark                                                |
| `sides_hold`                              | in every reachable state, of any two exits of one seat closing the same side, every take profit sits beyond every stop loss                                                     |
| `pass_one_kind_per_position`              | from a reachable state, the exits one pass fires on one side of one seat's position are all of one kind                                                                         |
| `lots_hold`                               | in every reachable state an exit that is not whole has closed no more than it is owed, and one riding an order is in the heap only while owed more                              |
| `armed_within_filled`                     | in every reachable state, what an exit riding an order has closed and what it would close now are within its share of the lots its order's fills opened, no more than it filled |
| `reachable_inv`                           | the invariant `sides_hold`, `lots_hold` and `armed_within_filled` rest on holds in every reachable state                                                                        |

### Deposit inbox and rollup cursor (`Inbox.lean`)

Names in this section are in `NoirWire.Inbox`.

Model of `crates/engine/src/inbox.rs`: the base chain's deposits, marks, sweeps, releases
and refunds, and the rollup cursor's credits and skips, as one state any interleaving of
which is a sequence of steps. The ring's window, finality time and call sizes are left
out. `noirwire-inbox` runs it (protocol at the top of `InboxMain.lean`).

| Theorem                                           | Promise                                                                                                                    |
| ------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `step_inv`, `run_inv`                             | every step, and every sequence of steps in any order, keeps the base totals equal to the sums of their records             |
| `marks_stable`                                    | a mark, once given, never changes, except refundable to refunded                                                           |
| `disp_stable`                                     | a cursor decision is never changed nor taken back, so each record is decided once                                          |
| `credited_never_refunded`, `parked_not_credited`  | a record credited to a seat or skipped into custody is bound for credit and never refunded; a parked one is never credited |
| `paid_le_deposited`, `swept_le_credited`          | swept and refunded together never exceed what was deposited, and nothing is swept that was not marked for credit           |
| `cursor_le_base`, `booked_le_cursor`, `booked_eq` | the cursor passes no more than the base marked; `booked` is exactly the sum credited to seats, part of what was passed     |

### Vault account (`VaultAccount.lean`, `VaultAccountProofs.lean`, `VaultAccountPromises.lean`)

Names in this section are in `NoirWire.VaultAccount`.

Model of `crates/engine/src/vault_account.rs` around the share accounting above: the table
of owners (one entry per owner, a free entry reused by the next new owner, an allow flag),
the door (closed or allowlist, never open), the limits, the epoch cutoff and its grace, the
vault seat, the escrow seat holding pending deposits and unpaid claims, and every other seat
together. A close strikes the vault seat's equity at usable marks (the stored equity when
nothing is pending, zero once the grace has passed without usable marks), seals the table at
that price with the cash the seat's room allows, and moves the net cash once between the two
seats. `trade` stands for every fill, fee, funding payment and liquidation of the vault seat.
Left out: the pause, seat ownership and the requester's seat, the check that a seat would not
empty, margin and the debit check, how equity and room are computed from marks (both are
inputs), and fixed-width overflow other than the strike's bound. `noirwire-vault-account`
runs it one operation per line (protocol at the top of `VaultAccountMain.lean`).

Stronger statements that are false, and what is proven instead:

- **"A holder with nothing pending gains nothing from another holder's request."** False:
  what a depositor or withdrawer loses to rounding stays in the vault and belongs to every
  share. With 3 shares struck at 2 atoms, a deposit of 1 atom mints 1 share and leaves 1 atom,
  and a holder of 2 shares goes from `4 / 3` to `6 / 4` atoms (`rounding_gain_counterexample`);
  nothing smaller gains (`rounding_needs_six`). Proven: an idle holder of `s` shares gains
  exactly `s * (dustIn + dustOut) / (T * T')` (`idle_gain_eq`); with one depositor and no
  withdrawal, a holder that moved `D` atoms into the vault seat before the strike ends with
  `gain * T * T' <= s * (e - 1) - D`, less than `s / T` of one share
  (`one_depositor_gain_le`).
- **"Moving atoms into the vault seat before a close never pays."** False, even with one
  depositor: a holder of 2 of 3 shares at equity 4, facing a deposit of 3, ends a fifth of an
  atom ahead by moving 1 atom in first, because a strike of 5 mints one share where 4 mints
  two (`donation_counterexample`); this is the smallest case (`donation_needs_eleven`). The
  donation always pays `D * (T - s) / T` to the other shares (`donor_gain_eq`) and the gain
  stays within `one_depositor_gain_le`. A first depositor is never alone: the locked shares of
  the bootstrap, at least one, belong to nobody (`reachable_holder_below_total`).
- **"A deposit never lowers the value of the other holders' shares."** True against the
  struck price (`close_price_not_lower`, `close_idle_value`). False against the same epoch
  without that deposit: a deposit that rounds exactly dilutes the rounding another left
  (`counterfactual_counterexample`).

| Theorem                                                                                        | Promise                                                                                                                                                                                                                    |
| ---------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `reachable_escrow_eq`, `reachable_assets`                                                      | the escrow seat holds exactly the pending deposits and the unpaid claims; the two seats together hold what bootstraps and deposits brought in, less what holders collected, plus the vault seat's trading result           |
| `apply_ledger`, `run_ledger`, `apply_pnl`                                                      | no operation and no sequence creates or destroys money across the vault seat, the escrow seat and the other seats; only `trade` moves the trading result                                                                   |
| `reachable_door_shut`, `reachable_free_entry`, `reachable_owner_unique`, `deposit_fresh_entry` | the door never opens to everyone; a free entry holds nothing and is not allowed; no two entries share an owner; a new owner's deposit takes a free entry that held nothing                                                 |
| `close_ok`, `close_pays_within_share`, `cashOf_le`                                             | an accepted close pays every holder at most its withdrawn shares at the struck equity, all of them together at most that equity and the cash the strike allows, which is at most the vault seat's collateral when positive |
| `close_empty_reads_no_mark`, `close_stale_refused`, `close_impaired`                           | a close with nothing pending reads no mark; with requests pending and no usable mark it is refused until the grace ends, then strikes zero: every deposit refunded, every withdrawal returned as shares, nothing paid      |
| `close_cutoff`, `request_before_cutoff`                                                        | a close is accepted only from the cutoff and moves it to the next boundary on the same cadence, at most one epoch away; requests are taken only before the cutoff                                                          |
| `withdraw_oversized_refused`, `sharesOf_none`, `withdraw_moves_shares`                         | a withdrawal of more shares than the owner holds, or by an owner with no entry, is refused and changes nothing; an accepted one moves exactly the shares asked from held to withdrawing                                    |
| `settle_keeps_price`, `close_price_not_lower`, `close_idle_value`                              | each holder's deposit or withdrawal, struck at the epoch price, never lowers the price of a share, alone and in any order; after a close an idle holder keeps its shares and their value at the struck price               |
| `holder_below_total`, `reachable_holder_below_total`                                           | no holder ever owns the whole supply                                                                                                                                                                                       |
| `idle_gain_eq`, `donor_gain_eq`, `one_depositor_gain_le`                                       | an idle holder gains exactly its part of the epoch's rounding; a donation pays the other shares their part; with one depositor the gain is less than `s / T` of one share and each atom donated lowers the bound           |
| `rounding_gain_counterexample`, `rounding_needs_six`, `counterfactual_counterexample`          | an idle holder can gain from another's deposit, first with 6 shares, atoms and deposit together; a deposit can leave the others below where the epoch without it would have                                                |
| `donation_counterexample`, `donation_needs_eleven`                                             | a donation can pay with a single depositor, first at 11 shares, atoms, deposit and donation together                                                                                                                       |

### The move to the next layout (`Migration.lean`, `MigrationProofs.lean`)

Names in this section are in `NoirWire.Migration`.

Model of the move as `crates/engine/src/migration.rs` and the program's `v4_migration.rs`
make it. The current layout's accounts are its seats (collateral, the collateral token's
spot balance, the overflow count and isolated byte, and per slot the market tag, base, quote,
funding checkpoint, open lots and resting orders), its markets (perp or not, funding index,
open interest), the trigger books' take profit and stop loss records, custody and the pause
flag. `freeze` (paused only) starts a new record and census; `clear` drops the trigger records
of the next 32 seats of a perp market; `build` creates one of the next layout's six other
accounts; `count` reads the next seats into the census at once, refusing a seat that does not
convert or still holds a trigger record, and at the last seat checks every market's long and
short lots against its open interest; `meter` writes the custody meter at what the census
booked; `switch` stamps the next layout when every check passes; `abort` gives the exchange
back to the current layout. While frozen, and after the switch, every operation of the
current layout is refused. The next layout reads the same ledger, books and markets in place,
so the switch converts nothing. Left out: the content of the six accounts and the statistics
the activation compares, the heap and reserve sizes, the freeze's heap room and reconcile
cursor checks, the trigger book with no account that clears in one call, the census's
position, order and open seat counters, and fixed-width overflow. `noirwire-migration` runs
it one operation per line (protocol at the top of `MigrationMain.lean`).

Stronger statements that are false, and what is proven instead:

- **"An abort before the switch gives back the exact state at the freeze."** False for the
  trigger books: with a take profit on seat 0, a freeze, one clearing call and an abort leave
  the record gone (`abort_keeps_cleared`). Sections 5.3, 9.5 (the abort test) and 10 of
  `docs/next-layout/06-cutover-gates-and-instruction-index.md` promise every old account
  byte for byte; its as-built section 9.6 does not override them, and says both that the
  only write to an old account is the layout and that `clear_triggers_v4` drops every
  record. Proven: every seat, market, custody and the pause flag come back exactly, and the
  trigger records are a sublist of those at the freeze (`abort_restores`); with no record at
  the freeze, or no clearing call, the restore is exact (`abort_exact`,
  `abort_exact_uncleared`).

| Theorem                                                                            | Promise                                                                                                                                                                                                                                                                                                 |
| ---------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `frozen_refuses_setup`, `next_refuses_all`                                         | while frozen every operation of the current layout is refused and changes nothing; after the switch every operation is refused                                                                                                                                                                          |
| `move_keeps_old`, `move_keeps_old_exact`, `apply_keeps_frozen`, `run_keeps_frozen` | no step of the move writes a seat, a market, custody or the pause flag; trigger records only shrink, and only the clearing step touches them                                                                                                                                                            |
| `clear_moves_no_money`                                                             | clearing trigger records changes the records of its window and where the next call starts, and no seat, market, custody, census, booked sum or meter                                                                                                                                                    |
| `censusOf_eq`, `Reachable.inv`                                                     | from the freeze on the census is exactly the census of the seats before its cursor: summed I1', summed collateral, the fee and insurance seats' collateral, and each market's long and short lots                                                                                                       |
| `switch_done`, `switch_census`                                                     | the switch is refused unless the census has read every seat, each of which converts, every market's long lots equal its short lots and its open interest, the booked sum is the seats' summed I1' and not negative, custody covers it, and no trigger record is left                                    |
| `switch_refused`                                                                   | a mismatched market, an unconvertible seat, custody short of what the seats are owed, a negative sum or a trigger record left each refuses the switch                                                                                                                                                   |
| `move_preserves`                                                                   | from an accepted freeze through any steps but an abort to an accepted switch, the accounts the next layout reads are the frozen ones without trigger records: every seat's collateral and position, the fee and insurance seats, custody and open interest identical, and the census holds their totals |
| `abort_restores`, `abort_exact`, `abort_exact_uncleared`, `abort_keeps_cleared`    | an abort at any step before the switch restores every seat, market, custody and the pause flag; trigger records the clearing step dropped stay dropped                                                                                                                                                  |
| `count_never_triggers_live`                                                        | the census's trigger check never fires: clearing must finish first and nothing writes a trigger book while frozen                                                                                                                                                                                       |
| `demo_switch`, `census_catches_open_interest`                                      | a two-seat move is accepted end to end and books 150; an open interest the positions do not add up to stops the census                                                                                                                                                                                  |

### Principal and the profit wait (`Loss.lean`, `LossProofs.lean`)

Names in this section are in `NoirWire.Loss`.

Model of the profit wait of `docs/next-layout/08-loss-bounds.md`, section 4, as
`crates/engine/src/loss.rs`, `risk_page.rs` and `seats.rs` build it: each seat's principal,
moved by deposits, withdrawals and moves between balances; each perp risk row's mark,
health, shortfall, session, pause, wind-down, debt mark, owing mark, group and `settledAt`,
every write stamped as `RiskRow::stamped` stamps it; each risk page's `wide_at`; the
collateral withdrawal under the wait; and a seat given back with its principal and wait bits
set to zero, then taken again. A wound-down row's mark
is its settlement price and never fresh. Profit waits while any row is unsettled at the
moment (`RiskRow::is_unsettled_at`: an owing mark counts while its market's mark may not
act, read with no write), or until the wait has passed since the latest `settledAt`; while
it waits, a collateral withdrawal above the smaller of the principal and the collateral is
refused. A takeover or a settlement names the markets it leaves a debt on, and each of them
that is not wound down and whose mark may not act takes the mark; an arming names the
markets on which it left a debt on a leg that may still act, and each of them that is not
wound down takes the owing mark, which stamps `settledAt`. A write that clears a debt mark
leaves the owing mark in its place; the owing mark lapses at a write that finds the market
acting `OWING_LAPSE` after its stamp, and both marks go at the start of the wind-down.

With gate bit 15 open the wait is scoped by group (section 4.2). Every seat waits while a
row has an incident or a record at the moment (a shortfall, a debt mark, or an owing mark
while the mark may not act), and for the wait after its page's `wide_at`; a seat also waits
while a group it is bound to waits (an incident or a record on a row of the group, or the
wait after its `settledAt`). While bit 15 is open a row write stamps its page's `wide_at`
when the stored row, or the row written once stamped, holds a record at that moment, or the
row written carries an owing mark stamped at that moment, as the arming and every write in
its second do (`RiskRow::stamps_page`). Each such write leaves the row's `settledAt` at the
moment, so the group wait is never stricter than the exchange-wide one. A trade
result, a settlement and a vault claim bind the seat to the groups then waiting (a claim to
every group), on any market; a collateral withdrawal or a move to spot under bit 15 keeps
the bits of the groups still waiting. Bit 15 opens only while today's wait does not hold,
and a market moves to another group only while its row is settled, carries no owing mark
and is out of its wait. `noirwire-loss` runs it one operation per line (protocol at the top
of `LossMain.lean`).

Left out: margin from orders, funding, fees, more than one position a seat, the overflow
pool and isolated buckets, the frozen-mark and edge valuations of a leg whose mark may not
act, the wind-down's own settlement price, which markets a takeover or a settlement names
(`debt_marks_on` reads the seat's other legs, which the model does not hold), a call that
cannot read every perp row (`GroupWaits::UNKNOWN`), the seats a takeover moves, and the
sizing checks.

Stronger statements that are false, and what is proven instead:

- **"With bit 15 open, every seat waits for the wait after the last write of a row that
  carries an owing mark."** False: a write after the second of the arming, while the
  market's mark acts, leaves `settledAt` at the arming and does not stamp its page, so a
  price written 600 seconds after an arming holds no seat once the exchange-wide wait is
  over (`owing_write_ends_with_todays_wait`); stamping it would hold every seat past that
  wait. Proven: every seat waits for the wait after an arming (`owe_holds_every_seat`) and
  while the market's mark may not act (`owing_holds_every_seat`).
- **"A write of a row that holds a record at that moment, as written, stamps its page."**
  False: a pause written past the lapse carries an owing mark whose mark may not act, but
  the stamp ends the mark and leaves `settledAt` at the arming, so the write does not stamp
  (`lapsing_pause_does_not_stamp`). Proven: a write stamps its page only when it leaves its
  row's `settledAt` at the moment (`stampsWide_settled`, `stamp_settles_row`), so with bit 15
  open no seat waits where the exchange-wide wait lets it out (`seatWaits_imp_waiting`,
  `open_never_stricter`).

| Theorem                                                                                       | Promise                                                                                                                                                                                                                                                                                                      |
| --------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `reachable_inv`                                                                               | in each reachable state no stamp is in the future, no row whose mark may act or that is wound down carries a mark, each page's `wide_at` covers its rows', each at most its `settledAt`; a closed seat holds no principal, spot or bits, and no owner took out more than it paid in plus its released profit |
| `limit_waiting_le_principal`, `withdraw_waiting_le_principal`                                 | while a seat's profit waits, it can withdraw no more collateral than its principal                                                                                                                                                                                                                           |
| `withdrawOk_iff`                                                                              | `limit` is exactly the largest collateral withdrawal the checks pass                                                                                                                                                                                                                                         |
| `moveOut_refused_while_waiting`                                                               | while a seat's profit waits, nothing moves from its collateral to spot                                                                                                                                                                                                                                       |
| `withdrawn_le_paid_and_released`, `released_frozen_while_bound`                               | what an owner takes out never exceeds what it paid in plus the profit it held at a moment when its profit did not wait, and only such a moment raises that figure                                                                                                                                            |
| `released_frozen_while_waiting`                                                               | with bit 15 closed, that figure stays put across every step after which profit waits                                                                                                                                                                                                                         |
| `giveBack_no_principal`, `closed_no_principal`, `retake_no_principal`, `retake_waiting_limit` | a seat given back holds no principal, and its next owner starts with none and can withdraw nothing while profit waits until it pays in                                                                                                                                                                       |
| `giveBack_no_bits`, `leave_gives_back`, `closed_no_bits`, `retake_no_bits`                    | a seat given back, by itself or by the withdrawal that empties it, is closed with no principal and no wait bits, and its next owner starts with none                                                                                                                                                         |
| `takeover_marks`, `settle_marks`                                                              | a takeover is never refused, and it and a settlement mark every market named that is not wound down and whose mark may not act, whether closed, paused, unhealthy or stale                                                                                                                                   |
| `debt_marked_unpriced`, `markDebts_spares`                                                    | a mark is set only on a market that is not wound down and whose mark may not act                                                                                                                                                                                                                             |
| `marked_waits`                                                                                | while a market carries a mark, profit waits                                                                                                                                                                                                                                                                  |
| `step_clears_debt`, `wait_runs_from_clear`                                                    | a mark clears only by a write after which the mark may act, or by the start of the wind-down; the write stamps the moment, and profit waits its full wait from it                                                                                                                                            |
| `live_no_debt`, `wound_no_debt`, `debt_clearable`, `debt_not_forever`                         | no mark sits on a market whose mark may act or that is wound down, every mark can be cleared, and none survives a run in which its mark keeps coming back able to act                                                                                                                                        |
| `owing_waits`                                                                                 | while a market carries an owing mark and its mark may not act, profit waits, read at that moment with no write                                                                                                                                                                                               |
| `step_converts_debt`                                                                          | a write that clears a mark, other than the start of the wind-down, leaves an owing mark in its place                                                                                                                                                                                                         |
| `wound_no_owing`, `owing_lapses`, `owing_not_forever`                                         | no owing mark sits on a wound-down market; it clears only at the start of the wind-down or at a write that finds the market acting `OWING_LAPSE` after its stamp, and none survives a run in which the market keeps acting that long with a price written                                                    |
| `realize_binds`, `bits_kept`, `waitG_kept`                                                    | value a seat realizes while a group waits, on any market, binds the seat to that group; the bit survives every step that starts while the group waits unless the seat is given back, and only the clock ends a group's wait                                                                                  |
| `bound_while_group_waits`                                                                     | so for as long as a group waits, a seat bound to it has its profit wait, its released figure stays where it was, and it can withdraw no more than its principal                                                                                                                                              |
| `incident_holds_every_seat`, `record_holds_every_seat`, `marked_holds_every_seat`             | an incident, a shortfall or a debt mark on any market holds every seat, whatever bit 15 holds                                                                                                                                                                                                                |
| `owing_holds_every_seat`                                                                      | an owing mark holds every seat while its market's mark may not act, read at that moment, so a feed that stops holds them with no row written                                                                                                                                                                 |
| `wide_holds_every_seat`, `stamped_holds_every_seat`                                           | with bit 15 open every seat waits for the wait after a page's `wide_at`; a row whose `settledAt`, and while bit 15 is open its page, is stamped at a moment holds every seat for the wait after it, whatever bit 15 holds later                                                                              |
| `step_clears_record`, `record_clear_holds_every_seat`                                         | a step that clears a record stamps the row's `settledAt` and, with bit 15 open, its page, and every seat waits for the wait after it, whatever bit 15 holds                                                                                                                                                  |
| `owe_holds_every_seat`                                                                        | an arming of a market that carried no owing mark holds every seat for the wait after it, whatever bit 15 holds                                                                                                                                                                                               |
| `waitAll_pages_rows`, `wide_is_page_max`                                                      | a page's `wide_at` is the latest stamp of its rows, so reading the pages gives the same answer as reading every row                                                                                                                                                                                          |
| `seatWaits_imp_waiting`, `stampsWide_settled`, `stamp_settles_row`                            | a write stamps its page only when it leaves its row's `settledAt` at the moment, so with bit 15 open a seat waits only while today's exchange-wide wait holds                                                                                                                                                |
| `open_never_stricter`, `seatWaits_closed`                                                     | with bit 15 open no collateral withdrawal or move to spot is refused that the same state with bit 15 closed lets out, and the limit is never smaller                                                                                                                                                         |
| `seatWaits_of_waitG`, `seatWaits_of_bits`, `seatWaits_all_bits`                               | a seat bound to a group waits whenever that group waits, wherever today's wait holds it on the group's markets, and one bound to every group exactly when today's wait holds                                                                                                                                 |
| `seatWaits_trailing`                                                                          | the check reads only the trailing wait of each group a seat is bound to, since an incident or a record holds every seat                                                                                                                                                                                      |
| `seatWaits_off`, `limit_off`, `withdrawOk_off`, `moveOutOk_off`, `observe_off`                | with bit 15 closed every seat waits on today's exchange-wide wait, and the limit, the withdrawal, the move to spot and the released figure follow today's rules                                                                                                                                              |
| `step_off_wide`, `gate_opens_only_when_settled`                                               | with bit 15 closed no page byte is written, and the bit opens only at a moment when today's wait does not hold                                                                                                                                                                                               |
| `off_ignores_new_fields`                                                                      | with bit 15 closed every operation of the model before the group wait gives the same answer, or the same refusal, on two states that differ only in groups, stamps, bits and pages                                                                                                                           |
| `market_group_binding_lets_out`, `trailing_mask_lets_out`, `unguarded_opening_lets_out`       | three runs: binding a seat only to its traded market's group, a mask of trailing waits alone, or opening bit 15 inside the wait after a cleared record would each let a profit out                                                                                                                           |
| `stopped_feed_holds_unbound_seat`                                                             | a run: a stock feed that stops after an arming holds a seat bound to no group with no row written                                                                                                                                                                                                            |
| `owing_write_ends_with_todays_wait`, `lapsing_pause_does_not_stamp`                           | two runs: a price written on a row that owes after the second of its arming does not stamp its page, nor does a pause past the lapse, which holds a record only before the stamp, so neither holds a seat past today's wait                                                                                  |

The loss bounds (the end of `Loss.lean`, sections 13 to 15 of `LossProofs.lean`) need no
state and sit beside the model above: the margin rule and the group rule of the sizing check
(`sizing.rs`), the group cap on the insurance seat's spend (`group_room`), a shortfall's
payment, cover and reconcile, the house's bankruptcy price and take, the takeover penalty,
the wind-down's settlement, and the value of a leg no live mark confirms. Where a bound reads
seats, a seat may hold any number of legs. `noirwire-loss` answers a `bound` line with one of
them, and `lean_loss.rs` asks the engine's own functions every bound but the edge value.

| Theorem                                                                | Promise                                                                                                                                                                                                                                                             |
| ---------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `margin_rule_keeps_the_penalty`                                        | a market the margin rule passes keeps a seat that starts at maintenance holding at least its liquidation penalty after `k` prints of the largest accepted move either way, with every funding charge the window can reach                                           |
| `gap_costs_at_most_group_loss`                                         | when a group's markets move within its gap and no other market moves, every seat holding the penalty on each leg and each side within its open interest cap, the seats' deficits sum to no more than the group's loss as the sizing check counts it                 |
| `gap_costs_at_most_allowance`                                          | so a group whose loss fits its allowance costs the fund no more than its share of insurance on such a move                                                                                                                                                          |
| `groupChange_unfit_only_worse`                                         | the group rule refuses only a change after which some group's loss is above both its allowance and its loss before, so lowering a cap is never refused for it                                                                                                       |
| `spend_never_above_share`                                              | payments within the room and any income keep every group's spend within its share of the fund as it stood before any spend                                                                                                                                          |
| `payShortfall_order`                                                   | a shortfall's parts sum to the debt; the insurance seat pays no more than it may and has, the fee seat only once the insurance seat has paid all it may, and a debt is left uncovered only once both have                                                           |
| `settleShortfall_own_loss`, `settleShortfall_sums`                     | under a room the insurance seat pays a flat account's debt only up to the room and the loss of this call; what the payers give and what is left uncovered is the debt                                                                                               |
| `cover_within_record`                                                  | a cover pays no more than the seat owes and the market records, the insurance seat no more than its room, the fee seat only what the insurance seat could not                                                                                                       |
| `reconcile_to_owed`                                                    | a sweep that read every seat only lowers records and leaves them summing to the smaller of what they held and what the seats with no position owe                                                                                                                   |
| `bankruptcy_long`, `bankruptcy_short`, `house_pays_at_most_deficit`    | at the bankruptcy price a full close leaves the target at zero or fewer than its lots below zero, a short's price stays above zero, and the house pays no more than the deficit                                                                                     |
| `houseTake_keeps_maintenance`                                          | the house's take never leaves it below maintenance                                                                                                                                                                                                                  |
| `penalty_within_equity`, `penalty_same_for_the_rest`                   | on any mark a takeover acts on, a settling one included, the penalty and what rounding leaves to the insurance seat stay within the target's equity above zero, no lot pays more than the full penalty, and the rest of the position finds the same penalty per lot |
| `settled_keeps_worth`, `settled_idem`, `settle_run`, `settle_zero_sum` | a wind-down's settlement keeps each seat's worth at its price, settling twice is settling once, any run settles each seat it names once, and over a book whose lots and quotes sum to zero the credits sum to zero                                                  |
| `edgeValue_le`, `edge_equity_le`                                       | a leg no live mark confirms counts at its edge no more than at any price within its gap, and never above zero                                                                                                                                                       |
| `no_wait_breaks_paid_and_released`                                     | a run: without the wait a seat's own checks would let it take out 1,010 against 1,000 paid in and nothing released                                                                                                                                                  |

## Engine modules and the model

Each module of `crates/engine/src`, the model that covers it and the test that compares the
two, and what no theorem covers. The engine's own tests may still check what no model does.
Every model uses unbounded integers, so no module's overflow refusals are modelled.

- `book.rs`: each side in price-time order and the crossing test are in `Book.lean`
  (`lean_model.rs`). Not modelled: book capacity, and evicting a dead or the worst order
  from a full side.
- `bytes.rs`: bounds-checked slice reads. Not modelled.
- `claim_book.rs`: what is owed to depositors whose record reached no seat. Not modelled.
- `claims.rs`: which orders claim a market slot, and so need the new-claims gate. Not
  modelled.
- `error.rs`: not modelled; `Slab.lean` names its refusals as the pool's errors.
- `exits.rs`: setting exits, exits riding resting orders, arming by fills, judging and
  firing are in `ExitFire.lean` (`lean_exit_fire.rs`); the room exits take in the heap is in
  `ExitRoom.lean` (`lean_exit_room.rs`). Not modelled: the retry lane, a pass's budgets,
  partial fills and refused closes, worst prices and bands, the minimum size, expiry, the
  seat's epoch, reaps, orders that fill when placed, the byte layout of records and lists,
  and more than one market.
- `funding.rs`: the funding index update. Not modelled: `Perp.lean` takes the index as
  given.
- `funding_clock.rs`: in `FundingClock.lean` (`lean_funding_clock.rs`). Not modelled: a
  stopped clock.
- `funding_rate.rs`: in `FundingRate.lean` (`lean_funding_rate.rs`).
- `inbox.rs`: in `Inbox.lean` (`lean_inbox.rs`). Not modelled: the ring's window,
  finality on the rollup clock, call sizes and the custody check of a sweep's
  acknowledgment.
- `isolated.rs`: one isolated slot in `Isolated.lean` (`lean_isolated.rs`). Not modelled:
  a bucket on a pooled slot, exits on it, and prices and holds, which enter as flags.
- `journal.rs`: the undo log that makes a refused call change nothing. Not modelled; in
  the models a refused operation returns the state unchanged.
- `lib.rs`: exports only.
- `liquidation.rs`: the gate, the size and the penalty per lot are in `Perp.lean`
  (`lean_margin.rs`, `lean_perp.rs`); a shortfall's payment, the house's bankruptcy price
  and take, and the penalty on a settling mark are loss bounds in `Loss.lean`
  (`lean_loss.rs`). Not modelled: the liquidation price and its worst-price check,
  cancelling the target's orders, the liquidator's margin, and what a takeover moves
  between the seats.
- `loss.rs`: the principal, the profit wait and the group cap on the insurance seat's spend
  are in `Loss.lean` (`lean_loss.rs`). Not modelled: what its section leaves out, among it
  margin from orders, funding, fees, and more than one position a seat.
- `margin.rs`: equity, initial and maintenance margin, the liquidatable answer with counted
  legs, and settling one slot's funding are in `Perp.lean` (`lean_margin.rs`,
  `lean_perp.rs`); the value of a leg no live mark confirms is a loss bound. Not modelled:
  settling a whole seat, pending-order exposure, fees, and position and open-interest caps.
- `math.rs`: notional, rounding against the payer, spot locks and holding caps. Not
  modelled: the matching model has no fees and no locks.
- `meter.rs`: the custody meter's scan and apply and its shortfall sweep. Not modelled;
  `Migration.lean` holds only the meter written at the switch.
- `migration.rs`: in `Migration.lean` (`lean_migration.rs`). Not modelled: what its
  section leaves out, among it the six new accounts' content and the census's counters.
- `orders.rs`: placing and cancelling on a spot market with no fee is in `Book.lean`,
  `Proofs.lean`, `Valid.lean`, `Trace.lean`, `Liveness.lean` and `Fairness.lean`
  (`lean_model.rs`); a shared-budget maker's fill rule is in `SharedFill.lean`
  (`lean_shared_fill.rs`). Not modelled: fees, locked funds, price bands, expiry, fill
  checks, the step limit, access lists, post-only, reduce-only, margin checks while
  matching a perp, and receipts.
- `overflow.rs`: positions beyond a seat's inline slots. Not modelled; only the pool their
  slots come from is (`pool.rs`).
- `pool.rs`: in `Slab.lean` (`lean_slab.rs`).
- `price.rs`: reading the oracle, accepting a mark and the move limit. Not modelled; the
  margin rule's bound takes prints within the move limit as given.
- `risk_page.rs`: the rows' stamps, debt and owing marks and each page's `wide_at` are in
  `Loss.lean` (`lean_loss.rs`). Not modelled: the byte layout and the rows' other fields.
- `seats.rs`: deposits, withdrawals and the seat lookup. The withdrawal under the profit
  wait and a shortfall's cover are in `Loss.lean`; `lean_perp.rs` settles funding through a
  withdrawal. Not modelled: the seat's byte layout and the deposit caps.
- `session.rs`: a closed session enters `FundingRate.lean` and `FundingClock.lean` as an
  input. Not modelled: the purpose table and moving between sessions.
- `shared_fill.rs`: in `SharedFill.lean` (`lean_shared_fill.rs`).
- `sizing.rs`: the margin rule and the group rule are loss bounds in `Loss.lean`
  (`lean_loss.rs`).
- `snapshot.rs`: a trader's private view of a seat. Not modelled.
- `state.rs`: account layouts and constants. Not modelled.
- `trigger_heap.rs`: the room counters are in `ExitRoom.lean` (`lean_exit_room.rs`); which
  exit is due first is in `ExitFire.lean`. Not modelled: the heap's entries and regions.
- `triggers.rs`, `triggers/`: the current layout's sealed triggers. Clearing them for the
  move is in `Migration.lean`; `FireRules` is shared with exits. Not modelled: setting,
  reconciling and firing them.
- `vault.rs`: in `Vault.lean`, `VaultProofs.lean` and `VaultPromises.lean` (`lean_vault.rs`).
- `vault_account.rs`: in `VaultAccount.lean` and its proofs (`lean_vault_account.rs`). Not
  modelled: the pause, seat ownership, margin and the debit check, and positions on the
  vault seat.
- `wind_down.rs`: the settlement of each seat at the wind-down price is a loss bound in
  `Loss.lean` (`lean_loss.rs`), and a wound-down leg's value is in `Perp.lean`
  (`lean_margin.rs`). Not modelled: choosing the settlement price and releasing the
  seat's orders.

## What this does not prove

- The Rust engine is not proven. The engine tests check it against the model on random
  streams and seats, which is evidence, not proof. The on-chain program, the oracle and
  the Solana runtime are outside every theorem.
- Matching does not model fees, locked funds, price bands, expiry, fill checks, the step
  limit, book capacity, access lists, post-only and reduce-only. The engine test runs a
  spot market with no fee and limits no stream can reach, so none of these can bind
  there. Perpetuals margin, liquidation and funding settlement are modelled separately in
  `Perp.lean`, with the gaps listed under "Read this first".
- Market orders are immediate-or-cancel limit orders at their worst price.
- Theorems stated for a reachable state say nothing about states reached any other way.
- Unbounded integers in the model against checked fixed-width integers in the engine:
  overflow behaviour is not proven equal.

## Files

- `NoirWire/Book.lean`: the model (limit orders, price-time priority, fills at the
  maker's price, own resting order cancelled on self-trade, cancel by the owner only,
  one sequence counter that every placed order takes, cash and base movements).
- `NoirWire/Proofs.lean`: the sizing, ordering, cancel and conservation lemmas.
- `NoirWire/Settlement.lean`: who pays and receives what in each fill.
- `NoirWire/Valid.lean`: the invariant of every reachable state, and the promises that
  follow from it.
- `NoirWire/Fairness.lean`: renaming seats changes nothing about matching or settlement.
- `NoirWire/Perp.lean`: the perpetuals money arithmetic: funding settlement, margin, the
  liquidation gate, liquidation size and penalty. `MarginMain.lean` runs its margin and
  `PerpMain.lean` its funding settlement, liquidation size and penalty as programs.
- `NoirWire/Trace.lean`: what any number of operations, by anyone or by the owner itself,
  can do to one resting order, and what other seats' operations can do to one seat's
  account.
- `NoirWire/Liveness.lean`: in the model, an owner can always cancel an order that rests,
  and a crossing order fills.
- `NoirWire/Witness.lean`: concrete states built by real orders from an empty book,
  showing the hypotheses of the theorems above can hold. The branches shown: fills across
  two makers, a partial fill of a maker, a taker that stops at a best maker that does not
  cross, a sell taker filling against a bid, a good-till-cancelled remainder resting after
  a partial fill, a self-trade cancel, a dropped ioc remainder, refused and successful
  cancels (with the resulting book), traces that fill an order partly and in full, and one
  trace for each way an order can end: still resting, filled, cancelled by its owner,
  cancelled by its owner's own trade.
- `NoirWire/Slab.lean`, `NoirWire/SlabProofs.lean`: the slot pool and its proofs.
  `SlabMain.lean` runs it as a program.
- `NoirWire/FundingRate.lean`: the funding rate rule and its hourly index step.
  `FundingRateMain.lean` runs it as a program.
- `NoirWire/Vault.lean`, `NoirWire/VaultProofs.lean`, `NoirWire/VaultPromises.lean`: the
  deposit vault's share accounting, its invariant and per-holder rounding lemmas, and the
  promises in the table above. `VaultMain.lean` runs it as a program.
- `NoirWire/FundingClock.lean`, `NoirWire/Isolated.lean`, `NoirWire/SharedFill.lean`,
  `NoirWire/ExitRoom.lean`, `NoirWire/Inbox.lean`: the funding clock, isolated margin, the
  shared budget clip rule, exit room in the trigger heap, and the deposit inbox with the
  rollup cursor. `FundingClockMain.lean`, `IsolatedMain.lean`, `SharedFillMain.lean`,
  `ExitRoomMain.lean` and `InboxMain.lean` run them as programs.
- `NoirWire/ExitFire.lean`: exit firing (sets, exits riding resting orders, arming by
  their fills, passes) with its invariant and promises. `ExitFireMain.lean` runs it as a
  program.
- `NoirWire/VaultAccount.lean`, `NoirWire/VaultAccountProofs.lean`,
  `NoirWire/VaultAccountPromises.lean`: the vault account around the share accounting (the
  owner table, the door, the cutoff, the strike, the two seats), its invariant, and the
  promises in its table. `VaultAccountMain.lean` runs it as a program.
- `NoirWire/Migration.lean`, `NoirWire/MigrationProofs.lean`: the move to the next layout
  (freeze, clearing, census, meter, switch and abort over the current layout's accounts), its
  invariant and promises. `MigrationMain.lean` runs it as a program.
- `NoirWire/Loss.lean`, `NoirWire/LossProofs.lean`: the principal and the profit wait (the
  risk rows' stamps, debt marks and owing marks, the pages' `wide_at`, the group-scoped wait
  under bit 15 with each seat's wait bits, the withdrawal under the wait, a seat given back
  and taken again), its invariant and promises. `LossMain.lean` runs it as a program.
- `Main.lean`: the model as a program, one order or cancel per line on stdin, for the
  matching test.
- `Hygiene.lean`: the axiom audit and the check that every cited name is declared by its
  full name.
