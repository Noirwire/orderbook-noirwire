# Lean model of the order book (experimental)

A small Lean 4 model of the matching rules, with machine-checked proofs of the
promises a trader relies on, and a test that runs the Rust engine against it. Plain
Lean core only, no Mathlib, no other packages.

Check it: `make lean` from the repository root (Lean v4.36.0, pinned in
`lean-toolchain`). It builds and checks the proofs, then feeds the Rust engine and the
model the same random streams of orders and cancels
(`crates/engine/tests/lean_model.rs`) and fails on the first answer that differs: the
order's outcome, every fill, any line of the book, or any seat's cash and base.

- `NoirWire/Book.lean`: the model (limit orders, price-time priority, fills at the
  maker's price, own resting order cancelled on self-trade, cancel by the owner only,
  one sequence counter that every placed order takes, cash and base movements).
- `NoirWire/Proofs.lean`: the sizing, ordering, cancel and conservation lemmas.
- `NoirWire/Settlement.lean`: who pays and receives what in each fill.
- `NoirWire/Valid.lean`: the invariant of every reachable state, and the promises that
  follow from it.
- `NoirWire/Fairness.lean`: renaming seats changes nothing about matching or settlement.
- `NoirWire/Perp.lean`: the perpetuals money arithmetic: funding settlement, margin, the
  liquidation gate, liquidation size and penalty. `MarginMain.lean` runs it as a program.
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
- `Main.lean`: the model as a program, one order or cancel per line on stdin, for the
  engine test.

No `sorry`, no `native_decide`, and no axioms beyond Lean's standard three
(`propext`, `Classical.choice`, `Quot.sound`). `Hygiene.lean`, run by `make lean`, checks
this for every declaration in the library and fails if any theorem the tables below cite
no longer exists.

A state is *reachable* if it is the empty state, or comes from a reachable state by
`place` or by a successful `cancel`. `Reachable.valid` proves every reachable state is
valid: both sides ordered, the book uncrossed, every resting order of positive size with
a sequence number below the counter, no two orders sharing a sequence number, and cash
and base each summing to zero.

