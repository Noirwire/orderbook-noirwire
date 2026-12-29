import NoirWire.ExitFire

/-!
# Exit firing as a program

Reads one operation per line from stdin and answers each with one line, on one market that
starts empty at mark 1,000, with retries `RETRY` seconds on. The engine is sent the same
operations and must give the same answers.

```
mark <price>                                   answers  ok
trade <seat> <signed lots>                     answers  ok
set <seat> <tp|sl> <trigger> <size, 0 whole>   answers  set <1 set | 0 refused>
order <seat> <seq> <bid 0|1> <price> <lots> <count> then per exit  <tp|sl> <trigger> <share bps>
  answers  order 0 when refused, else order 1 then per exit <1 made | 0 not, best effort>
fill <bid 0|1> <lots>                          answers  fill <seq of the order filled | none>
cancel <seq>                                   answers  ok
pass <max>                                     answers  pass <records fired> <lots closed>
show <seat>
  answers  show <lots> <count> then per live exit, in list order,
           <kind 1 take profit | 2 stop loss> <trigger> <state 1 waiting | 2 armed | 3 retry>
           <executed> <armed> <cum> <size> <share bps>
```

`fill` takes `lots` of the best resting order on the bid side (or the ask side), at most
what it has left. A line that is not an operation answers `error <line>`.
-/

open NoirWire.ExitFire

def RETRY : Nat := 10

def parseKind : String → Option Kind
  | "tp" => some .tp
  | "sl" => some .sl
  | _ => none

def kindCode : Kind → Nat
  | .tp => 1
  | .sl => 2

def parseSpecs : List String → Option (List Spec)
  | [] => some []
  | kind :: trigger :: share :: rest => do
    let sp : Spec := ⟨← parseKind kind, ← trigger.toNat?, 0, ← share.toNat?⟩
    some (sp :: (← parseSpecs rest))
  | _ => none

def view (s : St) (r : Rec) : Option String :=
  let fields (state armed : Nat) :=
    s!"{kindCode r.kind} {r.trigger} {state} {r.executed} {armed} {r.cum} {r.size} {r.share}"
  match judge s r with
  | .stale => none
  | .waiting => some (fields 1 0)
  | .live b => some (fields (if r.retryAt != 0 then 3 else 2) (armed r b.natAbs))

def shown (s : St) (seat : Nat) : String :=
  let views := (s.recs.filter (·.seat == seat)).filterMap (view s)
  " ".intercalate (s!"show {(posOf s seat).base} {views.length}" :: views)

def step (s : St) (line : String) : Option (St × String) :=
  match line.splitOn " " with
  | ["mark", price] => do some (setMark s (← price.toNat?), "ok")
  | ["trade", seat, lots] => do some (trade s (← seat.toNat?) (← lots.toInt?), "ok")
  | ["set", seat, kind, trigger, size] => do
    let sp : Spec := ⟨← parseKind kind, ← trigger.toNat?, ← size.toNat?, 0⟩
    match setExit s (← seat.toNat?) sp with
    | some s' => some (s', "set 1")
    | none => some (s, "set 0")
  | "order" :: seat :: seq :: bid :: price :: lots :: count :: rest => do
    let specs ← parseSpecs rest
    if specs.length != (← count.toNat?) then none else
    let o : Order := ⟨← seq.toNat?, ← seat.toNat?, bid == "1", ← price.toNat?, ← lots.toNat?⟩
    let marks := (firsts (firstKinds s o.seat) specs).map fun x => if x.2 then "1" else "0"
    match attach s o specs with
    | some s' => some (s', " ".intercalate ("order 1" :: marks))
    | none => some (s, "order 0")
  | ["fill", bid, lots] => do
    let (s', o) := fill s (bid == "1") (← lots.toNat?)
    some (s', match o with
      | some o => s!"fill {o.seq}"
      | none => "fill none")
  | ["cancel", seq] => do some (cancel s (← seq.toNat?), "ok")
  | ["pass", max] => do
    let (s', fired) := pass RETRY (← max.toNat?) s
    some (s', s!"pass {fired.length} {(fired.map (·.2)).foldl (· + ·) 0}")
  | ["show", seat] => do some (s, shown s (← seat.toNat?))
  | _ => none

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (s : St) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  match step s line with
  | some (s', answer) =>
    output.putStrLn answer
    output.flush
    serve input output s'
  | none =>
    output.putStrLn s!"error {line}"
    output.flush
    serve input output s

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) ⟨1000, 0, 0, [], [], []⟩
