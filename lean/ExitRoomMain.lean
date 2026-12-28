import NoirWire.ExitRoom

/-!
# Exit room as a program

Reads one operation per line from stdin and answers each with one line, then the heap's
counters on a second line. A Rust trigger heap driven through `reserve`,
`reserve_best_effort` and the matching releases, with the room each exit takes chosen as
`rooms` chooses it, must answer identically.

```
heap <capacity> <seats>        answers  ok          (an empty heap, no placeholders)
place <seat> <sl|tp>           answers  ok          (the seat's position holds the kind's place)
set <seat> <sl|tp>             answers  ok <place|guaranteed|best>  or  refused <reason>
remove <index>                 answers  ok  or  refused no_record   (index 0 is the newest)
grow                           answers  ok  or  refused grow        (the stated grow condition)
grow safe                      answers  ok  or  refused grow        (`growSafe`, the heap's
                                                                     `holds_ledger_of`)
```

Reasons: `no_seat`, `heap_full`, `best_effort_full`, `no_record`. The counter line:

```
state <records> <best effort> <best effort room> <seats>
```

A line that is not an operation answers `error <line>` and no counter line.
-/

open NoirWire.ExitRoom

def parseKind : String → Option Kind
  | "sl" => some .sl
  | "tp" => some .tp
  | _ => none

def roomName : Room → String
  | .place => "place"
  | .guaranteed => "guaranteed"
  | .best => "best"

def refusalName : Refusal → String
  | .noSeat => "no_seat"
  | .heapFull => "heap_full"
  | .bestEffortFull => "best_effort_full"
  | .noRecord => "no_record"

def stateLine (h : Heap) : String :=
  s!"state {h.records} {h.best} {bestRoom h} {h.seats}"

def answer (h : Heap) (line : String) : String × Option Heap :=
  match line.splitOn " " with
  | ["heap", cap, seats] =>
    match cap.toNat?, seats.toNat? with
    | some c, some n => ("ok", some (emptyHeap c n))
    | _, _ => (s!"error {line}", none)
  | ["place", seat, kind] =>
    match seat.toNat?, parseKind kind with
    | some s, some k =>
      if h.held.contains (s, k) then ("ok", some h)
      else ("ok", some { h with held := (s, k) :: h.held })
    | _, _ => (s!"error {line}", none)
  | ["set", seat, kind] =>
    match seat.toNat?, parseKind kind with
    | some s, some k =>
      let room := roomFor h s k
      match set h s k with
      | .ok h' => (s!"ok {roomName room}", some h')
      | .error e => (s!"refused {refusalName e}", some h)
    | _, _ => (s!"error {line}", none)
  | ["remove", index] =>
    match index.toNat? with
    | some i =>
      match remove h i with
      | .ok h' => ("ok", some h')
      | .error e => (s!"refused {refusalName e}", some h)
    | none => (s!"error {line}", none)
  | ["grow"] =>
    match growAsStated h with
    | some h' => ("ok", some h')
    | none => ("refused grow", some h)
  | ["grow", "safe"] =>
    match growSafe h with
    | some h' => ("ok", some h')
    | none => ("refused grow", some h)
  | _ => (s!"error {line}", none)

partial def serve (h : Heap) (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, next) := answer h line
  output.putStrLn reply
  match next with
  | some h' =>
    output.putStrLn (stateLine h')
    output.flush
    serve h' input output
  | none =>
    output.flush
    serve h input output

def main : IO Unit := do
  serve (emptyHeap 0 0) (← IO.getStdin) (← IO.getStdout)
