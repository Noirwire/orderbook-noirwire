import NoirWire.Book

/-!
# The model as a program

Reads one operation per line from stdin and answers each with a block of lines ending
in `end`: what the operation did, its fills, the whole book (best first on each side),
then the money. The Rust engine is fed the same operations and must answer identically.

```
place <seat> <bid|ask> <price> <size> <limit|ioc>   answers  placed <filled> <rested> <cancelled>
cancel <seat> <sequence>                            answers  cancelled <ok|err>
```

After that come `fill <price> <size> <maker seat>` lines (place only), then
`bid|ask <sequence> <seat> <price> <size>` lines for the book, then one
`account <seat> <cash> <base>` line per seat whose cash or base is not zero, by
ascending seat.
-/

open NoirWire

inductive Op where
  | place (seat : Nat) (side : Side) (price size : Nat) (tif : Tif)
  | cancel (seat sequence : Nat)

def parseSide : String → Option Side
  | "bid" => some .bid
  | "ask" => some .ask
  | _ => none

def parseTif : String → Option Tif
  | "limit" => some .gtc
  | "ioc" => some .ioc
  | _ => none

def parseOp (line : String) : Option Op :=
  match line.splitOn " " with
  | ["place", seat, side, price, size, tif] => do
    some (.place (← seat.toNat?) (← parseSide side) (← price.toNat?) (← size.toNat?)
      (← parseTif tif))
  | ["cancel", seat, sequence] => do
    some (.cancel (← seat.toNat?) (← sequence.toNat?))
  | _ => none

def bookLines (b : Book) : List String :=
  let rest (word : String) (o : Order) : String :=
    s!"{word} {o.seq} {o.seat} {o.price} {o.size}"
  b.bids.map (rest "bid") ++ b.asks.map (rest "ask")

def fillLine (f : Fill) : String := s!"fill {f.price} {f.size} {f.makerSeat}"

def accountLines (led : Ledger) : List String :=
  let moved := led.filter (fun (_, a) => a.cash != 0 || a.base != 0)
  (moved.mergeSort (fun a b => a.1 ≤ b.1)).map fun (k, a) => s!"account {k} {a.cash} {a.base}"

/-- The reply to one operation and the state after it. -/
def step (st : State) : Op → List String × State
  | .place seat side price size tif =>
    let (st', r) := place st side price size seat tif
    (s!"placed {totalSize r.fills} {r.rested} {r.cancelled}" :: r.fills.map fillLine
        ++ bookLines st'.book ++ accountLines st'.ledger,
      st')
  | .cancel seat sequence =>
    match cancel st seat sequence with
    | some st' => ("cancelled ok" :: bookLines st'.book ++ accountLines st'.ledger, st')
    | none => ("cancelled err" :: bookLines st.book ++ accountLines st.ledger, st)

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (st : State) :
    IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, st') :=
    match parseOp line with
    | some op => step st op
    | none => ([s!"error {line}"], st)
  for l in reply do
    output.putStrLn l
  output.putStrLn "end"
  output.flush
  serve input output st'

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) State.empty
