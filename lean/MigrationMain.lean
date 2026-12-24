import NoirWire.Migration

/-!
# The move to the next layout as a program

Reads one operation per line from stdin and answers each with exactly two lines: the result,
then the state after the operation. The exchange starts on the current layout, unpaused, with
no seat, no market, no trigger record and custody 0. A Rust harness that builds the same
seats, markets and trigger records on the current layout and then drives `freeze_v4`,
`clear_triggers_v4`, `count_seats_v4`, `migrate_meter_v4`, the account creations,
`activate_layout_v4` and `abort_migration_v4` (or the engine's `Census` and `Migration`
directly) must answer identically.

```
seat <open 0|1> <collateral> <available> <locked> <overflow> <isolated> [<slot> ...]   ok
reseat <index> <open 0|1> <collateral> <available> <locked> <overflow> <isolated> [<slot> ...]
market <perp 0|1> <funding> <open interest>                                          ok
fund <market> <funding> <open interest>                                              ok
trigger <market> <seat>                                                              ok
pause <0|1>                                                                          ok
custody <atoms>                                                                      ok
freeze | clear <market> | build <part> | count <seats> | meter <cap> | switch | abort ok
```

A slot is `<market>:<base>:<quote>:<checkpoint>:<lots>:<orders>`, with `market` the market id
plus one and 0 for an unused slot; `available` and `locked` are the seat's collateral token
spot balance; `overflow` its overflow count and `isolated` its isolated byte. `trigger` adds a
take profit or stop loss record of `seat` on the trigger book of perp market `market`.
`build <part>` creates one of the next layout's six other accounts, numbered 0 to 5. The
first seven operations are the current layout's and are refused with `err LayoutNotActive`
unless it runs; an index out of range, or a trigger on a market that is not a perp or a seat
that does not exist, answers `err SetupRefused`, which has no program counterpart. A refused
operation answers `err <Name>` and changes nothing. `Name` is the program's error:
`LayoutNotActive`, `MigrationNotPaused`, `MigrationMarketMismatch`, `MigrationStepOrder`,
`MigrationCountRange`, `MigrationSeatUnconvertible`, `MigrationTriggersLive`,
`MigrationSumMismatch`, `MigrationCapBelowBooked`, `MigrationCustodyShort`,
`MigrationIncomplete`. A line that is not an operation answers `error <line>`. The second
line, after every answer:

```
state <layout current|frozen|next> <paused 0|1> <custody> <seats frozen> <cursor>
      <finished 0|1> <owed> <collateral> <fees> <insurance> <booked> <meter cap or ->
      <cleared perp markets> then, per market, m<id>:<long>:<short>, then the trigger
      records as t<market>:<seat>
```

on one line.
-/

open NoirWire.Migration

def parseFlag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def parseSlot (s : String) : Option Slot :=
  match s.splitOn ":" with
  | [m, b, q, c, l, o] => do
    some { market := (← m.toNat?), base := (← b.toInt?), quote := (← q.toInt?),
           checkpoint := (← c.toInt?), lots := (← l.toNat?), orders := (← o.toNat?) }
  | _ => none

def parseSeat : List String → Option Seat
  | o :: c :: a :: l :: ov :: iso :: slots => do
    some { isOpen := (← parseFlag o), collateral := (← c.toInt?), avail := (← a.toInt?),
           locked := (← l.toInt?), overflow := (← ov.toNat?), isolated := (← iso.toNat?),
           slots := (← slots.mapM parseSlot) }
  | _ => none

def parseOp (line : String) : Option Op :=
  match line.splitOn " " with
  | "seat" :: rest => do some (.addSeat (← parseSeat rest))
  | "reseat" :: i :: rest => do some (.setSeat (← i.toNat?) (← parseSeat rest))
  | ["market", p, f, oi] =>
    do some (.addMarket { perp := (← parseFlag p), funding := (← f.toInt?), oi := (← oi.toNat?) })
  | ["fund", i, f, oi] => do some (.setMarket (← i.toNat?) (← f.toInt?) (← oi.toNat?))
  | ["trigger", m, s] => do some (.addTrigger (← m.toNat?) (← s.toNat?))
  | ["pause", p] => do some (.pause (← parseFlag p))
  | ["custody", c] => do some (.setCustody (← c.toNat?))
  | ["freeze"] => some .freeze
  | ["clear", m] => do some (.clear (← m.toNat?))
  | ["build", p] => do some (.build (← p.toNat?))
  | ["count", n] => do some (.count (← n.toNat?))
  | ["meter", c] => do some (.meter (← c.toNat?))
  | ["switch"] => some .switch
  | ["abort"] => some .abort
  | _ => none

def errName : Err → String
  | .layoutNotActive => "LayoutNotActive"
  | .badSetup => "SetupRefused"
  | .notPaused => "MigrationNotPaused"
  | .marketMismatch => "MigrationMarketMismatch"
  | .stepOrder => "MigrationStepOrder"
  | .countRange => "MigrationCountRange"
  | .unconvertible => "MigrationSeatUnconvertible"
  | .triggersLive => "MigrationTriggersLive"
  | .sumMismatch => "MigrationSumMismatch"
  | .capBelowBooked => "MigrationCapBelowBooked"
  | .custodyShort => "MigrationCustodyShort"
  | .incomplete => "MigrationIncomplete"

def outcomeLine : Outcome → String
  | .done => "ok"
  | .refused e => s!"err {errName e}"

def layoutName : Layout → String
  | .current => "current"
  | .frozen => "frozen"
  | .next => "next"

def flag (b : Bool) : Nat := if b then 1 else 0

def stateLine (σ : Mig) : String :=
  let c := σ.census
  let ms := σ.old.markets
  let cleared := ((List.range ms.length).filter
    (fun m => isPerp ms m && σ.cleared m)).length
  let cap := match σ.meter with
    | some (_, k) => toString k
    | none => "-"
  let head := s!"state {layoutName σ.layout} {flag σ.old.paused} {σ.old.custody} {σ.seats} " ++
    s!"{c.cursor} {flag c.finished} {c.owed} {c.collateral} {c.fees} {c.insurance} " ++
    s!"{σ.booked} {cap} {cleared}"
  let markets := (List.range ms.length).map (fun m => s!"m{m}:{c.long m}:{c.short m}")
  let trig := σ.old.trig.reverse.map (fun r => s!"t{r.1}:{r.2}")
  " ".intercalate (head :: markets ++ trig)

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (σ : Mig) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, σ') :=
    match parseOp line with
    | some op => let (τ, r) := σ.apply op; (outcomeLine r, τ)
    | none => (s!"error {line}", σ)
  output.putStrLn reply
  output.putStrLn (stateLine σ')
  output.flush
  serve input output σ'

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) Mig.init
