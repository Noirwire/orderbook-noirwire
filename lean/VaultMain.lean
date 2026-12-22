import NoirWire.Vault

/-!
# The deposit vault as a program

Reads one operation per line from stdin and answers each with exactly two lines: the
result, then the state of the vault after the operation. A Rust vault is fed the same
operations and must answer identically. A fresh vault is closed and not bootstrapped. A
`config` line, if sent, must come before every other line and sets the four limits and,
optionally, the share ceiling (default: total cap 1000000000, holder cap 400000000, minimum
deposit 50000000, floor 1, share ceiling 2^62).

```
config <capTotal> <capHolder> <minDeposit> <floor> [<shareMax>]       answers  ok
boot <equity> <locked>                                    answers  ok
mode <closed|allowlist|open>                              answers  ok
allow <id>                                                answers  ok
deposit <id> <atoms>                                      answers  ok
cancel <id>                       cancel the pending deposit, cash goes to the claim
withdraw <id> <shares>                                    answers  ok
seal <equity> [<cash>]            answers  ok <minted> <burned> <refunded> <priced> <paid>
claim <id>                                                answers  ok <atoms>
limits <capTotal> <capHolder> <minDeposit> [<floor>]      answers  ok
```

`boot` sets the supply and the locked minimum to `locked` shares and the equity to
`equity` atoms, once; it is refused (`BadBootstrap`) when `locked` is above the share
ceiling. `seal` ends the epoch at the trusted equity given: `minted` and
`burned` are shares, the rest are atoms (`refunded` cash handed back to depositors,
`priced` cash that entered the equity, `paid` withdrawal payouts). `cash` is the cash the
seal may pay out: when the epoch's withdrawals, priced together at the sealed price, would
pay more than `cash`, every withdrawal of the epoch is returned unpaid (shares back to free
shares, `burned` and `paid` are 0) while deposits are still priced. With `cash` omitted the
seal has more cash than any payout, so nothing is ever held. When the epoch's deposits would
take the share supply past the ceiling, no deposit is priced and all are refunded. `limits`
sets the total cap, the holder cap and the minimum deposit (and the floor, when given; else
the floor stays) for later requests and seals; it never changes a holder, the supply, the
equity or the ceiling, and always answers `ok`. A refused operation
answers `err <Name>` and leaves the vault as it was. `Name` is one of `NotBootstrapped`,
`AlreadyBootstrapped`, `BadBootstrap`, `Closed`, `NotAllowed`, `BelowMin`, `CapTotal`,
`CapHolder`, `NothingPending`, `ZeroAmount`, `InsufficientShares`, `NothingToClaim`. A
line that is not an operation, or a `config` after another line, answers `error <line>`.
The second line, after every answer:

```
state <mode 0|1|2> <total> <locked> <equity> <pending deposits> <epoch> <deposited in>
      <cancelled> <refunded> <priced> <paid out> <collected> then, per holder by id:
      <id>:<shares>:<pending deposit>:<escrowed shares>:<claim>
```

on one line. From `<deposited in>` to `<collected>` the six numbers are the cash ledger in
atoms; `<claim>` is cash owed to the holder and not yet collected.
-/

open NoirWire.Vault

def parseMode : String → Option Mode
  | "closed" => some .closed
  | "allowlist" => some .allowlist
  | "open" => some .open
  | _ => none

/-- A cash larger than any payout the model can owe, for a `seal` that names no cash. -/
def unlimitedCash : Nat := 2 ^ 128

/-- `floor` is the vault's current floor, kept by a `limits` line that does not name one. -/
def parseOp (floor : Nat) (line : String) : Option Op :=
  match line.splitOn " " with
  | ["boot", e, l] => do some (.bootstrap (← e.toNat?) (← l.toNat?))
  | ["mode", m] => do some (.setMode (← parseMode m))
  | ["allow", i] => do some (.allow (← i.toNat?))
  | ["deposit", i, a] => do some (.requestDeposit (← i.toNat?) (← a.toNat?))
  | ["cancel", i] => do some (.cancelDeposit (← i.toNat?))
  | ["withdraw", i, s] => do some (.requestWithdraw (← i.toNat?) (← s.toNat?))
  | ["seal", e] => do some (.sealEpoch (← e.toNat?) unlimitedCash)
  | ["seal", e, c] => do some (.sealEpoch (← e.toNat?) (← c.toNat?))
  | ["claim", i] => do some (.claim (← i.toNat?))
  | ["limits", a, b, m] => do some (.limits (← a.toNat?) (← b.toNat?) (← m.toNat?) floor)
  | ["limits", a, b, m, f] => do
    some (.limits (← a.toNat?) (← b.toNat?) (← m.toNat?) (← f.toNat?))
  | _ => none

def parseConfig (line : String) : Option Vault :=
  match line.splitOn " " with
  | ["config", a, b, c, d] => do
    some (Vault.empty (← a.toNat?) (← b.toNat?) (← c.toNat?) (← d.toNat?))
  | ["config", a, b, c, d, m] => do
    some (Vault.empty (← a.toNat?) (← b.toNat?) (← c.toNat?) (← d.toNat?) (← m.toNat?))
  | _ => none

def errName : Err → String
  | .notBootstrapped => "NotBootstrapped"
  | .alreadyBootstrapped => "AlreadyBootstrapped"
  | .badBootstrap => "BadBootstrap"
  | .closed => "Closed"
  | .notAllowed => "NotAllowed"
  | .belowMin => "BelowMin"
  | .capTotal => "CapTotal"
  | .capHolder => "CapHolder"
  | .nothingPending => "NothingPending"
  | .zeroAmount => "ZeroAmount"
  | .insufficientShares => "InsufficientShares"
  | .nothingToClaim => "NothingToClaim"

def outcomeLine : Outcome → String
  | .done => "ok"
  | .claimed n => s!"ok {n}"
  | .sealed m b r p c => s!"ok {m} {b} {r} {p} {c}"
  | .refused e => s!"err {errName e}"

def modeNum : Mode → Nat
  | .closed => 0
  | .allowlist => 1
  | .open => 2

def holderField (v : Vault) (i : Nat) : String :=
  let h := v.hold i
  s!"{i}:{h.shares}:{h.pdep}:{h.pwd}:{h.claim}"

def stateLine (v : Vault) : String :=
  let ids := (v.ids.toArray.qsort (· < ·)).toList
  let head := s!"state {modeNum v.mode} {v.total} {v.locked} {v.equity} {v.pendDep} {v.epoch} " ++
    s!"{v.depIn} {v.cancelled} {v.refunded} {v.priced} {v.paidOut} {v.collected}"
  " ".intercalate (head :: ids.map (holderField v))

def freshVault : Vault := Vault.empty 1000000000 400000000 50000000 1

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (v : Vault) (first : Bool) :
    IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, v') :=
    match first, parseConfig line, parseOp v.floor line with
    | true, some w, _ => ("ok", w)
    | _, _, some op => let (w, r) := v.apply op; (outcomeLine r, w)
    | _, _, none => (s!"error {line}", v)
  output.putStrLn reply
  output.putStrLn (stateLine v')
  output.flush
  serve input output v' false

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) freshVault true
