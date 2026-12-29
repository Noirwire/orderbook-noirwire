import NoirWire.Loss

/-!
# The profit wait as a program

Reads one line at a time from stdin. The first line is the configuration; every later line
is one operation, answered with exactly two lines: the result, then the state after it. A
Rust harness drives the engine's principal, row stamping and withdrawal checks with the same
operations and must answer identically.

```
config <seats> <markets> <wait> <now> <maxAge>:<imBps>:<mark> ...   one triple a market
```

answers `ok` and the state. `wait` is the setting; the wait applied is never below 3,600.
Seats and markets count from 0. The operations:

```
deposit <s> <a>          collateral deposit
spot <s> <a>             spot deposit
withdraw <s> <a>         collateral withdrawal
spotout <s> <a>          spot withdrawal
out <s> <a>              move from collateral to spot
in <s> <a>               move from spot to collateral
gain <s> <a>             a trade result credited to collateral
lose <s> <a>             a trade result debited from collateral
trade <s> <m> <q> <p>    q lots (signed) of market m at price p onto the seat's position
giveback <s>             the seat given back, if it holds nothing
retake                   a new owner takes the seat given back last; answers ok <seat>
tick <d>                 the clock moves d seconds
close <m> | open <m>     the market's session
pause <m> | resume <m>   the market's status, paused or active
price <m> <x>            a fresh price x, published now
health <m> <healthy|settling|dislocated>
record <m> <x>           the market's recorded shortfall becomes x
takeover <ids>           a takeover leaves a debt on these markets (comma separated, - for none)
owe <ids>                a takeover or a settlement leaves a debt on a leg that may still act
                         on these markets, which take the owing mark
winddown <m>             the market's wind-down starts
settle <s> <ids>         the seat's leg on its wound-down market is settled at the mark,
                         leaving a debt on these markets
```

Each answers `ok` (or `ok <seat>`) or `refused`, which changes nothing. The state line:

```
state <now> <waiting 0|1>
      then per market <m>:<closed>:<paused>:<wound>:<debt>:<owing>:<fresh>:<unsettled>:<settledAt>
      then per seat <s>:<open>:<collateral>:<spot>:<principal>:<limit>
```

on one line, flags as 0 or 1, `paused` the market's status, `wound` its wind-down,
`unsettled` read at the moment (`unsettledAt`), `limit` the largest collateral withdrawal
the seat may make.
A line that is not an operation, or a first line that is not a configuration, answers
`error <line>` and no state line.
-/

open NoirWire.Loss

def flag (b : Bool) : String := if b then "1" else "0"

def parseHealth : String → Option Health
  | "healthy" => some .healthy
  | "settling" => some .settling
  | "dislocated" => some .dislocated
  | _ => none

def parseIds (s : String) : Option (List Nat) :=
  if s = "-" then some [] else (s.splitOn ",").mapM String.toNat?

def parseOp : List String → Option Op
  | ["deposit", s, a] => do some (.deposit (← s.toNat?) (← a.toNat?))
  | ["spot", s, a] => do some (.depositSpot (← s.toNat?) (← a.toNat?))
  | ["withdraw", s, a] => do some (.withdraw (← s.toNat?) (← a.toNat?))
  | ["spotout", s, a] => do some (.withdrawSpot (← s.toNat?) (← a.toNat?))
  | ["out", s, a] => do some (.moveOut (← s.toNat?) (← a.toNat?))
  | ["in", s, a] => do some (.moveIn (← s.toNat?) (← a.toNat?))
  | ["gain", s, a] => do some (.gain (← s.toNat?) (← a.toNat?))
  | ["lose", s, a] => do some (.lose (← s.toNat?) (← a.toNat?))
  | ["trade", s, m, q, p] => do some (.trade (← s.toNat?) (← m.toNat?) (← q.toInt?) (← p.toNat?))
  | ["giveback", s] => do some (.giveBack (← s.toNat?))
  | ["retake"] => some .retake
  | ["tick", d] => do some (.tick (← d.toNat?))
  | ["close", m] => do some (.closeMarket (← m.toNat?))
  | ["open", m] => do some (.openMarket (← m.toNat?))
  | ["pause", m] => do some (.halt (← m.toNat?))
  | ["resume", m] => do some (.resume (← m.toNat?))
  | ["price", m, x] => do some (.price (← m.toNat?) (← x.toNat?))
  | ["health", m, h] => do some (.health (← m.toNat?) (← parseHealth h))
  | ["record", m, x] => do some (.record (← m.toNat?) (← x.toNat?))
  | ["takeover", ids] => do some (.takeover (← parseIds ids))
  | ["owe", ids] => do some (.owe (← parseIds ids))
  | ["winddown", m] => do some (.windDown (← m.toNat?))
  | ["settle", s, ids] => do some (.settle (← s.toNat?) (← parseIds ids))
  | _ => none

def parseMarket (s : String) : Option MarketConfig :=
  match s.splitOn ":" with
  | [a, i, m] => do some { maxAge := (← a.toNat?), imBps := (← i.toNat?), mark := (← m.toNat?) }
  | _ => none

def parseConfig : List String → Option State
  | "config" :: s :: m :: w :: n :: markets => do
    let nS ← s.toNat?
    let nM ← m.toNat?
    let cfgs ← markets.mapM parseMarket
    if cfgs.length ≠ nM then none
    let blankMarket : MarketConfig := { maxAge := 0, imBps := 0, mark := 0 }
    some (init nS nM (← w.toNat?) (← n.toNat?) (fun k => cfgs.getD k blankMarket))
  | _ => none

def marketField (st : State) (m : Nat) : String :=
  let r := st.row m
  s!"{m}:{flag r.closed}:{flag r.halted}:{flag r.wound}:{flag r.debt}:{flag r.owing}:" ++
    s!"{flag (r.fresh st.now)}:{flag (r.unsettledAt st.now)}:{r.settledAt}"

def seatField (st : State) (s : Nat) : String :=
  let x := st.seat s
  s!"{s}:{flag x.isOpen}:{x.collateral}:{x.spot}:{x.principal}:{limit st s}"

def stateLine (st : State) : String :=
  let head := s!"state {st.now} {flag (waiting st)}"
  " ".intercalate
    (head :: (List.range st.nM).map (marketField st) ++ (List.range st.nS).map (seatField st))

def answer (st : State) (op : Op) : String × State :=
  match step st op, op, st.free with
  | some st', .retake, h :: _ => (s!"ok {h}", st')
  | some st', _, _ => ("ok", st')
  | none, _, _ => ("refused", st)

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (st : Option State) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let words := line.splitOn " "
  match st, parseConfig words, (parseOp words) with
  | none, some st', _ =>
    output.putStrLn "ok"
    output.putStrLn (stateLine st')
    output.flush
    serve input output (some st')
  | some st, _, some op =>
    let (reply, st') := answer st op
    output.putStrLn reply
    output.putStrLn (stateLine st')
    output.flush
    serve input output (some st')
  | _, _, _ =>
    output.putStrLn s!"error {line}"
    output.flush
    serve input output st

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) none