| Theorem | Promise | Rule |
| --- | --- | --- |
| `reachable_ordered` | in every reachable state each side of the book is best price first, then lowest sequence | [4](../docs/RULES.md#4-matching) |
| `reachable_uncrossed` | in every reachable state no bid is priced at or above any ask | [4](../docs/RULES.md#4-matching) |
| `reachable_sequences`, `place_next`, `cancel_next` | every placed order takes the next sequence number and a cancel takes none; resting orders have positive size, sequence numbers below the counter, and no two share one | [4](../docs/RULES.md#4-matching) |
| `reachable_cash`, `reachable_base` | in every reachable state cash sums to zero and total long equals total short | [4](../docs/RULES.md#4-matching) |
| `place_size` | filled + rested + cancelled = order size | [4](../docs/RULES.md#4-matching) |
| `place_price_limit` | every fill is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_priority` | in a reachable state, every maker that was hit is served no later than every other order that is not the taker's own and was not hit | [4](../docs/RULES.md#4-matching) |
| `place_fills_shape` | fills take the makers in book order, all in full but at most the last | [4](../docs/RULES.md#4-matching) |
| `place_best_execution` | in a reachable state, if any of the order is left over, no order left on the opposite side is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_makers` | in a reachable state, no resting order of another seat disappears or shrinks except by being filled: the size filled against it plus the size left under its sequence number is its size | [4](../docs/RULES.md#4-matching) |
| `place_self_cancel` | only the taker's own resting orders are cancelled by self-trade, and each of them either still rests or was cancelled | [4](../docs/RULES.md#4-matching) |
| `place_own_side` | the taker's own side changes only by the one new order, with this order's sequence number, if something rests | [4](../docs/RULES.md#4-matching) |
| `place_cash`, `place_base` | fills move cash and base between seats; neither total changes | [4](../docs/RULES.md#4-matching) |
| `place_buy_taker`, `place_sell_taker` | a buyer pays (a seller receives) exactly price times size over its fills, and its base moves by exactly the filled size | [4](../docs/RULES.md#4-matching) |
| `place_buy_maker`, `place_sell_maker` | each maker seat gets exactly the opposite of what the taker got, over the fills that seat made | [4](../docs/RULES.md#4-matching) |
| `place_bystander` | a seat that is neither the taker nor the maker of any fill keeps exactly its cash and base | [4](../docs/RULES.md#4-matching) |
| `cancel_owner` | only the seat that placed an order can cancel it | [4](../docs/RULES.md#4-matching) |
| `cancel_keeps`, `cancel_ledger` | a cancel removes that one order and touches no other order and no account | [4](../docs/RULES.md#4-matching) |
| `place_rename`, `cancel_rename`, `reachable_rename` | who you are never changes how an order matches or settles, only which seat owns which order does (through the self-trade rule): renaming seats by any one-to-one function, in the book and the accounts, gives the renamed result of every place and cancel, and keeps a state reachable | [4](../docs/RULES.md#4-matching) |
| `trace_own_order` | whatever any number of other seats do, a resting order still rests at its price, smaller by exactly what was filled against it, or was filled in full | [4](../docs/RULES.md#4-matching) |
| `trace_maker` | whatever any number of other seats do, a seat's cash and base move only by the fills it made as maker, at their prices | [4](../docs/RULES.md#4-matching) |
| `trace_lifecycle` | after any trace, by anyone including the order's owner, a resting order ends in exactly one way: still resting, smaller by exactly what was filled against it; or filled in full and gone; or taken off the book by its owner (a cancel, or the owner's own trade against it) with filled plus the size it had when it went equal to its size | [4](../docs/RULES.md#4-matching) |
| `seq_never_returns` | a sequence number that has been issued and is not resting never rests again, whatever anyone does | [4](../docs/RULES.md#4-matching) |
| `trace_can_cancel`, `cancel_resting` | cancel availability in the model: while an order rests, after any trace, `cancel` by its owner returns a new state; this does not say the live engine includes the cancel | [4](../docs/RULES.md#4-matching) |
| `place_first_fill` | in a reachable state, an order of positive size whose limit reaches the best order of another seat, with only its own orders in front of that one, fills first against that order, at its price, for the smaller of its size and that order's size; the order keeps the rest under its sequence number, or is gone if it was filled in full | [4](../docs/RULES.md#4-matching) |

`place_priority`, `place_best_execution` and `place_makers` together say an order
trades against every crossing maker it can reach, and nothing else leaves the book.
The ordering, uncrossing and conservation lemmas (`place_ordered`, `cancel_ordered`,
`place_uncrossed`, `cancel_uncrossed`) are what `Reachable.valid` is built from.

The accounts are a single quote and base pair per seat, with no fees and no collateral
or position quote split: the settlement rows speak of that pair only.

## Perpetuals money (`Perp.lean`)

Pure functions over unbounded integers, with the engine's public `equity`,
`initial_margin`, `maintenance_margin` and `is_liquidatable` checked against them by
`crates/engine/tests/lean_margin.rs`. The engine fails on overflow where the model does
not, so every promise below is about the successful, non-overflowing path. A position
carries its market id and is looked up by it, as the engine looks a slot up by its tag; a
seat is well formed (`Seat.Wf`) when its market ids are distinct and fit the engine's four
slots. The engine's `lots_that_restore_margin` is private, so the sizing theorems are
proofs about the model only, not compared against the engine.

| Theorem | Promise | Rule |
| --- | --- | --- |
| `settle_claim`, `settle_checkpoint`, `settle_idempotent` | settling a slot at index `F` leaves its claim at `F` unchanged, sets its checkpoint to `F`, and a second settling at `F` changes nothing | [7](../docs/RULES.md#7-funding) |
| `sumClaims_shift`, `funding_zero_sum`, `funding_zero_sum_settled` | when the bases sum to zero, moving the funding index leaves the total claim unchanged, settled or not | [7](../docs/RULES.md#7-funding) |
| `initial_implies_maintenance` | a seat that meets initial margin is not below maintenance, when every position has `mm_bps <= im_bps` and nonnegative marks | [6](../docs/RULES.md#6-perpetuals-money) |
| `collateral_monotone`, `collateral_monotone_initial` | more collateral never turns a healthy seat unhealthy or one meeting initial margin into one that does not | [6](../docs/RULES.md#6-perpetuals-money) |
| `maintenance_reduce` | reducing every position's size at the same marks never raises the maintenance requirement | [6](../docs/RULES.md#6-perpetuals-money) |
| `holdsPosition_iff` | on a well-formed seat, a position is found by market id, wherever it sits in the list | [6](../docs/RULES.md#6-perpetuals-money) |
| `healthy_not_liquidatable` | a seat at or above maintenance is never liquidatable, whatever the marks | [8](../docs/RULES.md#8-liquidation) |
| `unusable_held_blocks`, `unusable_target_blocks` | a market that is not usable blocks liquidation, whether it is the target or one the seat holds a position on | [8](../docs/RULES.md#8-liquidation) |
| `canLiquidate_sound` | a target that can be liquidated holds a nonzero position on the market, every market it needs is usable, and its equity is strictly below maintenance | [8](../docs/RULES.md#8-liquidation) |
| `liquidationSize_le`, `liquidationSize_le_requested` | a liquidation never takes more than the position, and, unless the minimum-size rule takes the whole position, never more than requested | [8](../docs/RULES.md#8-liquidation) |
| `equity_afterTakeover`, `maintenance_afterTakeover` | taking `n` lots at the liquidation price costs the target exactly `n` times the penalty in equity and lowers its maintenance requirement by `n` times `mark * mm_bps` | [8](../docs/RULES.md#8-liquidation) |
| `liquidationSize_restores` | when the lots that restore margin are the size taken, taking them at the full penalty brings the target to maintenance plus the buffer, and taking any fewer does not | [8](../docs/RULES.md#8-liquidation) |
| `penalty_uncapped_at_restore` | at that size the target can pay the full penalty on every lot, so the cap does not bind | [8](../docs/RULES.md#8-liquidation) |
| `penalty_le_full`, `penalty_total_le_equity`, `penalty_zero_of_nonpositive`, `penalty_full_of_affordable` | the penalty per lot is at most the full penalty, the target never pays more than its positive equity, a target with none pays nothing, and one that can afford the full penalty pays it | [8](../docs/RULES.md#8-liquidation) |

Not modelled: the funding index update, settling a whole seat, fees and the exposure of a
pending order, position and open-interest caps, closing to flat, the liquidation price and
its worst-price check, cancelling the target's orders, the liquidator's margin, the
insurance split and the payment of a shortfall.

## What this does not prove

- The Rust engine is not proven. The engine test checks it against the model on
  random streams (4 seats, up to 27 operations, 7 price levels, most cancels naming an
  order that rests), which is evidence, not proof.
- Not modelled in the matching model: fees, locked funds, price bands, expiry, fill
  checks, the step limit, book capacity, access lists, post-only and reduce-only. The
  engine test runs a spot market with no fee and limits no stream can reach, so none of
  these can bind there. Perpetuals margin, liquidation and funding settlement are
  modelled separately in `Perp.lean`, with the gaps listed in its section above.
- Market orders are immediate-or-cancel limit orders at their worst price.
- Theorems stated for a reachable state say nothing about states reached any other way.
