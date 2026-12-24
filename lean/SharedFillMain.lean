import NoirWire.SharedFill

/-!
# The shared budget clip rule as a program

Reads one operation per line from stdin and answers each with one line. The Rust
`max_fill_interval`, `shared_fill_passes` and `shared_clip` are fed the same states and
must answer identically. A state is nine fields, as `SharedFillState`:

```
<equity> <other requirement times bps> <base> <locked bids> <locked asks> <mark> <price>
<side bid|ask> <im bps>
```

```
interval <state> <want>                    answers  interval <lo> <hi>  or  interval empty
passes <state> <lots>                      answers  passes true  or  passes false
clip <state> <maker> <taker> <step>        answers  clip <lots>
```

A line that is not an operation answers `error <line>`.
-/

open NoirWire.SharedFill

def parseSide : String → Option Bool
  | "bid" => some true
  | "ask" => some false
  | _ => none

def parseState : List String → Option (State × List String)
  | e :: o :: b :: lb :: la :: m :: p :: side :: im :: rest =>
    match e.toInt?, o.toInt?, b.toInt?, lb.toNat?, la.toNat?, m.toNat?, p.toNat?,
        parseSide side, im.toNat? with
    | some e, some o, some b, some lb, some la, some m, some p, some buy, some im =>
      some ({ equity := e, other := o, base := b, bids := lb, asks := la, mark := m,
              price := p, buy := buy, im := im }, rest)
    | _, _, _, _, _, _, _, _, _ => none
  | _ => none

def answer (line : String) : String :=
  match line.splitOn " " with
  | "interval" :: rest =>
    match parseState rest with
    | some (st, [want]) =>
      match want.toNat? with
      | some w =>
        match interval st w with
        | none => "interval empty"
        | some (lo, hi) => s!"interval {lo} {hi}"
      | none => s!"error {line}"
    | _ => s!"error {line}"
  | "passes" :: rest =>
    match parseState rest with
    | some (st, [lots]) =>
      match lots.toNat? with
      | some n => s!"passes {passes st n}"
      | none => s!"error {line}"
    | _ => s!"error {line}"
  | "clip" :: rest =>
    match parseState rest with
    | some (st, [maker, taker, step]) =>
      match maker.toNat?, taker.toNat?, step.toNat? with
      | some m, some t, some s => s!"clip {clip st m t s}"
      | _, _, _ => s!"error {line}"
    | _ => s!"error {line}"
  | _ => s!"error {line}"

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) : IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  output.putStrLn (answer line)
  output.flush
  serve input output

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout)
