# Lean model of the order book (experimental)

A small Lean 4 model of the matching rules, with machine-checked proofs of the
promises a trader relies on, and a test that runs the Rust engine against it. Plain
Lean core only, no Mathlib, no other packages.

Check it: `make lean` from the repository root (Lean v4.36.0, pinned in
`lean-toolchain`). It builds and checks the proofs, then feeds the Rust engine and the
model the same random streams of orders and cancels
(`crates/engine/tests/lean_model.rs`) and fails on the first answer that differs: the
order's outcome, every fill, or any line of the book.

- `NoirWire/Book.lean`: the model (limit orders, price-time priority, fills at the
  maker's price, own resting order cancelled on self-trade, cancel by the owner only,
  cash and base movements).
- `NoirWire/Proofs.lean`: the sizing, priority, ordering, cancel and conservation
  theorems below.
- `NoirWire/Settlement.lean`: who pays and receives what in each fill, and best
  execution.
- `Main.lean`: the model as a program, one order or cancel per line on stdin, for the
  engine test.

No `sorry`, no `native_decide`, and no axioms beyond Lean's standard three
(`propext`, `Classical.choice`, `Quot.sound`).

| Theorem | Promise | Rule |
| --- | --- | --- |
| `place_size` | filled + rested + cancelled = order size | [4](../docs/RULES.md#4-matching) |
| `place_price_limit` | every fill is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_priority` | fills take the makers in book order, all in full but at most the last | [4](../docs/RULES.md#4-matching) |
| `place_ordered`, `cancel_ordered` | book stays best price first, then lowest sequence | [4](../docs/RULES.md#4-matching) |
| `place_notCrossed`, `cancel_notCrossed` | best bid stays strictly below best ask | [4](../docs/RULES.md#4-matching) |
| `place_best_execution` | if any of the order is left over, no order left on the opposite side is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_cash`, `place_base` | fills move cash and base between seats; neither total changes | [4](../docs/RULES.md#4-matching) |
| `place_buy_taker`, `place_sell_taker` | a buyer pays (a seller receives) exactly price times size over its fills, and its base moves by exactly the filled size | [4](../docs/RULES.md#4-matching) |
| `place_buy_maker`, `place_sell_maker` | each maker seat gets exactly the opposite of what the taker got, over the fills that seat made | [4](../docs/RULES.md#4-matching) |
| `place_bystander` | a seat that is neither the taker nor the maker of any fill keeps exactly its cash and base | [4](../docs/RULES.md#4-matching) |
| `cancel_owner` | only the seat that placed an order can cancel it | [4](../docs/RULES.md#4-matching) |
| `cancel_keeps`, `cancel_ledger` | a cancel removes that one order and touches no other order and no account | [4](../docs/RULES.md#4-matching) |

## What this does not prove

- The Rust engine is not proven. The engine test checks it against the model on
  random streams (4 seats, up to 27 operations, 7 price levels), which is evidence,
  not proof.
- Not modelled yet: fees, collateral and margin, locked funds, price bands, expiry,
  fill checks, liquidation, funding, the step limit, book capacity, access lists,
  post-only and reduce-only. The engine test runs a spot market with no fee and
  limits no stream can reach, so none of these can bind there.
- Sequence numbers are passed in to `place`; `Main.lean` hands them out in order, as
  the engine does.
- Market orders are immediate-or-cancel limit orders at their worst price.
- `place_ordered`, `cancel_ordered` and `place_best_execution` assume the book was
  ordered before; `place_notCrossed` and `cancel_notCrossed` assume it was ordered
  and uncrossed.
