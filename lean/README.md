# Lean model of the order book (experimental)

A small Lean 4 model of the matching rules, with machine-checked proofs of the
promises a trader relies on. Plain Lean core only, no Mathlib, no other packages.

Check it: `cd lean && lake build` (Lean v4.36.0, pinned in `lean-toolchain`).

- `NoirWire/Book.lean`: the model (limit orders, price-time priority, fills at the
  maker's price, own resting order cancelled on self-trade, cash and base movements).
- `NoirWire/Proofs.lean`: the theorems below, no `sorry`, no axioms.

| Theorem | Promise | Rule |
| --- | --- | --- |
| `place_size` | filled + rested + cancelled = order size | [4](../docs/RULES.md#4-matching) |
| `place_price_limit` | every fill is at the taker's limit or better | [4](../docs/RULES.md#4-matching) |
| `place_priority` | fills are the best makers in book order, all in full but at most the last | [4](../docs/RULES.md#4-matching) |
| `place_ordered`, `cancel_ordered` | book stays best price first, then lowest sequence | [4](../docs/RULES.md#4-matching) |
| `place_notCrossed` | best bid stays strictly below best ask | [4](../docs/RULES.md#4-matching) |
| `place_cash`, `cancel_cash` | the sum of cash over all seats is unchanged | [13](../docs/RULES.md#13-invariants-the-test-suite-asserts-after-every-instruction) (7) |
| `place_base`, `cancel_base` | total long equals total short | [13](../docs/RULES.md#13-invariants-the-test-suite-asserts-after-every-instruction) (6) |

## What this does not prove

- It is a model. The Rust engine is not proven; nothing here checks that the engine
  behaves like the model.
- Not modelled yet: fees, price bands, expiry, margin and fill checks, liquidation,
  funding, the step limit, book capacity, access lists, post-only and reduce-only.
- Market orders are immediate-or-cancel limit orders at their worst price.
- `place_notCrossed` assumes the book was uncrossed before the order.
