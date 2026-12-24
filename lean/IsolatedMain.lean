import NoirWire.Isolated

/-!
# Isolated margin as a program

Reads one operation per line from stdin and answers each with one line, then the account
on a second line. A Rust seat with one isolated slot, its insurance and fee seats and the
market's recorded shortfall is driven by the same operations and must answer identically.
Requirements are times 10,000. Flags are `0` or `1`.

```
acct <collateral> <cash> <in use> <value> <req> <cross value> <cross req> <insurance>
     <fees> <recorded> <isolated>          answers  ok
fund <amount> <inflow open> <shortfall recorded> <oracle incident>
remove <amount> <mark usable>
trade <into bucket> <in use> <value> <req>
fee <amount>
shortfall
close
cover
join
```

Every operation but `acct` answers `ok` or `refused <reason>`, the reasons being the
`Refusal` names. The account line, `world` being every other seat together, starting at 0:

```
state <collateral> <cash> <in use> <insurance> <fees> <world> <recorded> <isolated> <total>
```

A line that is not an operation answers `error <line>` and no account line.
-/

open NoirWire.Isolated

def flag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def bit (b : Bool) : String := if b then "1" else "0"

def refusalName : Refusal → String
  | .zeroAmount => "zero_amount"
  | .notIsolated => "not_isolated"
  | .inflowClosed => "inflow_closed"
  | .shortfallOutstanding => "shortfall_outstanding"
  | .oracleIncident => "oracle_incident"
  | .insufficientCollateral => "insufficient_collateral"
  | .insufficientMargin => "insufficient_margin"
  | .bucketShort => "bucket_short"
  | .stalePrice => "stale_price"
  | .marginModeLocked => "margin_mode_locked"
  | .debtOutstanding => "debt_outstanding"

def stateLine (a : Acct) : String :=
  s!"state {a.collateral} {a.cash} {bit a.inUse} {a.insurance} {a.fees} {a.world} " ++
    s!"{a.recorded} {bit a.isolated} {total a}"

def parseOp : List String → Option Op
  | ["fund", amount, inflow, shortfall, incident] =>
    match amount.toInt?, flag inflow, flag shortfall, flag incident with
    | some x, some i, some s, some o => some (.fund x i s o)
    | _, _, _, _ => none
  | ["remove", amount, usable] =>
    match amount.toInt?, flag usable with
    | some x, some u => some (.remove x u)
    | _, _ => none
  | ["trade", x, inUse, value, req] =>
    match x.toInt?, flag inUse, value.toInt?, req.toInt? with
    | some x, some u, some v, some r => some (.trade x u v r)
    | _, _, _, _ => none
  | ["fee", f] => f.toInt?.map .fee
  | ["shortfall"] => some .shortfall
  | ["close"] => some .close
  | ["cover"] => some .cover
  | ["join"] => some .join
  | _ => none

def answer (a : Acct) (line : String) : String × Option Acct :=
  match line.splitOn " " with
  | ["acct", c, cash, inUse, value, req, cv, cr, ins, fees, rec, iso] =>
    match c.toInt?, cash.toInt?, flag inUse, value.toInt?, req.toInt?, cv.toInt?, cr.toInt?,
        ins.toInt?, fees.toInt?, rec.toInt?, flag iso with
    | some c, some cash, some u, some v, some r, some cv, some cr, some ins, some fees,
        some rec, some iso =>
      ("ok", some { collateral := c, cash := cash, inUse := u, value := v, req := r,
                    crossValue := cv, crossReq := cr, insurance := ins, fees := fees,
                    world := 0, recorded := rec, isolated := iso })
    | _, _, _, _, _, _, _, _, _, _, _ => (s!"error {line}", none)
  | words =>
    match parseOp words with
    | none => (s!"error {line}", none)
    | some o =>
      match step a o with
      | .ok b => ("ok", some b)
      | .error r => (s!"refused {refusalName r}", some a)

partial def serve (a : Acct) (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, next) := answer a line
  output.putStrLn reply
  match next with
  | some b =>
    output.putStrLn (stateLine b)
    output.flush
    serve b input output
  | none =>
    output.flush
    serve a input output

def main : IO Unit := do
  let fresh : Acct :=
    { collateral := 0, cash := 0, inUse := false, value := 0, req := 0, crossValue := 0,
      crossReq := 0, insurance := 0, fees := 0, world := 0, recorded := 0, isolated := true }
  serve fresh (← IO.getStdin) (← IO.getStdout)
