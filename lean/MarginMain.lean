import NoirWire.Perp

/-!
# The margin rules as a program

Reads one seat per line from stdin and answers each with a block of lines ending in
`end`. The Rust engine is fed the same seat and must answer identically.

```
seat <collateral> <target|-> <count> then per position, in slot order:
  <market> <base> <quote> <checkpoint> <open bids> <open asks> <mark> <im bps> <mm bps>
  <funding index> <usable 0|1> <gap bps> <wound 0|1>
```

`usable` is 1 when the position's market is healthy with a fresh mark, so its mark may
act. `gap bps` is its group's planned gap; a liquidation counts a position whose mark may
not act across that gap, never less than `MIN_GAP_BPS`. `wound` is 1 when the market is
wound down: its mark is the settlement price, which never acts, and the position counts at
it across no gap, a loss in full and a profit as zero. `target` is the market a liquidation
is asked about, or `-` for none. The answer:

```
equity <value> <magnitude> <unpriced>
initial <atoms> <magnitude> <unpriced>
maintenance <atoms> <magnitude> <unpriced>
compare <lt|eq|gt>                  equity * 10000 against the maintenance requirement
liquidatable <0|1> <magnitude> <unpriced>      only when a target is given
```

`initial` and `maintenance` are the proven times-10,000 figures divided by 10,000 and
rounded up, as the engine's public functions return them. `liquidatable` reads counted
equity against maintenance (`isLiquidatable`). `magnitude` is the largest intermediate the
engine's checked arithmetic passes through, in unbounded integers, as `x` for `x >= 0` and
`-x - 1` otherwise, so that it is at most `2^127 - 1` exactly when every intermediate
fits. `unpriced` is 1 when the engine reads a mark of zero on a slot it must value, which
it refuses; counted equity values such a slot at its edge, so for `liquidatable` only the
target's own mark counts.
-/

open NoirWire.Perp

structure Row where
  usable : Bool
  pos : Position

def mag (x : Int) : Nat := if 0 ≤ x then x.toNat else (-x - 1).toNat

def maxMag (l : List Int) : Nat := l.foldl (fun m x => max m (mag x)) 0

def bps : Int := 10000

/-- sizing.rs: `MIN_GAP_BPS`, the least gap a position whose mark may not act is counted
across. -/
def minGapBps : Nat := 500

def active (s : Slot) : Bool := s.base != 0 || s.quote != 0

/-- Every intermediate of the engine's equity sum, in slot order, and the running total:
`equity_of` when every market may act, `counted_equity` under `live`. A position whose mark
may not act is valued at its edge and counts at most zero. A short's edge must fit `u64`; it
is listed times `2^63`, which is at most `2^127 - 1` exactly when it does. -/
def equitySteps (live : Nat → Bool) (collateral : Int) (rows : List Row) : List Int :=
  let step (acc : Int × List Int) (r : Row) : Int × List Int :=
    let p := r.pos
    if active p.slot then
      let unpriced := !live p.market && p.slot.base != 0
      let price := if unpriced then edgePrice p else p.mkt.mark
      let edge := if unpriced && decide (p.slot.base < 0) then [price * 2 ^ 63] else []
      let moved := p.mkt.index - p.slot.checkpoint
      let value := p.slot.base * price
      let unpaid := p.slot.base * moved
      let t1 := value + p.slot.quote
      let t2 := t1 - unpaid
      let total := acc.1 + if unpriced then min 0 t2 else t2
      (total, acc.2 ++ edge ++ [moved, value, unpaid, t1, t2, total])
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

def unpriced (needed : Position → Bool) (rows : List Row) : Bool :=
  rows.any fun r => needed r.pos && r.pos.mkt.mark == 0

def equityUnpriced : List Row → Bool := unpriced (active ·.slot)

/-- A market is usable when its row says healthy and fresh and its mark is priced. -/
def usableMarket (rows : List Row) (market : Nat) : Bool :=
  rows.any fun r => r.pos.market == market && r.usable && r.pos.mkt.mark != 0

def flag (b : Bool) : String := if b then "1" else "0"

/-- The gap a position whose mark may not act is counted across: none on a wound-down
market, else its group's planned gap, never less than `MIN_GAP_BPS`. -/
def countedGap (gap : Nat) (wound : Bool) : Nat := if wound then 0 else max gap minGapBps

def parseRow (t : List String) : Option Row := do
  match t with
  | [market, base, quote, checkpoint, bid, ask, mark, im, mm, index, usable, gap, wound] =>
    let mkt : Mkt := ⟨← mark.toInt?, ← im.toInt?, ← mm.toInt?, ← index.toInt?,
      countedGap (← gap.toNat?) (wound == "1")⟩
    let slot : Slot := ⟨← base.toInt?, ← quote.toInt?, ← checkpoint.toInt?, ← bid.toInt?,
      ← ask.toInt?⟩
    some ⟨usable == "1", ⟨← market.toNat?, slot, mkt⟩⟩
  | _ => none

partial def parseRows : List String → Option (List Row)
  | [] => some []
  | t => do
    let head ← parseRow (t.take 13)
    let rest ← parseRows (t.drop 13)
    some (head :: rest)

def answer (collateral : Int) (target : Option Nat) (rows : List Row) : List String :=
  let seat := seatOf collateral rows
  let equityV := equity seat
  let equityM := maxMag (equitySteps (fun _ => true) collateral rows)
  let initSteps := marginSteps initialSize (·.imBps) rows
  let (initV, initR) := roundUpAtoms (initialTimesBps seat)
  let maintSteps := marginSteps maintenanceSize (·.mmBps) rows
  let (maintV, maintR) := roundUpAtoms (maintenanceTimesBps seat)
  let cmp :=
    if equityV * bps < maintenanceTimesBps seat then "lt"
    else if equityV * bps == maintenanceTimesBps seat then "eq" else "gt"
  let base := [
    s!"equity {equityV} {equityM} {flag (equityUnpriced rows)}",
    s!"initial {initV} {maxMag (initSteps ++ initR)} {flag (unpriced (initialSize · != 0) rows)}",
    s!"maintenance {maintV} {maxMag (maintSteps ++ maintR)} {flag (unpriced (maintenanceSize · != 0) rows)}",
    s!"compare {cmp}"]
  let live := usableMarket rows
  match target with
  | none => base
  | some t =>
    if (rows.find? (·.pos.market == t)).all (·.pos.mkt.mark == 0) then
      base ++ ["liquidatable 0 0 1"]
    else if !live t then base ++ ["liquidatable 0 0 0"]
    else
      let steps := equitySteps live collateral rows ++ maintSteps ++
        [countedEquity live seat * bps]
      base ++ [s!"liquidatable {flag (isLiquidatable live seat t)} {maxMag steps} 0"]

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
