import NoirWire.Perp

/-!
# Funding settlement, liquidation size and the penalty as a program

Reads one query per line from stdin and answers each with one line. The engine is asked the
same thing through its public calls and must agree.

```
settle <base> <quote> <checkpoint> <index>
  answers  settled <quote> <checkpoint> <claim before> <claim after>
claims <index> <count> then per slot  <base> <quote> <checkpoint>
  answers  claims <sum of the claims at index> <sum of the bases>
liquidate <collateral> <target> <buffer bps> <penalty bps> <requested> <min size> <count>
  then per position  <market> <base> <quote> <checkpoint> <open bids> <open asks> <mark>
                     <im bps> <mm bps> <funding index> <usable 0|1> <gap bps>
  answers  liquidation <0|1> <restoring lots|none> <size> <penalty per lot> <full penalty>
```

`settle` is `settle` on one slot, with both claims at the index, which `settle_claim` says are
equal. `claims` is `sumClaims` and `sumBase`. `liquidate` reads the seat as a liquidation
counts it: `usable` is 1 when the position's market may act, and `gap bps` is the gap a
position whose mark may not act is counted across. It answers `canLiquidate` on the target
market, `restoreLots`, `liquidationSize` and `penaltyPerLot` of the counted equity shared over
the whole target position, with the full penalty beside it. A line that is not a query
answers `error <line>`.
-/

open NoirWire.Perp

def flag (b : Bool) : String := if b then "1" else "0"

def parseSlot : List String → Option Slot
  | [base, quote, checkpoint] => do
    some ⟨← base.toInt?, ← quote.toInt?, ← checkpoint.toInt?, 0, 0⟩
  | _ => none

def parsePosition : List String → Option (Bool × Position)
  | [market, base, quote, checkpoint, bids, asks, mark, im, mm, index, usable, gap] => do
    let slot : Slot := ⟨← base.toInt?, ← quote.toInt?, ← checkpoint.toInt?, ← bids.toInt?,
      ← asks.toInt?⟩
    let mkt : Mkt := ⟨← mark.toInt?, ← im.toInt?, ← mm.toInt?, ← index.toInt?, ← gap.toNat?⟩
    some (usable == "1", ⟨← market.toNat?, slot, mkt⟩)
  | _ => none

partial def chunks {α : Type} (size : Nat) (parse : List String → Option α) :
    List String → Option (List α)
  | [] => some []
  | t => do
    let head ← parse (t.take size)
    let rest ← chunks size parse (t.drop size)
    some (head :: rest)

def settleAnswer (base quote checkpoint index : Int) : String :=
  let s : Slot := ⟨base, quote, checkpoint, 0, 0⟩
  let s' := settle s index
  s!"settled {s'.quote} {s'.checkpoint} {claim s index} {claim s' index}"

def liquidationAnswer (collateral : Int) (target buffer penalty requested minSize : Nat)
    (rows : List (Bool × Position)) : Option String := do
  let seat : Seat := ⟨collateral, rows.map (·.2)⟩
  let live : Nat → Bool := fun m => rows.any fun r => r.2.market == m && r.1
  let p ← seat.find target
  let restore := match restoreLots live seat p buffer penalty with
    | some n => toString n
    | none => "none"
  let size := liquidationSize live seat p buffer penalty requested minSize
  let mark := p.mkt.mark.toNat
  let perLot := penaltyPerLot (countedEquity live seat) mark penalty p.slot.base.natAbs
  some s!"liquidation {flag (canLiquidate live seat target)} {restore} {size} {perLot} {fullPenalty mark penalty}"

def answer (line : String) : Option String :=
  match line.splitOn " " with
  | ["settle", base, quote, checkpoint, index] => do
    some (settleAnswer (← base.toInt?) (← quote.toInt?) (← checkpoint.toInt?) (← index.toInt?))
  | "claims" :: index :: count :: rest => do
    let slots ← chunks 3 parseSlot rest
    if slots.length != (← count.toNat?) then none else
    let f ← index.toInt?
    some s!"claims {sumClaims slots f} {sumBase slots}"
  | "liquidate" :: collateral :: target :: buffer :: penalty :: requested :: minSize :: count ::
      rest => do
    let rows ← chunks 12 parsePosition rest
    if rows.length != (← count.toNat?) then none else
    liquidationAnswer (← collateral.toInt?) (← target.toNat?) (← buffer.toNat?)
      (← penalty.toNat?) (← requested.toNat?) (← minSize.toNat?) rows
  | _ => none

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  output.putStrLn ((answer line).getD s!"error {line}")
  output.flush
  serve input output

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout)
