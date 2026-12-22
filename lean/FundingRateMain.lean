import NoirWire.FundingRate

/-!
# The funding rate rule as a program

Reads one query per line from stdin and answers each with one line. The Rust engine is
fed the same queries and must answer identically.

```
rate <skew> <base> <skew max> <scale> <mult ppm> <cap bps> <interest only 0|1>
step <rate> <mark> <carry>
```

`rate` answers `rate <micro-bps per 8 hours>`, or `rate refused` when the scale is zero.
`step` answers `step <whole atoms> <carry>` and `hourly <micro-bps>` follows on the same
line as `step <whole atoms> <carry> <hourly>`: the index movement of one hour at the mark
from a rate per 8 hours and the old carry.
-/

open NoirWire.FundingRate

def parseFlag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def answer (line : String) : String :=
  match line.splitOn " " with
  | ["rate", skew, base, smax, scale, mult, cap, io] =>
    match skew.toInt?, base.toNat?, smax.toNat?, scale.toNat?, mult.toNat?, cap.toNat?,
        parseFlag io with
    | some s, some b, some sm, some sc, some m, some c, some f =>
      match rate { base := b, skewMax := sm, scale := sc, mult := m, cap := c } f s with
      | some r => s!"rate {r}"
      | none => "rate refused"
    | _, _, _, _, _, _, _ => s!"error {line}"
  | ["step", r, mark, carry] =>
    match r.toInt?, mark.toNat?, carry.toInt? with
    | some r, some mark, some carry =>
      let (whole, left) := indexStep mark r carry
      s!"step {whole} {left} {hourly r}"
    | _, _, _ => s!"error {line}"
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
