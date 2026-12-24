import NoirWire.VaultAccount

/-!
# The vault account as a program

Reads one operation per line from stdin and answers each with exactly two lines: the result,
then the state of the account after the operation. A Rust `VaultState` driven through the same
operations (owner `n` a key derived from `n`, the vault seat, the escrow seat and the other
seats of one ledger) must answer identically. A fresh account has 64 entries, is closed and not
bootstrapped, both seats empty, with limits total cap 1000000000, holder cap 400000000,
minimum deposit 50000000, floor 1, epoch 3600 seconds, grace 240, mark age 120, and its first
cutoff at 3600. An `init` line, if sent, must come before every other line.

```
init <entries> <capTotal> <capHolder> <minDep> <floor> <epoch> <grace> <markAge> <now>
boot <equity> <locked>                                     answers  ok
door <closed|allowlist|open>                               answers  ok
allow <owner> <0|1>                                        answers  ok
limits <capTotal> <capHolder> <minDep> <floor> <epoch> <grace> <markAge>   answers  ok
deposit <now> <owner> <atoms>                              answers  ok
cancel <now> <owner>                                       answers  ok
withdraw <now> <owner> <shares>                            answers  ok
claim <owner>                                              answers  ok <atoms>
close <now> [<equity> <room>]   answers  ok <minted> <burned> <refunded> <priced> <paid> <struck>
trade <atoms>                                              answers  ok
```

`close` with `equity` and `room` is a close whose marks are usable: `equity` is the vault
seat's equity at those marks and `room` what is above its initial margin (0 when a block
applies); both may be negative. `close` without them is a close whose marks cannot be used.
An empty close (nothing pending) ignores both. `trade` moves signed `atoms` between the vault
seat and the other seats, standing for every fill, fee, funding payment and liquidation of the
vault seat. Owner 0 is the free-entry mark. A refused operation answers `err <Name>` and
leaves the account as it was. `Name` is the program's error: `VaultNotBootstrapped`,
`VaultAlreadyBootstrapped`, `VaultBadBootstrap`, `VaultClosed`, `VaultNotAllowed`,
`VaultBelowMin`, `VaultCapTotal`, `VaultCapHolder`, `VaultNothingPending`, `ZeroAmount`,
`VaultInsufficientShares`, `VaultOutOfBounds`, `VaultModeRefused`, `VaultOwnerInvalid`,
`VaultTableFull`, `VaultCutoff`, `StalePrice`. A line that is not an operation, or an `init`
after another line, answers `error <line>`. The second line, after every answer:

```
state <mode 0|1|2> <total> <locked> <equity> <pending deposits> <epoch> <deposited in>
      <cancelled> <refunded> <priced> <paid out> <collected> <vault seat> <escrow seat>
      <other seats> <cutoff> then, per entry in use by index:
      <index>:<owner>:<shares>:<pending deposit>:<withdrawing shares>:<claim>:<allowed 0|1>
```

on one line.
-/

open NoirWire
open NoirWire.VaultAccount

def parseMode : String → Option Vault.Mode
  | "closed" => some .closed
  | "allowlist" => some .allowlist
  | "open" => some .open
  | _ => none

def parseFlag : String → Option Bool
  | "0" => some false
  | "1" => some true
  | _ => none

def parseLimits (a b m f ep g k : String) : Option Limits := do
  some { capTotal := (← a.toNat?), capHolder := (← b.toNat?), minDep := (← m.toNat?),
         floor := (← f.toNat?), epochLen := (← ep.toNat?), grace := (← g.toNat?),
         markAge := (← k.toNat?) }

def parseOp (line : String) : Option Op :=
  match line.splitOn " " with
  | ["boot", e, l] => do some (.bootstrap (← e.toNat?) (← l.toNat?))
  | ["door", m] => do some (.door (← parseMode m))
  | ["allow", o, f] => do some (.allow (← o.toNat?) (← parseFlag f))
  | ["limits", a, b, m, f, ep, g, k] => do some (.limits (← parseLimits a b m f ep g k))
  | ["deposit", n, o, x] => do some (.deposit (← n.toNat?) (← o.toNat?) (← x.toNat?))
  | ["cancel", n, o] => do some (.cancel (← n.toNat?) (← o.toNat?))
  | ["withdraw", n, o, s] => do some (.withdraw (← n.toNat?) (← o.toNat?) (← s.toNat?))
  | ["claim", o] => do some (.claim (← o.toNat?))
  | ["close", n] => do some (.close (← n.toNat?) none)
  | ["close", n, e, r] => do some (.close (← n.toNat?) (some ((← e.toInt?), (← r.toInt?))))
  | ["trade", d] => do some (.trade (← d.toInt?))
  | _ => none

