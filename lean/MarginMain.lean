import NoirWire.Perp

/-!
# The margin rules as a program

Reads one seat per line from stdin and answers each with a block of lines ending in
`end`. The Rust engine is fed the same seat and must answer identically.

```
seat <collateral> <target|-> <count> then per position, in slot order:
  <market> <base> <quote> <checkpoint> <open bids> <open asks> <mark> <im bps> <mm bps>
  <funding index> <usable 0|1>
```

`usable` is 1 when the position's market is healthy with a fresh mark. `target` is the
market a liquidation is asked about, or `-` for none. The answer:

```
equity <value> <magnitude> <unpriced>
initial <atoms> <magnitude> <unpriced>
maintenance <atoms> <magnitude> <unpriced>
compare <lt|eq|gt>                  equity * 10000 against the maintenance requirement
liquidatable <0|1> <magnitude> <unpriced>      only when a target is given
```

`initial` and `maintenance` are the proven times-10,000 figures divided by 10,000 and
rounded up, as the engine's public functions return them. `magnitude` is the largest
intermediate the engine's checked `i128` arithmetic passes through, in unbounded
integers, as `x` for `x >= 0` and `-x - 1` otherwise, so that it is at most `2^127 - 1`
exactly when every intermediate fits. `unpriced` is 1 when the engine reads a mark of
zero on a slot it must value, which it refuses.
-/

open NoirWire.Perp

structure Row where
  usable : Bool
  pos : Position

def mag (x : Int) : Nat := if 0 ≤ x then x.toNat else (-x - 1).toNat

def maxMag (l : List Int) : Nat := l.foldl (fun m x => max m (mag x)) 0

def bps : Int := 10000

def active (s : Slot) : Bool := s.base != 0 || s.quote != 0

/-- Every intermediate of `equity_of`, in slot order, and the running total. -/
def equitySteps (collateral : Int) (rows : List Row) : List Int :=
  let step (acc : Int × List Int) (r : Row) : Int × List Int :=
    let p := r.pos
    if active p.slot then
      let moved := p.mkt.index - p.slot.checkpoint
      let value := p.slot.base * p.mkt.mark
      let unpaid := p.slot.base * moved
      let t1 := value + p.slot.quote
      let t2 := t1 - unpaid
      let total := acc.1 + t2
      (total, acc.2 ++ [moved, value, unpaid, t1, t2, total])
    else acc
  (rows.foldl step (collateral, [])).2

/-- Every intermediate of `margin_times_bps`, in slot order. `size` is the slot's size. -/
def marginSteps (size : Position → Int) (rate : Mkt → Int) (rows : List Row) : List Int :=
  let step (acc : Int × List Int) (r : Row) : Int × List Int :=
    let n := size r.pos
    if n == 0 then acc
    else
      let a := n * r.pos.mkt.mark
      let b := a * rate r.pos.mkt
      let total := acc.1 + b
      (total, acc.2 ++ [a, b, total])
  (rows.foldl step (0, [])).2

def initialSize (p : Position) : Int := worstCase p.slot
def maintenanceSize (p : Position) : Int := absLots p.slot

def roundUpAtoms (t : Int) : Int × List Int :=
  let whole := Int.tdiv t 10000
  let exact := whole * 10000 == t
  if exact then (whole, [whole * 10000]) else (whole + 1, [whole * 10000, whole + 1])

def seatOf (collateral : Int) (rows : List Row) : Seat :=
  ⟨collateral, rows.map (·.pos)⟩

def equityUnpriced (rows : List Row) : Bool :=
  rows.any fun r => active r.pos.slot && r.pos.mkt.mark == 0

/-- A market is usable when its row says healthy and fresh and its mark is priced. -/
def usableMarket (rows : List Row) (market : Nat) : Bool :=
  rows.any fun r => r.pos.market == market && r.usable && r.pos.mkt.mark != 0

def sizeUnpriced(size : Position → Int) (rows : List Row) : Bool :=
  rows.any fun r => size r.pos != 0 && r.pos.mkt.mark == 0

def flag (b : Bool) : String := if b then "1" else "0"

def parseRow (t : List String) : Option Row := do
  match t with
  | [market, base, quote, checkpoint, bid, ask, mark, im, mm, index, usable] =>
    let mkt : Mkt := ⟨← mark.toInt?, ← im.toInt?, ← mm.toInt?, ← index.toInt?⟩
    let slot : Slot := ⟨← base.toInt?, ← quote.toInt?, ← checkpoint.toInt?, ← bid.toInt?,
      ← ask.toInt?⟩
    some ⟨usable == "1", ⟨← market.toNat?, slot, mkt⟩⟩
  | _ => none

partial def parseRows : List String → Option (List Row)
  | [] => some []
  | t => do
    let head ← parseRow (t.take 11)
    let rest ← parseRows (t.drop 11)
    some (head :: rest)

def answer (collateral : Int) (target : Option Nat) (rows : List Row) : List String :=
  let seat := seatOf collateral rows
  let equityV := equity seat
  let equityM := maxMag (equitySteps collateral rows)
  let initSteps := marginSteps initialSize (·.imBps) rows
  let (initV, initR) := roundUpAtoms (initialTimesBps seat)
  let maintSteps := marginSteps maintenanceSize (·.mmBps) rows
  let (maintV, maintR) := roundUpAtoms (maintenanceTimesBps seat)
  let cmp :=
    if equityV * bps < maintenanceTimesBps seat then "lt"
    else if equityV * bps == maintenanceTimesBps seat then "eq" else "gt"
  let base := [
    s!"equity {equityV} {equityM} {flag (equityUnpriced rows)}",
    s!"initial {initV} {maxMag (initSteps ++ initR)} {flag (sizeUnpriced initialSize rows)}",
    s!"maintenance {maintV} {maxMag (maintSteps ++ maintR)} {flag (sizeUnpriced maintenanceSize rows)}",
    s!"compare {cmp}"]
  match target with
  | none => base
  | some t =>
    match rows.find? (·.pos.market == t) with
    | none => base ++ ["liquidatable 0 0 1"]
    | some tr =>
      let targetUnpriced := tr.pos.mkt.mark == 0
      if targetUnpriced then base ++ ["liquidatable 0 0 1"]
      else if !usableEverywhere (usableMarket rows) seat t then base ++ ["liquidatable 0 0 0"]
      else
        let steps := equitySteps collateral rows ++ marginSteps maintenanceSize (·.mmBps) rows
          ++ [equityV * bps]
        base ++ [s!"liquidatable {flag (isLiquidatable (usableMarket rows) seat t)} {maxMag steps} {flag (equityUnpriced rows)}"]

def parseQuery (line : String) : Option (Int × Option Nat × List Row) :=
  match line.splitOn " " with
  | "seat" :: collateral :: target :: count :: rest => do
    let rows ← parseRows rest
    let n ← count.toNat?
    if rows.length != n then none else
    let tgt ← if target == "-" then some none else (some <$> target.toNat?)
    some (← collateral.toInt?, tgt, rows)
  | _ => none

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let reply :=
    match parseQuery line with
    | some (collateral, target, rows) => answer collateral target rows
    | none => [s!"error {line}"]
  for l in reply do
    output.putStrLn l
  output.putStrLn "end"
  output.flush
  serve input output

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout)
