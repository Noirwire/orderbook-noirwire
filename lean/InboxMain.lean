import NoirWire.Inbox

/-!
# The deposit inbox and rollup cursor as a program

Reads one operation per line from stdin and answers each with one line, then the state on
a second line. A Rust `Inbox` and `Cursor` driven by the same operations, with every record
final and the seat lookup answering as given, must answer identically.

Record numbers count from 0 here; the engine's sequence number is one more. `sweep` and
`release` take how many records are covered from the start, which is the engine's
`upto_seq`, and the state reports `ack`, `swept` and `released` the same way, as the
engine's `credit_ack`, `swept_seq` and `released`. `next` is the engine's cursor
`next_seq` less one.

```
deposit <amount>               the next record
ack <credit|refund>            marks the next unmarked record
sweep <upto>
release <upto>
refund <record>
credit <creditable 0|1>        the cursor decides its next record
skip <creditable 0|1>
```

Each answers `ok` or `refused`. The state line:

```
state <records> <ack> <swept> <released> <next> <deposited> <credited> <refunded>
      <swept total> <cursor credited> <booked>
```

A line that is not an operation answers `error <line>` and no state line.
-/

open NoirWire.Inbox

def flag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def parseOp : List String → Option Op
  | ["deposit", a] => a.toNat?.map .deposit
  | ["ack", "credit"] => some (.ack true)
  | ["ack", "refund"] => some (.ack false)
  | ["sweep", u] => u.toNat?.map .sweep
  | ["release", u] => u.toNat?.map .release
  | ["refund", j] => j.toNat?.map .refund
  | ["credit", f] => (flag f).map .credit
  | ["skip", f] => (flag f).map .skip
  | _ => none

def stateLine (b : Box) : String :=
  s!"state {b.count} {b.ack} {b.swept} {b.released} {b.next} {b.deposited} " ++
    s!"{b.creditedTotal} {b.refundedTotal} {b.sweptTotal} {b.cursorCredited} {b.booked}"

partial def serve (b : Box) (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  match parseOp (line.splitOn " ") with
  | none =>
    output.putStrLn s!"error {line}"
    output.flush
    serve b input output
  | some o =>
    let (reply, b') := match step b o with
      | some b' => ("ok", b')
      | none => ("refused", b)
    output.putStrLn reply
    output.putStrLn (stateLine b')
    output.flush
    serve b' input output

def main : IO Unit := do
  serve empty (← IO.getStdin) (← IO.getStdout)