def defaultLimits : Limits :=
  { capTotal := 1000000000, capHolder := 400000000, minDep := 50000000, floor := 1,
    epochLen := 3600, grace := 240, markAge := 120 }

/-- `init` answers `ok`, or `err VaultOutOfBounds` with the limits refused and the fresh
account kept. -/
def parseInit (line : String) : Option (Option Acct) :=
  match line.splitOn " " with
  | ["init", c, a, b, m, f, ep, g, k, n] => do
    let l ← parseLimits a b m f ep g k
    let cap ← c.toNat?
    let now ← n.toNat?
    some (if l.ok then some (Acct.init cap l now 0) else none)
  | _ => none

def coreErrName : Vault.Err → String
  | .notBootstrapped => "VaultNotBootstrapped"
  | .alreadyBootstrapped => "VaultAlreadyBootstrapped"
  | .badBootstrap => "VaultBadBootstrap"
  | .closed => "VaultClosed"
  | .notAllowed => "VaultNotAllowed"
  | .belowMin => "VaultBelowMin"
  | .capTotal => "VaultCapTotal"
  | .capHolder => "VaultCapHolder"
  | .nothingPending => "VaultNothingPending"
  | .zeroAmount => "ZeroAmount"
  | .insufficientShares => "VaultInsufficientShares"
  | .nothingToClaim => "VaultNothingPending"

def errName : Err → String
  | .core e => coreErrName e
  | .outOfBounds => "VaultOutOfBounds"
  | .modeRefused => "VaultModeRefused"
  | .ownerInvalid => "VaultOwnerInvalid"
  | .tableFull => "VaultTableFull"
  | .cutoff => "VaultCutoff"
  | .stalePrice => "StalePrice"

def outcomeLine : Outcome → String
  | .done => "ok"
  | .claimed n => s!"ok {n}"
  | .closed m b r p c e => s!"ok {m} {b} {r} {p} {c} {e}"
  | .refused e => s!"err {errName e}"

def modeNum : Vault.Mode → Nat
  | .closed => 0
  | .allowlist => 1
  | .open => 2

def entryField (a : Acct) (i : Nat) : String :=
  let h := a.core.hold i
  s!"{i}:{a.owner i}:{h.shares}:{h.pdep}:{h.pwd}:{h.claim}:{if a.allowed i then 1 else 0}"

def stateLine (a : Acct) : String :=
  let v := a.core
  let used := (List.range a.cap).filter (fun i => a.owner i != 0)
  let head := s!"state {modeNum v.mode} {v.total} {v.locked} {v.equity} {v.pendDep} {v.epoch} " ++
    s!"{v.depIn} {v.cancelled} {v.refunded} {v.priced} {v.paidOut} {v.collected} " ++
    s!"{a.seat} {a.escrow} {a.world} {a.cutoff}"
  " ".intercalate (head :: used.map (entryField a))

def freshAcct : Acct := Acct.init 64 defaultLimits 0 0

partial def serve (input : IO.FS.Stream) (output : IO.FS.Stream) (a : Acct) (first : Bool) :
    IO Unit := do
  let raw ← input.getLine
  if raw.isEmpty then return
  let line := (raw.dropEndWhile (fun c => c = '\n' ∨ c = '\r')).toString
  let (reply, a') :=
    match first, parseInit line, parseOp line with
    | true, some (some b), _ => ("ok", b)
    | true, some none, _ => ("err VaultOutOfBounds", a)
    | _, _, some op => let (b, r) := a.apply op; (outcomeLine r, b)
    | _, _, none => (s!"error {line}", a)
  output.putStrLn reply
  output.putStrLn (stateLine a')
  output.flush
  serve input output a' false

def main : IO Unit := do
  serve (← IO.getStdin) (← IO.getStdout) freshAcct true
