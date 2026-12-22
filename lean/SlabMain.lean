import NoirWire.Slab

/-!
# The slot pool as a program

Reads one operation per line from stdin and answers each with exactly two lines: the
result, then a summary of the pool after the operation. The Rust slot pool is fed the same
operations and must answer identically. The pool starts with capacity 0, both limits 0 and
reserve 0, so `grow`, `limit` and `reserve` come first.

```
claim <kind> <0|1>                   1 = privileged       answers  ok <index> <generation>
release <index> <generation> <kind>                       answers  ok
resolve <index> <generation> <kind>                       answers  true | false
grow <n>                                                  answers  ok
limit <kind> <n>                                          answers  ok
reserve <n>                                               answers  ok
```

`<kind>` is `position` or `exit`. A refused operation answers `err <Name>` with `Name` one
of `KindLimit`, `Full`, `ReserveOnly`, `Stale` (a release whose handle does not match a
live slot) or `Shrink` (a grow below the current capacity), and leaves the pool as it was.
A line that is not an operation answers `error <line>`. The second line, after every
answer:

```
state <capacity> <bump> <livePosition> <liveExit> <freeLen> <freeHead or ->
```
-/

open NoirWire.Slab

def parseKind : String → Option Kind
  | "position" => some .position
  | "exit" => some .exit
  | _ => none

def parseOp (line : String) : Option Op :=
  match line.splitOn " " with
  | ["claim", kind, pr] => do
    let privileged ← match pr with | "0" => some false | "1" => some true | _ => none
    some (.claim (← parseKind kind) privileged)
  | ["release", index, gen, kind] => do
    some (.release ⟨← index.toNat?, ← gen.toNat?, ← parseKind kind⟩)
  | ["resolve", index, gen, kind] => do
    some (.resolve ⟨← index.toNat?, ← gen.toNat?, ← parseKind kind⟩)
  | ["grow", n] => do some (.grow (← n.toNat?))
  | ["limit", kind, n] => do some (.setLimit (← parseKind kind) (← n.toNat?))
  | ["reserve", n] => do some (.setReserve (← n.toNat?))
  | _ => none

def errName : Err → String
  | .kindLimit => "KindLimit"
  | .full => "Full"
  | .reserveOnly => "ReserveOnly"
  | .stale => "Stale"
  | .shrink => "Shrink"

def outcomeLine : Outcome → String
  | .claimed h => s!"ok {h.index} {h.gen}"
  | .done => "ok"
  | .resolved b => if b then "true" else "false"
  | .refused e => s!"err {errName e}"

def stateLine (p : Pool) : String :=
  let head := match p.freeHead with | some i => toString i | none => "-"
  s!"state {p.capacity} {p.bump} {p.live .position} {p.live .exit} {p.freeLen} {head}"

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (p : Pool) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, p') :=
    match parseOp line with
    | some op => let (q, r) := apply p op; (outcomeLine r, q)
    | none => (s!"error {line}", p)
  output.putStrLn reply
  output.putStrLn (stateLine p')
  output.flush
  serve input output p'

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) (Pool.empty 0 (fun _ => 0) 0)
