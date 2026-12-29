import NoirWire.Loss

/-!
# The profit wait as a program

Reads one line at a time from stdin. The first line is the configuration; every later line
is one operation, answered with exactly two lines: the result, then the state after it. A
Rust harness drives the engine's principal, row stamping and withdrawal checks with the same
operations and must answer identically.

```
config <seats> <markets> <wait> <now> <maxAge>:<imBps>:<mark>:<group> ...   one a market
```

answers `ok` and the state. `wait` is the setting; the wait applied is never below 3,600.
`group` is the market's group: 0 crypto, 1 stocks and indices, 2 metals. Seats, markets
and groups count from 0; bit 15 starts closed. The operations:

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
claim <s> <a>            a vault claim of a credited to collateral; binds every group
leave <s> <a>            a collateral withdrawal of a that empties the seat, which is given
                         back with it
group <m> <g>            the market moves to group g; refused while its row is unsettled,
                         carries an owing mark or is inside its wait, unless g is its group
gate <on|off>            bit 15, the group-scoped wait; refused to open while today's
                         exchange-wide wait holds
```

Each answers `ok` (or `ok <seat>`) or `refused`, which changes nothing. The state line:

```
state <now> <waiting 0|1> <bit15 0|1> <waitAll 0|1> <group waits>
      then per market
        <m>:<closed>:<paused>:<wound>:<debt>:<owing>:<fresh>:<unsettled>:<settledAt>:<group>
      then per page p<p>:<wide_at>
      then per seat <s>:<open>:<collateral>:<spot>:<principal>:<limit>:<bits>:<waits>
```

on one line, flags as 0 or 1, `paused` the market's status, `wound` its wind-down,
`unsettled` read at the moment (`unsettledAt`), `limit` the largest collateral withdrawal
the seat may make. `waiting` is the exchange-wide wait of today, `waitAll` the wait that
holds every seat under bit 15, `group waits` three flags for groups 0, 1 and 2 (the mask a
trade result writes), `bits` the seat's three wait bits in the same order, `waits` whether
the seat's profit waits. A page holds 8 markets (market m is on page m / 8); every page that
holds a market is listed. The group fields are given whatever bit 15 holds; every one of
them, like `unsettled`, is read at the moment.
A line that is not an operation, or a first line that is not a configuration, answers
`error <line>` and no state line.
-/

open NoirWire.Loss

def flag (b : Bool) : String := if b then "1" else "0"

/-- The market groups the engine knows: crypto, stocks and indices, metals. -/
def GROUPS : Nat := 3

def parseGroup (s : String) : Option Nat := do
  let g ← s.toNat?
  if g < GROUPS then some g else none

def flags (p : Nat → Bool) : String := String.join ((List.range GROUPS).map (fun g => flag (p g)))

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
  | ["claim", s, a] => do some (.claim (← s.toNat?) (← a.toNat?))
  | ["leave", s, a] => do some (.leave (← s.toNat?) (← a.toNat?))
  | ["group", m, g] => do some (.regroup (← m.toNat?) (← parseGroup g))
  | ["gate", "on"] => some (.gate true)
  | ["gate", "off"] => some (.gate false)
  | _ => none

def parseMarket (s : String) : Option MarketConfig :=
  match s.splitOn ":" with
  | [a, i, m, g] => do
    some { maxAge := (← a.toNat?), imBps := (← i.toNat?), mark := (← m.toNat?),
           group := (← parseGroup g) }
  | _ => none

def parseConfig : List String → Option State
  | "config" :: s :: m :: w :: n :: markets => do
    let nS ← s.toNat?
    let nM ← m.toNat?
    let cfgs ← markets.mapM parseMarket
    if cfgs.length ≠ nM then none
    let blankMarket : MarketConfig := { maxAge := 0, imBps := 0, mark := 0, group := 0 }
    some (init nS nM (← w.toNat?) (← n.toNat?) (fun k => cfgs.getD k blankMarket))
  | _ => none

def marketField (st : State) (m : Nat) : String :=
  let r := st.row m
  s!"{m}:{flag r.closed}:{flag r.halted}:{flag r.wound}:{flag r.debt}:{flag r.owing}:" ++
    s!"{flag (r.fresh st.now)}:{flag (r.unsettledAt st.now)}:{r.settledAt}:{r.group}"

def pageField (st : State) (p : Nat) : String := s!"p{p}:{st.wide p}"

def seatField (st : State) (s : Nat) : String :=
  let x := st.seat s
  s!"{s}:{flag x.isOpen}:{x.collateral}:{x.spot}:{x.principal}:{limit st s}:" ++
    s!"{flags x.bits}:{flag (seatWaits st s)}"

def stateLine (st : State) : String :=
  let head := s!"state {st.now} {flag (waiting st)} {flag st.groupWait} {flag (waitAll st)} " ++
    flags (waitG st)
  let pages := (st.nM + ROWS_PER_PAGE - 1) / ROWS_PER_PAGE
  " ".intercalate
    (head :: (List.range st.nM).map (marketField st) ++ (List.range pages).map (pageField st) ++
      (List.range st.nS).map (seatField st))

/-- `f` at `i`, read from `table` below its size. -/
def lookup {α : Type} (table : Array α) (f : Nat → α) (i : Nat) : α :=
  if h : i < table.size then table[i] else f i

/-- The state with every row, seat, seat's bits and page read once and kept in a table: the
same state, so the same answers. The model builds its rows, seats and pages as functions over
the state before, so without the tables each read of a long run would evaluate every earlier
step again. -/
def settled (st : State) : IO State := do
  let rows := Array.ofFn (n := st.nM) (fun i => st.row i.val)
  let seats := Array.ofFn (n := st.nS) (fun i =>
    let x := st.seat i.val
    { x with bits := lookup (Array.ofFn (n := GROUPS) (fun g => x.bits g.val)) x.bits })
  let pages := Array.ofFn (n := (st.nM + ROWS_PER_PAGE - 1) / ROWS_PER_PAGE)
    (fun i => st.wide i.val)
  pure { st with
    row := lookup rows st.row
    seat := lookup seats st.seat
    wide := lookup pages st.wide }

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
    let st' ← settled st'
    output.putStrLn "ok"
    output.putStrLn (stateLine st')
    output.flush
    serve input output (some st')
  | some st, _, some op =>
    let (reply, st') := answer st op
    let st' ← settled st'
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
