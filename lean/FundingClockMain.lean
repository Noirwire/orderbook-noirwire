import NoirWire.FundingClock

/-!
# The funding clock as a program

Reads one operation per line from stdin and answers each with one line, then the state on
a second line for `start`, `book` and `settle`. A Rust funding clock and book header are
fed the same operations and must answer identically. A fresh clock is all zero.

```
start <now> <interval>                    answers  ok
book <index> <carry>                      answers  ok
settle <now> <session open 0|1> <market paused 0|1> <changes> <paused before 0|1>
       <paused now 0|1> <last change> <previous change> <interval> <mark> <publish time>
       <max price age> <healthy 0|1> <users net lots> <base> <skew max> <scale>
       <mult ppm> <cap bps>                answers  ended <steps>
apply <index> <carry> <units> <count>     answers  apply <index> <carry>
units <mark> <rate> <open seconds>        answers  units <units>
```

`start` starts the clock at `now` (`start_clock`): the first step ends on the first
multiple of the interval after `now`. `book` sets the market's funding index and carry.
`settle` is `settle_clock` at `now`: `<changes>` is how many times the exchange's pause
changed since the last settle, `<paused before>` the pause the last settle saw, and the
two change times the exchange's record holds. The users' net lots are minus the clock's
`house_net_lots`. `ended` is the number of steps that ended. `apply` is `apply_steps` and
`units` is `step_units`, on unbounded integers. A line that is not an operation answers
`error <line>`. The state line, after `start`, `book` and `settle`:

```
state <due> <touch> <stepped at> <rate> <integral> <open seconds> <index> <carry>
```
-/

open NoirWire.FundingClock NoirWire.FundingRate

def parseFlag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def stateLine (s : St) : String :=
  s!"state {s.due} {s.touch} {s.steppedAt} {s.book.rate} {s.integral} {s.openSeconds} " ++
    s!"{s.book.index} {s.book.carry}"

def startAt (now interval : Int) (s : St) : St :=
  let due := (now / interval + 1) * interval
  { s with due := due, touch := now, steppedAt := now, integral := 0, openSeconds := 0,
           book := { s.book with rate := 0 } }

def parseInts (xs : List String) : Option (List Int) := xs.mapM String.toInt?

def answer (s : St) (line : String) : String × Option St :=
  match line.splitOn " " with
  | ["start", now, interval] =>
    match now.toInt?, interval.toInt? with
    | some n, some i =>
      if i ≤ 0 then (s!"error {line}", none) else ("ok", some (startAt n i s))
    | _, _ => (s!"error {line}", none)
  | ["book", index, carry] =>
    match index.toInt?, carry.toInt? with
    | some i, some c => ("ok", some { s with book := { s.book with index := i, carry := c } })
    | _, _ => (s!"error {line}", none)
  | "settle" :: now :: session :: marketPaused :: changes :: before :: paused :: rest =>
    match now.toInt?, parseFlag session, parseFlag marketPaused, changes.toNat?,
        parseFlag before, parseFlag paused, parseInts rest with
    | some now, some session, some mp, some n, some before, some paused,
        some [last, previous, interval, mark, publish, maxAge, healthy, net, base, smax, scale,
          mult, cap] =>
      if interval ≤ 0 ∨ mark < 0 ∨ base < 0 ∨ smax < 0 ∨ scale < 0 ∨ mult < 0 ∨ cap < 0 ∨
          (healthy ≠ 0 ∧ healthy ≠ 1) then (s!"error {line}", none)
      else
        let c : Inputs :=
          { interval := interval, mark := mark.toNat, publish := publish, maxAge := maxAge,
            healthy := healthy == 1,
            params := { base := base.toNat, skewMax := smax.toNat, scale := scale.toNat,
                        mult := mult.toNat, cap := cap.toNat },
            netLots := net }
        let steps := if now ≤ s.touch then 0 else ended c now s
        let s' := settleClock c (session && !mp) n before paused
          { last := last, previous := previous } now s
        (s!"ended {steps}", some s')
    | _, _, _, _, _, _, _ => (s!"error {line}", none)
  | ["apply", index, carry, u, n] =>
    match index.toInt?, carry.toInt?, u.toInt?, n.toNat? with
    | some i, some c, some u, some n =>
      let (i', c') := applySteps i c u n
      (s!"apply {i'} {c'}", none)
    | _, _, _, _ => (s!"error {line}", none)
  | ["units", mark, r, secs] =>
    match mark.toNat?, r.toInt?, secs.toInt? with
    | some m, some r, some secs => (s!"units {units m r secs}", none)
    | _, _, _ => (s!"error {line}", none)
  | _ => (s!"error {line}", none)

partial def serve (s : St) (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, next) := answer s line
  output.putStrLn reply
  match next with
  | some s' =>
    output.putStrLn (stateLine s')
    output.flush
    serve s' input output
  | none =>
    output.flush
    serve s input output

def main : IO Unit := do
  let fresh : St :=
    { due := 0, touch := 0, steppedAt := 0, integral := 0, openSeconds := 0,
      book := { index := 0, carry := 0, rate := 0 } }
  serve fresh (← IO.getStdin) (← IO.getStdout)
