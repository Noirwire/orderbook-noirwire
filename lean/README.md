# Lean model of the order book (experimental)

A small Lean 4 model of the matching rules, with machine-checked proofs of the
promises a trader relies on. Plain Lean core only, no Mathlib, no other packages.

Check it: `cd lean && lake build` (Lean v4.36.0, pinned in `lean-toolchain`).

- `NoirWire/Book.lean`: the model (limit orders, price-time priority, fills at the
  maker's price, own resting order cancelled on self-trade, cash and base movements).
- `NoirWire/Proofs.lean`: the sizing, priority, ordering and conservation theorems
  below.
- `NoirWire/Settlement.lean`: who pays and receives what in each fill, and best
  execution.

No `sorry`, no `native_decide`, and no axioms beyond Lean's standard three
(`propext`, `Classical.choice`, `Quot.sound`).

| Theorem | Promise | Rule |
| --- | --- | --- |
| `place_size` | filled + rested + cancelled = order size | [4](../docs/RULES.md#4-matching) |
| `place_price_limit` | every fill is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_priority` | fills are the best makers in book order, all in full but at most the last | [4](../docs/RULES.md#4-matching) |
| `place_ordered`, `cancel_ordered` | book stays best price first, then lowest sequence | [4](../docs/RULES.md#4-matching) |
| `place_notCrossed` | best bid stays strictly below best ask | [4](../docs/RULES.md#4-matching) |
| `place_cash`, `cancel_cash` | the sum of cash over all seats is unchanged | [13](../docs/RULES.md#13-invariants-the-test-suite-asserts-after-every-instruction) (7) |
| `place_base`, `cancel_base` | total long equals total short | [13](../docs/RULES.md#13-invariants-the-test-suite-asserts-after-every-instruction) (6) |
| `place_buy_taker`, `place_sell_taker` | a buyer pays (a seller receives) exactly price times size over its fills, and its base moves by exactly the filled size | [4](../docs/RULES.md#4-matching), [6](../docs/RULES.md#6-perpetuals-money) |
| `place_buy_maker`, `place_sell_maker` | each maker seat gets exactly the opposite of what the taker got, over the fills that seat made | [4](../docs/RULES.md#4-matching), [6](../docs/RULES.md#6-perpetuals-money) |
| `place_bystander` | a seat that is neither the taker nor the maker of any fill keeps exactly its cash and base | [4](../docs/RULES.md#4-matching), [6](../docs/RULES.md#6-perpetuals-money) |
| `place_best_execution` | if any of the order is left over, no order left on the opposite side is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |

## What this does not prove

- It is a model. The Rust engine is not proven; nothing here checks that the engine
  behaves like the model.
- Not modelled yet: fees, price bands, expiry, margin and fill checks, liquidation,
  funding, the step limit, book capacity, access lists, post-only and reduce-only.
- Market orders are immediate-or-cancel limit orders at their worst price.
- `place_notCrossed` assumes the book was uncrossed before the order, and
  `place_best_execution` assumes the book was ordered before the order.
